//! Builds source instances from definitions by adapter `type`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use wireroom_core::SourceId;

use crate::definition::{DefinitionError, SourceDefinition, load_definitions};
use crate::error::SourceError;
use crate::gdelt::GdeltSource;
use crate::rss::RssSource;
use crate::source::SharedSource;

/// Constructs an adapter from its definition.
pub type AdapterFactory = fn(&SourceDefinition) -> Result<SharedSource, SourceError>;

fn rss_factory(def: &SourceDefinition) -> Result<SharedSource, SourceError> {
    Ok(Arc::new(RssSource::from_definition(def)?))
}

fn gdelt_factory(def: &SourceDefinition) -> Result<SharedSource, SourceError> {
    Ok(Arc::new(GdeltSource::from_definition(def)?))
}

/// Adapter types known to this build. Adding a source *type* means implementing [`crate::Source`]
/// and registering a factory here.
pub fn builtin_factories() -> HashMap<&'static str, AdapterFactory> {
    let mut map: HashMap<&'static str, AdapterFactory> = HashMap::new();
    map.insert("rss", rss_factory);
    map.insert("gdelt", gdelt_factory);
    map
}

/// Building the registry failed.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// Definition files are invalid.
    #[error(transparent)]
    Definitions(#[from] DefinitionError),
    /// A definition names an unknown adapter type.
    #[error("source `{id}` has unknown type `{kind}` (known: {known})")]
    UnknownType {
        /// Source id.
        id: String,
        /// Type given.
        kind: String,
        /// Known types.
        known: String,
    },
    /// The adapter rejected its definition.
    #[error("source `{id}`: {source}")]
    Adapter {
        /// Source id.
        id: String,
        /// Cause.
        source: SourceError,
    },
}

/// One registered source.
#[derive(Clone)]
pub struct Registered {
    /// Its definition.
    pub definition: SourceDefinition,
    /// The adapter instance.
    pub source: SharedSource,
}

/// All configured sources, keyed by id.
#[derive(Clone, Default)]
pub struct SourceRegistry {
    sources: BTreeMap<SourceId, Registered>,
}

impl SourceRegistry {
    /// Instantiates every definition. Fails on the first unknown type or invalid definition so a
    /// broken config never silently drops sources.
    pub fn build(
        definitions: Vec<SourceDefinition>,
        factories: &HashMap<&'static str, AdapterFactory>,
    ) -> Result<Self, RegistryError> {
        let mut sources = BTreeMap::new();
        for definition in definitions {
            let factory = factories.get(definition.kind.as_str()).ok_or_else(|| {
                let mut known: Vec<&str> = factories.keys().copied().collect();
                known.sort_unstable();
                RegistryError::UnknownType {
                    id: definition.id.to_string(),
                    kind: definition.kind.clone(),
                    known: known.join(", "),
                }
            })?;
            let source = factory(&definition).map_err(|source| RegistryError::Adapter {
                id: definition.id.to_string(),
                source,
            })?;
            sources.insert(definition.id.clone(), Registered { definition, source });
        }
        Ok(Self { sources })
    }

    /// Loads definitions from `dir` and builds the registry with the built-in adapters.
    pub fn load(dir: &Path) -> Result<Self, RegistryError> {
        let defs = load_definitions(dir)?.into_iter().map(|(_, d)| d).collect();
        Self::build(defs, &builtin_factories())
    }

    /// Looks up a source.
    pub fn get(&self, id: &str) -> Option<&Registered> {
        self.sources.get(id)
    }

    /// All sources in id order.
    pub fn iter(&self) -> impl Iterator<Item = &Registered> {
        self.sources.values()
    }

    /// Ids of all sources.
    pub fn ids(&self) -> Vec<String> {
        self.sources.keys().map(ToString::to_string).collect()
    }

    /// Number of sources.
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_known_and_rejects_unknown_types() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.yaml"),
            "- { id: a, type: rss, name: A, url: 'https://a.example/feed' }\n",
        )
        .unwrap();
        let reg = SourceRegistry::load(dir.path()).unwrap();
        assert_eq!(reg.ids(), vec!["a".to_owned()]);

        std::fs::write(
            dir.path().join("b.yaml"),
            "- { id: b, type: carrier-pigeon, name: B }\n",
        )
        .unwrap();
        let err = SourceRegistry::load(dir.path()).err().unwrap().to_string();
        assert!(
            err.contains("unknown type `carrier-pigeon`") && err.contains("rss"),
            "{err}"
        );

        std::fs::write(
            dir.path().join("b.yaml"),
            "- { id: b, type: rss, name: B }\n",
        )
        .unwrap();
        let err = SourceRegistry::load(dir.path()).err().unwrap().to_string();
        assert!(err.contains("`url` is required"), "{err}");
    }
}
