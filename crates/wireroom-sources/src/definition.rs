//! Source definitions (`config/sources/**/*.yaml`).
//!
//! Each file holds a YAML list of definitions. Adding a feed is a data change: append an entry
//! with an existing adapter `type`; no code change and (with hot reload) no restart.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;
use wireroom_config::HumanDuration;
use wireroom_core::{ReliabilityTier, SourceDefaults, SourceId, SourceRef, SourceSnapshot};

/// Per-source polling bounds (override `fetch.poll`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollOverride {
    /// Shortest interval.
    pub min_interval: HumanDuration,
    /// Longest interval.
    pub max_interval: HumanDuration,
}

fn default_enabled() -> bool {
    true
}

/// One source definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDefinition {
    /// Unique id.
    pub id: SourceId,
    /// Adapter type (`rss`, ...).
    #[serde(rename = "type")]
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Primary URL (feed URL for `rss`).
    #[serde(default)]
    pub url: Option<Url>,
    /// Publisher domain; derived from `url` when omitted.
    #[serde(default)]
    pub domain: Option<String>,
    /// Enrichment defaults.
    #[serde(default)]
    pub defaults: SourceDefaults,
    /// Reliability tier (1 = best).
    #[serde(default)]
    pub reliability_tier: ReliabilityTier,
    /// Polling bounds.
    #[serde(default)]
    pub poll: Option<PollOverride>,
    /// Whether to poll it.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Adapter-specific options.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub options: serde_json::Value,
}

impl SourceDefinition {
    /// The publisher domain: explicit, else the URL host without `www.`.
    pub fn domain(&self) -> Option<String> {
        self.domain.clone().or_else(|| {
            self.url
                .as_ref()
                .and_then(Url::host_str)
                .map(|h| h.trim_start_matches("www.").to_owned())
        })
    }

    /// Effective polling bounds.
    pub fn poll_bounds(&self, defaults: &wireroom_config::PollDefaults) -> (Duration, Duration) {
        self.poll.as_ref().map_or_else(
            || (defaults.min_interval.get(), defaults.max_interval.get()),
            |p| (p.min_interval.get(), p.max_interval.get()),
        )
    }

    /// Snapshot copied into every raw item.
    pub fn snapshot(&self) -> SourceSnapshot {
        SourceSnapshot {
            reference: SourceRef {
                id: self.id.clone(),
                name: self.name.clone(),
                domain: self.domain(),
                country: self.defaults.region.country.clone(),
                reliability_tier: self.reliability_tier,
            },
            defaults: self.defaults.clone(),
        }
    }

    /// Stable hash of the definition (detects config changes).
    pub fn config_hash(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(Sha256::digest(&json))
    }
}

/// Loading definitions failed.
#[derive(Debug, thiserror::Error)]
pub enum DefinitionError {
    /// File could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// Path.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// File is not a valid list of definitions.
    #[error("cannot parse {path}: {source}")]
    Parse {
        /// Path.
        path: PathBuf,
        /// Cause.
        source: Box<serde_saphyr::Error>,
    },
    /// A definition is invalid.
    #[error("{path}: source `{id}`: {problem}")]
    Invalid {
        /// Path.
        path: PathBuf,
        /// Source id.
        id: String,
        /// What is wrong.
        problem: String,
    },
}

