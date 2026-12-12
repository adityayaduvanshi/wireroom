//! Taxonomy model: categories (IPTC Media Topics + custom), UN M49 regions, ISO countries,
//! languages and blocs. Taxonomies are data loaded at startup; this module only holds and
//! validates them.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::codes::{
    BlocId, CategoryId, ContinentId, CountryCode, GeonameId, IptcCode, LanguageCode, M49Code,
    SubregionId,
};
use crate::geo::GeoPoint;
use crate::item::Region;

/// A category (IPTC Media Topic or custom).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Category {
    /// Slug id.
    pub id: CategoryId,
    /// English display name.
    pub name: String,
    /// IPTC Media Topic qcode; `None` for custom categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iptc: Option<IptcCode>,
    /// Parent category; `None` for top-level categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<CategoryId>,
    /// Alternative slugs accepted in filters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<CategoryId>,
    /// Short definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
}

/// A UN M49 region at continent level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Continent {
    /// Slug id.
    pub id: ContinentId,
    /// Display name.
    pub name: String,
    /// M49 code (absent for Antarctica, which M49 lists only as an area).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m49: Option<M49Code>,
}

/// A UN M49 sub-region or intermediate region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Subregion {
    /// Slug id.
    pub id: SubregionId,
    /// Display name.
    pub name: String,
    /// M49 code.
    pub m49: M49Code,
    /// Continent this subregion belongs to.
    pub continent: ContinentId,
    /// Parent sub-region (set for M49 intermediate regions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SubregionId>,
}

/// An ISO 3166-1 country or area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Country {
    /// Alpha-2 code.
    pub code: CountryCode,
    /// Alpha-3 code.
    pub alpha3: String,
    /// Numeric code (ISO 3166-1 / M49).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric: Option<String>,
    /// English short name.
    pub name: String,
    /// Continent.
    pub continent: ContinentId,
    /// Most specific M49 subregion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subregion: Option<SubregionId>,
    /// Approximate centroid (used for country-precision placement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centroid: Option<GeoPoint>,
    /// Main languages (ISO 639-1), most common first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<LanguageCode>,
    /// Capital city.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capital: Option<String>,
    /// Population (GeoNames estimate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub population: Option<u64>,
    /// GeoNames id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geoname_id: Option<GeonameId>,
}

/// An ISO 639-1 language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Language {
    /// ISO 639-1 code.
    pub code: LanguageCode,
    /// English name.
    pub name: String,
    /// ISO 639-3 code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso639_3: Option<String>,
}

/// A political / economic bloc defined as a list of member countries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Bloc {
    /// Id (e.g. `EU`).
    pub id: BlocId,
    /// Display name.
    pub name: String,
    /// Member countries.
    pub members: Vec<CountryCode>,
    /// Date the member list was last verified (ISO date).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<String>,
    /// Free-form note (e.g. supranational members not representable as countries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Raw taxonomy collections, as loaded from files or the database.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaxonomyData {
    /// Categories.
    pub categories: Vec<Category>,
    /// Continents.
    pub continents: Vec<Continent>,
    /// Subregions.
    pub subregions: Vec<Subregion>,
    /// Countries.
    pub countries: Vec<Country>,
    /// Languages.
    pub languages: Vec<Language>,
    /// Blocs.
    pub blocs: Vec<Bloc>,
}

/// A problem found while validating taxonomy cross-references.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{collection} `{id}`: {problem}")]
pub struct TaxonomyIssue {
    /// Collection name.
    pub collection: &'static str,
    /// Offending entry id.
    pub id: String,
    /// What is wrong.
    pub problem: String,
}

/// Taxonomy validation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("taxonomy has {} problem(s); first: {}", .0.len(), .0.first().map_or_else(String::new, ToString::to_string))]
pub struct TaxonomyError(pub Vec<TaxonomyIssue>);

/// Validated, indexed taxonomy.
#[derive(Debug, Clone)]
pub struct Taxonomy {
    data: TaxonomyData,
    categories: HashMap<CategoryId, usize>,
    category_aliases: HashMap<CategoryId, CategoryId>,
    continents: HashMap<ContinentId, usize>,
    subregions: HashMap<SubregionId, usize>,
    countries: HashMap<CountryCode, usize>,
    languages: HashMap<LanguageCode, usize>,
    blocs: HashMap<BlocId, usize>,
}

