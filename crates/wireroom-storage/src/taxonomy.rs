//! Taxonomy persistence: makes the database tables mirror a validated [`Taxonomy`].

use sqlx::PgPool;
use wireroom_core::Taxonomy;

use crate::StorageError;

/// Row counts after a sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaxonomyCounts {
    /// Continents.
    pub continents: i64,
    /// Subregions.
    pub subregions: i64,
    /// Languages.
    pub languages: i64,
    /// Countries.
    pub countries: i64,
    /// Categories.
    pub categories: i64,
    /// Blocs.
    pub blocs: i64,
    /// Bloc memberships.
    pub bloc_members: i64,
}

fn strings<'a>(it: impl Iterator<Item = &'a str>) -> Vec<String> {
    it.map(str::to_owned).collect()
}

/// Upserts every taxonomy entry and deletes rows that are no longer defined, in one transaction.
#[allow(clippy::too_many_lines)] // one statement per table; splitting adds nothing
pub async fn sync_taxonomy(
    pool: &PgPool,
    taxonomy: &Taxonomy,
) -> Result<TaxonomyCounts, StorageError> {
    let data = taxonomy.data();
    let mut tx = pool.begin().await?;
    sqlx::query!("SET CONSTRAINTS ALL DEFERRED")
        .execute(&mut *tx)
        .await?;

    // Continents
    let ids = strings(data.continents.iter().map(|c| c.id.as_str()));
    let names = strings(data.continents.iter().map(|c| c.name.as_str()));
    let m49: Vec<Option<String>> = data
        .continents
        .iter()
        .map(|c| c.m49.as_ref().map(ToString::to_string))
        .collect();
    sqlx::query!(
        "INSERT INTO continents (id, name, m49)
         SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[])
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, m49 = EXCLUDED.m49",
        &ids,
        &names,
        &m49 as &[Option<String>],
    )
    .execute(&mut *tx)
    .await?;
    let continent_ids = ids;

    // Subregions
    let ids = strings(data.subregions.iter().map(|s| s.id.as_str()));
    let names = strings(data.subregions.iter().map(|s| s.name.as_str()));
    let m49 = strings(data.subregions.iter().map(|s| s.m49.as_str()));
    let continents = strings(data.subregions.iter().map(|s| s.continent.as_str()));
    let parents: Vec<Option<String>> = data
        .subregions
        .iter()
        .map(|s| s.parent.as_ref().map(ToString::to_string))
        .collect();
    sqlx::query!(
        "INSERT INTO subregions (id, name, m49, continent_id, parent_id)
         SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[])
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, m49 = EXCLUDED.m49,
             continent_id = EXCLUDED.continent_id, parent_id = EXCLUDED.parent_id",
        &ids,
        &names,
        &m49,
        &continents,
        &parents as &[Option<String>],
    )
    .execute(&mut *tx)
    .await?;
    let subregion_ids = ids;

    // Languages
    let codes = strings(data.languages.iter().map(|l| l.code.as_str()));
    let names = strings(data.languages.iter().map(|l| l.name.as_str()));
    let iso3: Vec<Option<String>> = data.languages.iter().map(|l| l.iso639_3.clone()).collect();
    sqlx::query!(
        "INSERT INTO languages (code, name, iso639_3)
         SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[])
         ON CONFLICT (code) DO UPDATE SET name = EXCLUDED.name, iso639_3 = EXCLUDED.iso639_3",
        &codes,
        &names,
        &iso3 as &[Option<String>],
    )
    .execute(&mut *tx)
    .await?;
    let language_codes = codes;

    // Countries. Languages are stored as a comma-joined list per row and split in SQL, because
    // UNNEST cannot zip a two-dimensional ragged array.
    let c = &data.countries;
    let codes = strings(c.iter().map(|x| x.code.as_str()));
    let alpha3 = strings(c.iter().map(|x| x.alpha3.as_str()));
    let numeric: Vec<Option<String>> = c.iter().map(|x| x.numeric.clone()).collect();
    let names = strings(c.iter().map(|x| x.name.as_str()));
    let continents = strings(c.iter().map(|x| x.continent.as_str()));
    let subregions: Vec<Option<String>> = c
        .iter()
        .map(|x| x.subregion.as_ref().map(ToString::to_string))
        .collect();
    let lats: Vec<Option<f64>> = c
        .iter()
        .map(|x| x.centroid.map(wireroom_core::GeoPoint::lat))
        .collect();
    let lons: Vec<Option<f64>> = c
        .iter()
        .map(|x| x.centroid.map(wireroom_core::GeoPoint::lon))
        .collect();
    let langs: Vec<String> = c
        .iter()
        .map(|x| {
            x.languages
                .iter()
                .map(wireroom_core::LanguageCode::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect();
    let capitals: Vec<Option<String>> = c.iter().map(|x| x.capital.clone()).collect();
    let populations: Vec<Option<i64>> = c
        .iter()
        .map(|x| x.population.and_then(|p| i64::try_from(p).ok()))
        .collect();
    let geoname_ids: Vec<Option<i32>> = c
        .iter()
        .map(|x| x.geoname_id.and_then(|g| i32::try_from(g.0).ok()))
        .collect();
    sqlx::query!(
        "INSERT INTO countries (code, alpha3, numeric, name, continent_id, subregion_id, centroid,
                                languages, capital, population, geoname_id)
         SELECT code, alpha3, numeric, name, continent_id, subregion_id,
                CASE WHEN lat IS NULL OR lon IS NULL THEN NULL
                     ELSE ST_SetSRID(ST_MakePoint(lon, lat), 4326)::geography END,
                CASE WHEN langs = '' THEN '{}'::text[] ELSE string_to_array(langs, ',') END,
                capital, population, geoname_id
         FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[],
                     $7::float8[], $8::float8[], $9::text[], $10::text[], $11::int8[], $12::int4[])
              AS t(code, alpha3, numeric, name, continent_id, subregion_id, lat, lon, langs,
                   capital, population, geoname_id)
         ON CONFLICT (code) DO UPDATE SET alpha3 = EXCLUDED.alpha3, numeric = EXCLUDED.numeric,
             name = EXCLUDED.name, continent_id = EXCLUDED.continent_id,
             subregion_id = EXCLUDED.subregion_id, centroid = EXCLUDED.centroid,
             languages = EXCLUDED.languages, capital = EXCLUDED.capital,
             population = EXCLUDED.population, geoname_id = EXCLUDED.geoname_id",
        &codes,
        &alpha3,
        &numeric as &[Option<String>],
        &names,
        &continents,
        &subregions as &[Option<String>],
        &lats as &[Option<f64>],
        &lons as &[Option<f64>],
        &langs,
        &capitals as &[Option<String>],
        &populations as &[Option<i64>],
        &geoname_ids as &[Option<i32>],
    )
    .execute(&mut *tx)
    .await?;
    let country_codes = codes;

    // Categories
    let cats = &data.categories;
    let ids = strings(cats.iter().map(|x| x.id.as_str()));
    let names = strings(cats.iter().map(|x| x.name.as_str()));
    let iptc: Vec<Option<String>> = cats
        .iter()
        .map(|x| x.iptc.as_ref().map(ToString::to_string))
        .collect();
    let parents: Vec<Option<String>> = cats
        .iter()
        .map(|x| x.parent.as_ref().map(ToString::to_string))
        .collect();
    let aliases: Vec<String> = cats
        .iter()
        .map(|x| {
            x.aliases
                .iter()
                .map(wireroom_core::CategoryId::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect();
    let definitions: Vec<Option<String>> = cats.iter().map(|x| x.definition.clone()).collect();
    sqlx::query!(
        "INSERT INTO categories (id, name, iptc_code, parent_id, aliases, definition)
         SELECT id, name, iptc_code, parent_id,
                CASE WHEN aliases = '' THEN '{}'::text[] ELSE string_to_array(aliases, ',') END,
                definition
         FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[])
              AS t(id, name, iptc_code, parent_id, aliases, definition)
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, iptc_code = EXCLUDED.iptc_code,
             parent_id = EXCLUDED.parent_id, aliases = EXCLUDED.aliases,
             definition = EXCLUDED.definition",
        &ids,
        &names,
        &iptc as &[Option<String>],
        &parents as &[Option<String>],
        &aliases,
        &definitions as &[Option<String>],
    )
    .execute(&mut *tx)
    .await?;
    let category_ids = ids;

    // Blocs and memberships
    let ids = strings(data.blocs.iter().map(|b| b.id.as_str()));
    let names = strings(data.blocs.iter().map(|b| b.name.as_str()));
    let as_of: Vec<Option<String>> = data.blocs.iter().map(|b| b.as_of.clone()).collect();
    let notes: Vec<Option<String>> = data.blocs.iter().map(|b| b.note.clone()).collect();
    sqlx::query!(
        "INSERT INTO blocs (id, name, as_of, note)
         SELECT id, name, as_of::date, note
         FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[]) AS t(id, name, as_of, note)
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, as_of = EXCLUDED.as_of,
             note = EXCLUDED.note",
        &ids,
        &names,
        &as_of as &[Option<String>],
        &notes as &[Option<String>],
    )
    .execute(&mut *tx)
    .await?;
    let bloc_ids = ids;
    let (member_blocs, member_countries): (Vec<String>, Vec<String>) = data
        .blocs
        .iter()
        .flat_map(|b| b.members.iter().map(|m| (b.id.to_string(), m.to_string())))
        .unzip();
    sqlx::query!("DELETE FROM bloc_members")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "INSERT INTO bloc_members (bloc_id, country_code)
         SELECT * FROM UNNEST($1::text[], $2::text[])",
        &member_blocs,
        &member_countries,
    )
    .execute(&mut *tx)
    .await?;

    // Remove entries that disappeared from the files (children before parents).
    sqlx::query!("DELETE FROM blocs WHERE id <> ALL($1::text[])", &bloc_ids)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM countries WHERE code <> ALL($1::text[])",
        &country_codes
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM categories WHERE id <> ALL($1::text[])",
        &category_ids
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM languages WHERE code <> ALL($1::text[])",
        &language_codes
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM subregions WHERE id <> ALL($1::text[])",
        &subregion_ids
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM continents WHERE id <> ALL($1::text[])",
        &continent_ids
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    let counts = taxonomy_counts(pool).await?;
    tracing::info!(?counts, "taxonomy synchronized");
    Ok(counts)
}

/// Current row counts of the taxonomy tables.
pub async fn taxonomy_counts(pool: &PgPool) -> Result<TaxonomyCounts, StorageError> {
    let row = sqlx::query!(
        r#"SELECT
            (SELECT count(*) FROM continents)   AS "continents!",
            (SELECT count(*) FROM subregions)   AS "subregions!",
            (SELECT count(*) FROM languages)    AS "languages!",
            (SELECT count(*) FROM countries)    AS "countries!",
            (SELECT count(*) FROM categories)   AS "categories!",
            (SELECT count(*) FROM blocs)        AS "blocs!",
            (SELECT count(*) FROM bloc_members) AS "bloc_members!""#
    )
    .fetch_one(pool)
    .await?;
    Ok(TaxonomyCounts {
        continents: row.continents,
        subregions: row.subregions,
        languages: row.languages,
        countries: row.countries,
        categories: row.categories,
        blocs: row.blocs,
        bloc_members: row.bloc_members,
    })
}