fn collect_yaml(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), DefinitionError> {
    let entries = std::fs::read_dir(dir).map_err(|source| DefinitionError::Io {
        path: dir.to_owned(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| DefinitionError::Io {
            path: dir.to_owned(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_yaml(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "yaml" || e == "yml") {
            out.push(path);
        }
    }
    Ok(())
}

/// Reads every `*.yaml`/`*.yml` file under `dir` (recursively, in path order) and checks ids are
/// unique, URLs are http(s) and poll bounds are ordered. Adapter-specific validation happens when
/// the registry instantiates the adapter.
pub fn load_definitions(dir: &Path) -> Result<Vec<(PathBuf, SourceDefinition)>, DefinitionError> {
    let mut files = Vec::new();
    collect_yaml(dir, &mut files)?;
    files.sort();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).map_err(|source| DefinitionError::Io {
            path: path.clone(),
            source,
        })?;
        if text.trim().is_empty() {
            continue;
        }
        let defs: Vec<SourceDefinition> =
            serde_saphyr::from_str(&text).map_err(|source| DefinitionError::Parse {
                path: path.clone(),
                source: Box::new(source),
            })?;
        for def in defs {
            let invalid = |problem: String| DefinitionError::Invalid {
                path: path.clone(),
                id: def.id.to_string(),
                problem,
            };
            if !seen.insert(def.id.clone()) {
                return Err(invalid("duplicate id".into()));
            }
            if def.name.trim().is_empty() {
                return Err(invalid("name must not be empty".into()));
            }
            if let Some(url) = &def.url
                && !matches!(url.scheme(), "http" | "https")
            {
                return Err(invalid(format!(
                    "url scheme must be http or https, got `{}`",
                    url.scheme()
                )));
            }
            if let Some(poll) = &def.poll
                && (poll.min_interval > poll.max_interval || poll.min_interval.get().is_zero())
            {
                return Err(invalid(
                    "poll.min_interval must be > 0 and <= poll.max_interval".into(),
                ));
            }
            out.push((path.clone(), def));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, body: &str) {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), body).unwrap();
    }

    const BBC: &str = r"
- id: bbc-world
  type: rss
  url: https://feeds.bbci.co.uk/news/world/rss.xml
  name: BBC News - World
  domain: bbc.co.uk
  defaults:
    item_type: news
    language: en
    category: politics
    region: { country: GB }
    scope: international
  reliability_tier: 1
  poll:
    min_interval: 60s
    max_interval: 15m
";

    #[test]
    fn loads_spec_example_recursively() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "global.yaml", BBC);
        write(
            dir.path(),
            "by_country/in.yaml",
            "- { id: the-hindu, type: rss, name: The Hindu, url: 'https://www.thehindu.com/feeder/default.rss' }\n",
        );
        write(dir.path(), "empty.yaml", "\n");
        let defs = load_definitions(dir.path()).unwrap();
        assert_eq!(defs.len(), 2);
        let bbc = &defs
            .iter()
            .find(|(_, d)| d.id.as_str() == "bbc-world")
            .unwrap()
            .1;
        assert_eq!(bbc.domain().as_deref(), Some("bbc.co.uk"));
        assert_eq!(bbc.reliability_tier.get(), 1);
        assert_eq!(bbc.snapshot().reference.country.unwrap().as_str(), "GB");
        let hindu = &defs
            .iter()
            .find(|(_, d)| d.id.as_str() == "the-hindu")
            .unwrap()
            .1;
        assert_eq!(hindu.domain().as_deref(), Some("thehindu.com"));
        assert!(hindu.enabled);
    }

    #[test]
    fn rejects_duplicates_unknown_fields_and_bad_urls() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.yaml", BBC);
        write(dir.path(), "b.yaml", BBC);
        let err = load_definitions(dir.path()).unwrap_err().to_string();
        assert!(err.contains("duplicate id"), "{err}");

        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "a.yaml",
            "- { id: x, type: rss, name: X, url: 'https://x', colour: red }\n",
        );
        assert!(matches!(
            load_definitions(dir.path()),
            Err(DefinitionError::Parse { .. })
        ));

        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "a.yaml",
            "- { id: x, type: rss, name: X, url: 'ftp://x/feed' }\n",
        );
        assert!(
            load_definitions(dir.path())
                .unwrap_err()
                .to_string()
                .contains("scheme")
        );

        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "a.yaml",
            "- { id: x, type: rss, name: X, defaults: { region: { country: GBR } } }\n",
        );
        assert!(matches!(
            load_definitions(dir.path()),
            Err(DefinitionError::Parse { .. })
        ));
    }

    #[test]
    fn config_hash_changes_with_definition() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.yaml", BBC);
        let mut def = load_definitions(dir.path()).unwrap().remove(0).1;
        let before = def.config_hash();
        def.enabled = false;
        assert_ne!(before, def.config_hash());
    }
}