fn index<K: std::hash::Hash + Eq + Clone + ToString>(
    collection: &'static str,
    keys: impl Iterator<Item = K>,
    issues: &mut Vec<TaxonomyIssue>,
) -> HashMap<K, usize> {
    let mut map = HashMap::new();
    for (i, key) in keys.enumerate() {
        if map.insert(key.clone(), i).is_some() {
            issues.push(TaxonomyIssue {
                collection,
                id: key.to_string(),
                problem: "duplicate id".into(),
            });
        }
    }
    map
}

impl Taxonomy {
    /// Validates cross-references (parents, continents, members, ...) and builds indexes.
    #[allow(clippy::too_many_lines)] // one linear list of independent checks reads best
    pub fn new(data: TaxonomyData) -> Result<Self, TaxonomyError> {
        let mut issues = Vec::new();
        let categories = index(
            "category",
            data.categories.iter().map(|c| c.id.clone()),
            &mut issues,
        );
        let continents = index(
            "continent",
            data.continents.iter().map(|c| c.id.clone()),
            &mut issues,
        );
        let subregions = index(
            "subregion",
            data.subregions.iter().map(|s| s.id.clone()),
            &mut issues,
        );
        let countries = index(
            "country",
            data.countries.iter().map(|c| c.code.clone()),
            &mut issues,
        );
        let languages = index(
            "language",
            data.languages.iter().map(|l| l.code.clone()),
            &mut issues,
        );
        let blocs = index("bloc", data.blocs.iter().map(|b| b.id.clone()), &mut issues);

        let mut issue = |collection: &'static str, id: &dyn ToString, problem: String| {
            issues.push(TaxonomyIssue {
                collection,
                id: id.to_string(),
                problem,
            });
        };

        let mut category_aliases = HashMap::new();
        for cat in &data.categories {
            if let Some(parent) = &cat.parent
                && !categories.contains_key(parent)
            {
                issue("category", &cat.id, format!("unknown parent `{parent}`"));
            }
            for alias in &cat.aliases {
                if categories.contains_key(alias) {
                    issue(
                        "category",
                        &cat.id,
                        format!("alias `{alias}` collides with a category id"),
                    );
                } else if category_aliases
                    .insert(alias.clone(), cat.id.clone())
                    .is_some()
                {
                    issue("category", &cat.id, format!("alias `{alias}` used twice"));
                }
            }
        }
        // Cycle detection: walk each chain at most `len` steps.
        for cat in &data.categories {
            let mut current = cat.parent.clone();
            let mut steps = 0;
            while let Some(parent) = current {
                steps += 1;
                if steps > data.categories.len() || parent == cat.id {
                    issue("category", &cat.id, "parent chain contains a cycle".into());
                    break;
                }
                current = categories
                    .get(&parent)
                    .and_then(|&i| data.categories[i].parent.clone());
            }
        }
        for sub in &data.subregions {
            if !continents.contains_key(&sub.continent) {
                issue(
                    "subregion",
                    &sub.id,
                    format!("unknown continent `{}`", sub.continent),
                );
            }
            if let Some(parent) = &sub.parent {
                match subregions.get(parent).map(|&i| &data.subregions[i]) {
                    None => issue("subregion", &sub.id, format!("unknown parent `{parent}`")),
                    Some(p) if p.continent != sub.continent => {
                        issue(
                            "subregion",
                            &sub.id,
                            "parent is on another continent".into(),
                        );
                    }
                    Some(p) if p.parent.is_some() => {
                        issue(
                            "subregion",
                            &sub.id,
                            "nesting deeper than two levels".into(),
                        );
                    }
                    Some(_) => {}
                }
            }
        }
        for country in &data.countries {
            if !continents.contains_key(&country.continent) {
                issue(
                    "country",
                    &country.code,
                    format!("unknown continent `{}`", country.continent),
                );
            }
            if let Some(sub) = &country.subregion {
                match subregions.get(sub).map(|&i| &data.subregions[i]) {
                    None => issue(
                        "country",
                        &country.code,
                        format!("unknown subregion `{sub}`"),
                    ),
                    Some(s) if s.continent != country.continent => issue(
                        "country",
                        &country.code,
                        format!(
                            "subregion `{sub}` is not in continent `{}`",
                            country.continent
                        ),
                    ),
                    Some(_) => {}
                }
            }
            if country.alpha3.len() != 3 || !country.alpha3.bytes().all(|b| b.is_ascii_uppercase())
            {
                issue(
                    "country",
                    &country.code,
                    format!("invalid alpha3 `{}`", country.alpha3),
                );
            }
            for lang in &country.languages {
                if !languages.contains_key(lang) {
                    issue(
                        "country",
                        &country.code,
                        format!("unknown language `{lang}`"),
                    );
                }
            }
        }
        for bloc in &data.blocs {
            if bloc.members.is_empty() {
                issue("bloc", &bloc.id, "has no members".into());
            }
            let mut seen = HashSet::new();
            for member in &bloc.members {
                if !countries.contains_key(member) {
                    issue(
                        "bloc",
                        &bloc.id,
                        format!("unknown member country `{member}`"),
                    );
                }
                if !seen.insert(member) {
                    issue("bloc", &bloc.id, format!("member `{member}` listed twice"));
                }
            }
        }

