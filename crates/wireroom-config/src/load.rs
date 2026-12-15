//! Layered config loading: `default.yaml` → `<environment>.yaml` → `WIREROOM__*` env variables.

use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized};
use serde_saphyr::figment::Yaml;

use crate::app::{AppConfig, ConfigIssue};

/// Env var selecting the environment overlay file.
pub const ENV_VAR_ENVIRONMENT: &str = "WIREROOM_ENV";
/// Env var pointing to the config directory.
pub const ENV_VAR_CONFIG_DIR: &str = "WIREROOM_CONFIG_DIR";
/// Prefix of override variables; `__` separates nesting levels (`WIREROOM__DATABASE__URL`).
pub const ENV_OVERRIDE_PREFIX: &str = "WIREROOM__";

/// Loading or validating configuration failed.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The base config file is missing.
    #[error("config file not found: {0}")]
    MissingFile(PathBuf),
    /// The environment name is unusable as a file name.
    #[error("invalid environment name `{0}`: use letters, digits, '-' or '_'")]
    InvalidEnvironment(String),
    /// A provider failed or the merged data did not match the schema.
    #[error("cannot load configuration: {0}")]
    Figment(#[from] Box<figment::Error>),
    /// Values are well-formed but violate validation rules.
    #[error("invalid configuration:\n  - {}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n  - "))]
    Invalid(Vec<ConfigIssue>),
}

/// Builds the layered configuration.
#[derive(Debug, Clone)]
pub struct ConfigLoader {
    dir: PathBuf,
    environment: String,
}

impl ConfigLoader {
    /// Creates a loader for a config directory and environment.
    pub fn new(dir: impl Into<PathBuf>, environment: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            environment: environment.into(),
        }
    }

    /// Reads `WIREROOM_CONFIG_DIR` (default `config`) and `WIREROOM_ENV` (default `development`).
    pub fn from_env() -> Self {
        let dir = std::env::var_os(ENV_VAR_CONFIG_DIR)
            .map_or_else(|| PathBuf::from("config"), PathBuf::from);
        let environment =
            std::env::var(ENV_VAR_ENVIRONMENT).unwrap_or_else(|_| "development".to_owned());
        Self::new(dir, environment)
    }

    /// The config directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The selected environment.
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The merged provider stack, for callers that need extra extraction.
    pub fn figment(&self) -> Result<Figment, ConfigError> {
        let env_ok = !self.environment.is_empty()
            && self
                .environment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !env_ok {
            return Err(ConfigError::InvalidEnvironment(self.environment.clone()));
        }
        let base = self.dir.join("default.yaml");
        if !base.is_file() {
            return Err(ConfigError::MissingFile(base));
        }
        Ok(Figment::new()
            .merge(Yaml::file_exact(base))
            .merge(Yaml::file_exact(
                self.dir.join(format!("{}.yaml", self.environment)),
            ))
            .merge(Serialized::default("environment", &self.environment))
            .merge(Env::prefixed(ENV_OVERRIDE_PREFIX).split("__")))
    }

    /// Loads, resolves relative paths and validates the configuration.
    pub fn load(&self) -> Result<AppConfig, ConfigError> {
        let mut config: AppConfig = self.figment()?.extract().map_err(Box::new)?;
        if config.taxonomy.dir.is_relative() {
            config.taxonomy.dir = self.dir.join(&config.taxonomy.dir);
        }
        if config.enricher.rules_dir.is_relative() {
            config.enricher.rules_dir = self.dir.join(&config.enricher.rules_dir);
        }
        if config.markets.calendar_file.is_relative() {
            config.markets.calendar_file = self.dir.join(&config.markets.calendar_file);
        }
        if config.gateway.layers_file.is_relative() {
            config.gateway.layers_file = self.dir.join(&config.gateway.layers_file);
        }
        if config.sources.dir.is_relative() {
            config.sources.dir = self.dir.join(&config.sources.dir);
        }
        config.validate().map_err(ConfigError::Invalid)?;
        Ok(config)
    }
}

#[cfg(test)]
#[allow(clippy::result_large_err)] // figment::Jail's closure signature, not ours
mod tests {
    use super::*;
    use crate::app::LogFormat;

    fn repo_config_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config")
    }

    #[test]
    fn loads_repository_config_for_every_environment() {
        // Jail serializes tests that touch process env vars.
        figment::Jail::expect_with(|_| {
            for env in ["development", "production"] {
                let config = ConfigLoader::new(repo_config_dir(), env).load().unwrap();
                assert_eq!(config.environment, env);
                assert!(config.taxonomy.dir.ends_with("taxonomy"));
            }
            Ok(())
        });
    }

    #[test]
    fn env_overrides_and_validation() {
        figment::Jail::expect_with(|jail| {
            let dir = repo_config_dir();
            jail.set_env("WIREROOM__TELEMETRY__LOG_FORMAT", "pretty");
            jail.set_env("WIREROOM__DATABASE__MAX_CONNECTIONS", "3");
            let config = ConfigLoader::new(&dir, "development").load().unwrap();
            assert_eq!(config.telemetry.log_format, LogFormat::Pretty);
            assert_eq!(config.database.max_connections, 3);

            jail.set_env("WIREROOM__DATABASE__MIN_CONNECTIONS", "10");
            let err = ConfigLoader::new(&dir, "development").load().unwrap_err();
            assert!(
                err.to_string().contains("database.min_connections"),
                "{err}"
            );
            Ok(())
        });
    }

    #[test]
    fn unknown_keys_are_rejected() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("WIREROOM__DATABASE__MAX_CONECTIONS", "3");
            let err = ConfigLoader::new(repo_config_dir(), "development")
                .load()
                .unwrap_err();
            assert!(err.to_string().contains("max_conections"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn missing_dir_and_bad_environment() {
        let missing = ConfigLoader::new("does/not/exist", "development")
            .load()
            .unwrap_err();
        assert!(matches!(missing, ConfigError::MissingFile(_)));
        let bad = ConfigLoader::new(repo_config_dir(), "../etc")
            .load()
            .unwrap_err();
        assert!(matches!(bad, ConfigError::InvalidEnvironment(_)));
    }
}
