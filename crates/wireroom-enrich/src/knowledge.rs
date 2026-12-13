//! Reference data used by the enrichment stages, loaded once at startup from `config/`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wireroom_core::Taxonomy;
use wireroom_geo::{Gazetteer, GazetteerError, Thresholds};

use crate::rules::{Rules, RulesError};

/// Loading reference data failed.
#[derive(Debug, thiserror::Error)]
pub enum KnowledgeError {
    /// The gazetteer could not be loaded.
    #[error("gazetteer: {0}")]
    Gazetteer(#[from] GazetteerError),
    /// The rules could not be loaded.
    #[error("rules: {0}")]
    Rules(#[from] RulesError),
}

/// Everything the M4 stages look things up in.
#[derive(Debug)]
pub struct Knowledge {
    /// Place names → coordinates.
    pub gazetteer: Gazetteer,
    /// Category rules, entity dictionaries, sentiment lexicon, stopwords.
    pub rules: Rules,
}

impl Knowledge {
    /// Loads `<taxonomy_dir>/gazetteer` and `rules_dir` (normally `config/rules`).
    pub fn load(
        taxonomy_dir: &Path,
        rules_dir: &Path,
        taxonomy: &Taxonomy,
    ) -> Result<Arc<Self>, KnowledgeError> {
        let centroids: Vec<_> = taxonomy
            .data()
            .countries
            .iter()
            .map(|c| (c.code.clone(), c.centroid))
            .collect();
        let gazetteer = Gazetteer::load(
            &taxonomy_dir.join("gazetteer"),
            &centroids,
            Thresholds::default(),
        )?;
        let rules = Rules::load(rules_dir, taxonomy)?;
        Ok(Arc::new(Self { gazetteer, rules }))
    }
}

/// A stable hash of everything enrichment depends on: the gazetteer and rule files and the
/// enricher's scoring settings. Stored items are re-enriched when it changes.
pub fn fingerprint(
    taxonomy_dir: &Path,
    rules_dir: &Path,
    settings: &str,
) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                collect(&path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    collect(&taxonomy_dir.join("gazetteer"), &mut files)?;
    files.push(taxonomy_dir.join("subdivisions.yaml"));
    collect(rules_dir, &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    for file in files {
        if let Some(name) = file.file_name() {
            hasher.update(name.to_string_lossy().as_bytes());
        }
        hasher.update(std::fs::read(&file)?);
    }
    hasher.update(settings.as_bytes());
    Ok(hex::encode(&hasher.finalize()[..16]))
}