        if issues.is_empty() {
            Ok(Self {
                data,
                categories,
                category_aliases,
                continents,
                subregions,
                countries,
                languages,
                blocs,
            })
        } else {
            Err(TaxonomyError(issues))
        }
    }

    /// The underlying collections.
    pub fn data(&self) -> &TaxonomyData {
        &self.data
    }

    /// Looks up a category by id or alias.
    pub fn category(&self, id: &str) -> Option<&Category> {
        let id = self.category_aliases.get(id).map_or(id, CategoryId::as_str);
        self.categories.get(id).map(|&i| &self.data.categories[i])
    }

    /// Ancestors of a category, nearest first.
    pub fn category_ancestors(&self, id: &str) -> Vec<&Category> {
        let mut out = Vec::new();
        let mut current = self.category(id).and_then(|c| c.parent.as_ref());
        while let Some(parent) = current {
            match self.category(parent.as_str()) {
                Some(cat) if out.len() < self.data.categories.len() => {
                    out.push(cat);
                    current = cat.parent.as_ref();
                }
                _ => break,
            }
        }
        out
    }

    /// The top-level ancestor of a category (itself if it is top-level).
    pub fn top_level_category(&self, id: &str) -> Option<&Category> {
        self.category_ancestors(id)
            .last()
            .copied()
            .or_else(|| self.category(id))
    }

    /// Looks up a continent.
    pub fn continent(&self, id: &str) -> Option<&Continent> {
        self.continents.get(id).map(|&i| &self.data.continents[i])
    }

    /// Looks up a subregion.
    pub fn subregion(&self, id: &str) -> Option<&Subregion> {
        self.subregions.get(id).map(|&i| &self.data.subregions[i])
    }

    /// The subregion plus all subregions nested under it.
    pub fn subregion_with_descendants(&self, id: &str) -> Vec<&Subregion> {
        let Some(root) = self.subregion(id) else {
            return Vec::new();
        };
        let mut out = vec![root];
        out.extend(
            self.data
                .subregions
                .iter()
                .filter(|s| s.parent.as_ref() == Some(&root.id)),
        );
        out
    }

    /// Looks up a country.
    pub fn country(&self, code: &str) -> Option<&Country> {
        self.countries.get(code).map(|&i| &self.data.countries[i])
    }

    /// Looks up a language.
    pub fn language(&self, code: &str) -> Option<&Language> {
        self.languages.get(code).map(|&i| &self.data.languages[i])
    }

    /// Looks up a bloc.
    pub fn bloc(&self, id: &str) -> Option<&Bloc> {
        self.blocs.get(id).map(|&i| &self.data.blocs[i])
    }

    /// Blocs a country belongs to.
    pub fn blocs_of(&self, country: &str) -> Vec<&Bloc> {
        self.data
            .blocs
            .iter()
            .filter(|b| b.members.iter().any(|m| m.as_str() == country))
            .collect()
    }

    /// Fills continent and subregion of a region from its country (country-level attribution).
    pub fn region_for_country(&self, code: &str) -> Option<Region> {
        let country = self.country(code)?;
        Some(Region {
            continent: Some(country.continent.clone()),
            subregion: country.subregion.clone(),
            country: Some(country.code.clone()),
            ..Region::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id<T: std::str::FromStr>(s: &str) -> T
    where
        T::Err: std::fmt::Debug,
    {
        s.parse().unwrap()
    }

    fn sample() -> TaxonomyData {
        TaxonomyData {
            categories: vec![
                Category {
                    id: id("politics"),
                    name: "Politics".into(),
                    iptc: Some(id("medtop:11000000")),
                    parent: None,
                    aliases: vec![id("government-and-politics")],
                    definition: None,
                },
                Category {
                    id: id("election"),
                    name: "Election".into(),
                    iptc: None,
                    parent: Some(id("politics")),
                    aliases: vec![],
                    definition: None,
                },
            ],
            continents: vec![Continent {
                id: id("europe"),
                name: "Europe".into(),
                m49: Some(id("150")),
            }],
            subregions: vec![
                Subregion {
                    id: id("northern-europe"),
                    name: "Northern Europe".into(),
                    m49: id("154"),
                    continent: id("europe"),
                    parent: None,
                },
                Subregion {
                    id: id("channel-islands"),
                    name: "Channel Islands".into(),
                    m49: id("830"),
                    continent: id("europe"),
                    parent: Some(id("northern-europe")),
                },
            ],
            countries: vec![Country {
                code: id("GB"),
                alpha3: "GBR".into(),
                numeric: Some("826".into()),
                name: "United Kingdom".into(),
                continent: id("europe"),
                subregion: Some(id("northern-europe")),
                centroid: GeoPoint::new(55.4, -3.4).ok(),
                languages: vec![id("en")],
                capital: Some("London".into()),
                population: Some(68_000_000),
                geoname_id: Some(GeonameId(2_635_167)),
            }],
            languages: vec![Language {
                code: id("en"),
                name: "English".into(),
                iso639_3: Some("eng".into()),
            }],
            blocs: vec![Bloc {
                id: id("G7"),
                name: "Group of Seven".into(),
                members: vec![id("GB")],
                as_of: None,
                note: None,
            }],
        }
    }

    #[test]
    fn valid_taxonomy_indexes() {
        let tax = Taxonomy::new(sample()).unwrap();
        assert_eq!(
            tax.category("government-and-politics").unwrap().id.as_str(),
            "politics"
        );
        assert_eq!(
            tax.top_level_category("election").unwrap().id.as_str(),
            "politics"
        );
        assert_eq!(tax.category_ancestors("election").len(), 1);
        assert_eq!(tax.subregion_with_descendants("northern-europe").len(), 2);
        let region = tax.region_for_country("GB").unwrap();
        assert_eq!(region.continent.unwrap().as_str(), "europe");
        assert_eq!(tax.blocs_of("GB").len(), 1);
        assert!(tax.country("FR").is_none());
    }

    #[test]
    fn reports_every_broken_reference() {
        let mut data = sample();
        data.categories[1].parent = Some(id("nope"));
        data.countries[0].subregion = Some(id("atlantis"));
        data.countries[0].languages.push(id("xx"));
        data.blocs[0].members.push(id("ZZ"));
        data.blocs[0].members.push(id("GB"));
        data.continents.push(data.continents[0].clone());
        let err = Taxonomy::new(data).unwrap_err();
        let problems: Vec<String> = err.0.iter().map(ToString::to_string).collect();
        assert_eq!(err.0.len(), 6, "{problems:#?}");
    }

    #[test]
    fn detects_category_cycles() {
        let mut data = sample();
        data.categories[0].parent = Some(id("election"));
        let err = Taxonomy::new(data).unwrap_err();
        assert!(err.0.iter().any(|i| i.problem.contains("cycle")));
    }
}
