//! Loads taxonomy YAML files from `config/taxonomy/` into a validated [`Taxonomy`].

use std::path::{Path, PathBuf};

use serde::Deserialize;
use wireroom_core::{
    Bloc, Category, Continent, Country, Language, Subregion, Taxonomy, TaxonomyData, TaxonomyError,
};

/// IPTC Media Topics (generated).
pub const CATEGORIES_FILE: &str = "iptc_media_topics.yaml";
/// Operator-defined extra categories (optional).
pub const CUSTOM_CATEGORIES_FILE: &str = "custom_categories.yaml";
/// UN M49 continents and subregions (generated).
pub const REGIONS_FILE: &str = "regions_m49.yaml";
/// ISO 3166-1 countries (generated).
pub const COUNTRIES_FILE: &str = "countries.yaml";
/// ISO 639-1 languages (generated).
pub const LANGUAGES_FILE: &str = "languages.yaml";
/// Blocs (hand-maintained).
pub const BLOCS_FILE: &str = "blocs.yaml";

/// Loading the taxonomy failed.
#[derive(Debug, thiserror::Error)]
pub enum TaxonomyLoadError {
    /// A file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File path.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// A file is not valid YAML for its schema.
    #[error("cannot parse {path}: {source}")]
    Parse {
        /// File path.
        path: PathBuf,
        /// Cause.
        source: Box<serde_saphyr::Error>,
    },
    /// Cross-references between files are broken.
    #[error(transparent)]
    Invalid(#[from] TaxonomyError),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CategoriesFile {
    categories: Vec<Category>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionsFile {
    continents: Vec<Continent>,
    subregions: Vec<Subregion>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CountriesFile {
    countries: Vec<Country>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LanguagesFile {
    languages: Vec<Language>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlocsFile {
    blocs: Vec<Bloc>,
}

fn read<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, TaxonomyLoadError> {
    let text = std::fs::read_to_string(path).map_err(|source| TaxonomyLoadError::Io {
        path: path.to_owned(),
        source,
    })?;
    serde_saphyr::from_str(&text).map_err(|source| TaxonomyLoadError::Parse {
        path: path.to_owned(),
        source: Box::new(source),
    })
}

/// Reads all taxonomy files from `dir` without cross-validation.
pub fn load_taxonomy_data(dir: &Path) -> Result<TaxonomyData, TaxonomyLoadError> {
    let mut categories = read::<CategoriesFile>(&dir.join(CATEGORIES_FILE))?.categories;
    let custom = dir.join(CUSTOM_CATEGORIES_FILE);
    if custom.is_file() {
        categories.extend(read::<CategoriesFile>(&custom)?.categories);
    }
    let regions: RegionsFile = read(&dir.join(REGIONS_FILE))?;
    Ok(TaxonomyData {
        categories,
        continents: regions.continents,
        subregions: regions.subregions,
        countries: read::<CountriesFile>(&dir.join(COUNTRIES_FILE))?.countries,
        languages: read::<LanguagesFile>(&dir.join(LANGUAGES_FILE))?.languages,
        blocs: read::<BlocsFile>(&dir.join(BLOCS_FILE))?.blocs,
    })
}

/// Reads and validates the taxonomy in `dir`.
pub fn load_taxonomy(dir: &Path) -> Result<Taxonomy, TaxonomyLoadError> {
    Ok(Taxonomy::new(load_taxonomy_data(dir)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_taxonomy() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy")
    }

    #[test]
    fn repository_taxonomy_is_valid_and_complete() {
        let tax = load_taxonomy(&repo_taxonomy()).unwrap();
        let data = tax.data();
        assert!(data.countries.len() >= 249, "{}", data.countries.len());
        assert!(data.languages.len() >= 180);
        assert!(data.categories.len() >= 100);
        assert_eq!(
            data.categories
                .iter()
                .filter(|c| c.parent.is_none())
                .count(),
            17
        );
        assert_eq!(data.continents.len(), 6);

        let gb = tax.country("GB").unwrap();
        assert_eq!(gb.continent.as_str(), "europe");
        assert_eq!(gb.subregion.as_ref().unwrap().as_str(), "northern-europe");
        assert!(gb.centroid.is_some());
        let br = tax.country("BR").unwrap();
        assert_eq!(br.subregion.as_ref().unwrap().as_str(), "south-america");
        assert_eq!(
            tax.subregion("south-america")
                .unwrap()
                .parent
                .as_ref()
                .unwrap()
                .as_str(),
            "latin-america-and-the-caribbean"
        );
        assert_eq!(tax.country("TW").unwrap().continent.as_str(), "asia");
        assert_eq!(tax.country("AQ").unwrap().continent.as_str(), "antarctica");

        assert_eq!(tax.bloc("EU").unwrap().members.len(), 27);
        assert_eq!(tax.bloc("NATO").unwrap().members.len(), 32);
        assert_eq!(tax.bloc("AU").unwrap().members.len(), 55);
        assert_eq!(
            tax.category("technology").unwrap().id.as_str(),
            "science-technology"
        );
        assert!(tax.language("hi").is_some());
    }

    #[test]
    fn custom_categories_are_merged_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        for entry in std::fs::read_dir(repo_taxonomy()).unwrap() {
            let entry = entry.unwrap();
            if entry.path().is_file() {
                std::fs::copy(entry.path(), dir.path().join(entry.file_name())).unwrap();
            }
        }
        std::fs::write(
            dir.path().join(CUSTOM_CATEGORIES_FILE),
            "categories:\n  - id: space\n    name: Space\n    parent: science-technology\n",
        )
        .unwrap();
        let tax = load_taxonomy(dir.path()).unwrap();
        assert_eq!(
            tax.top_level_category("space").unwrap().id.as_str(),
            "science-technology"
        );

        std::fs::write(
            dir.path().join(CUSTOM_CATEGORIES_FILE),
            "categories:\n  - id: space\n    name: Space\n    parent: astronomy-nonexistent\n",
        )
        .unwrap();
        assert!(matches!(
            load_taxonomy(dir.path()),
            Err(TaxonomyLoadError::Invalid(_))
        ));
    }

    #[test]
    fn parse_errors_name_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(CATEGORIES_FILE),
            "categories:\n  - id: Not A Slug\n",
        )
        .unwrap();
        let err = load_taxonomy(dir.path()).unwrap_err();
        assert!(err.to_string().contains(CATEGORIES_FILE), "{err}");
    }
}
