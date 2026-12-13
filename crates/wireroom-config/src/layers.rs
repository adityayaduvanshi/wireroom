//! Map layer definitions (`config/layers.yaml`).
//!
//! A layer is an item filter plus display hints. Clients (the dashboard) build their layer panel
//! from `/v1/layers`, so adding a layer is a YAML change: no code, no frontend change.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::duration::HumanDuration;

/// How a layer is drawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerStyle {
    /// Icon name (a hint; clients map it to their icon set).
    pub icon: String,
    /// Base colour (`#rrggbb`).
    pub color: String,
    /// Colours for increasing severity, low to high; clients interpolate by `severity`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub severity_colors: Vec<String>,
    /// Marker radius in pixels at severity 0 and 1.
    #[serde(default = "default_radius")]
    pub radius: [f32; 2],
    /// Fill opacity for areas (polygons).
    #[serde(default = "default_fill_opacity")]
    pub fill_opacity: f32,
}

fn default_radius() -> [f32; 2] {
    [4.0, 14.0]
}

fn default_fill_opacity() -> f32 {
    0.25
}

/// One map layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerDefinition {
    /// Stable id (kebab-case), used in `/v1/layers/{id}` and the `layer` filter.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Short description (what, from where).
    #[serde(default)]
    pub description: String,
    /// Item filter (the API filter grammar, as JSON/YAML). May not use `layer`.
    pub filter: serde_json::Value,
    /// Display hints.
    pub style: LayerStyle,
    /// Shown when a client first opens.
    #[serde(default)]
    pub default_on: bool,
    /// How often clients should refetch the layer (live updates also arrive over WebSocket).
    pub refresh_interval: HumanDuration,
    /// Default time window of `/v1/layers/{id}` (items published within it).
    pub window: HumanDuration,
    /// Only events still in effect: status `active` and not past `ends_at`.
    #[serde(default)]
    pub active_only: bool,
    /// Most features returned by `/v1/layers/{id}` (highest severity first).
    #[serde(default = "default_max_features")]
    pub max_features: u32,
    /// Data attribution shown with the layer.
    #[serde(default)]
    pub attribution: String,
}

fn default_max_features() -> u32 {
    2000
}

/// The layer file is invalid.
#[derive(Debug, thiserror::Error)]
pub enum LayerLoadError {
    /// Unreadable.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// Not a list of layer definitions.
    #[error("cannot parse {path}: {reason}")]
    Parse {
        /// File.
        path: PathBuf,
        /// Cause.
        reason: String,
    },
    /// A definition breaks a rule.
    #[error("layer `{id}`: {reason}")]
    Invalid {
        /// Layer id.
        id: String,
        /// What is wrong.
        reason: String,
    },
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn is_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Checks one definition (filter syntax is checked by the API against the taxonomy).
fn validate(layer: &LayerDefinition) -> Result<(), String> {
    if !is_slug(&layer.id) {
        return Err("id must be kebab-case (a-z, 0-9, -)".into());
    }
    if layer.name.trim().is_empty() {
        return Err("name is required".into());
    }
    if !layer.filter.is_object() {
        return Err("filter must be a mapping of filter fields".into());
    }
    if layer.filter.get("layer").is_some() {
        return Err("filter may not use `layer`".into());
    }
    let style = &layer.style;
    if !is_color(&style.color) || !style.severity_colors.iter().all(|c| is_color(c)) {
        return Err("colours must be #rrggbb".into());
    }
    if !(style.radius[0] > 0.0 && style.radius[0] <= style.radius[1] && style.radius[1] <= 64.0) {
        return Err("radius must be [min, max] with 0 < min <= max <= 64".into());
    }
    if !(0.0..=1.0).contains(&style.fill_opacity) {
        return Err("fill_opacity must be within 0..=1".into());
    }
    if !(1..=10_000).contains(&layer.max_features) {
        return Err("max_features must be 1-10000".into());
    }
    Ok(())
}

/// Loads and validates `path` (a YAML list of layers). A missing file means no layers.
pub fn load_layers(path: &Path) -> Result<Vec<LayerDefinition>, LayerLoadError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(LayerLoadError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let layers: Vec<LayerDefinition> =
        serde_saphyr::from_str(&text).map_err(|e| LayerLoadError::Parse {
            path: path.to_owned(),
            reason: e.to_string(),
        })?;
    let mut seen = HashSet::new();
    for layer in &layers {
        validate(layer).map_err(|reason| LayerLoadError::Invalid {
            id: layer.id.clone(),
            reason,
        })?;
        if !seen.insert(layer.id.as_str()) {
            return Err(LayerLoadError::Invalid {
                id: layer.id.clone(),
                reason: "duplicate id".into(),
            });
        }
    }
    Ok(layers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_layers_are_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/layers.yaml");
        let layers = load_layers(&path).unwrap();
        assert!(layers.len() >= 6, "{}", layers.len());
        assert!(layers.iter().any(|l| l.id == "earthquakes" && l.default_on));
    }

    #[test]
    fn rejects_bad_definitions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layers.yaml");
        let write = |body: &str| std::fs::write(&path, body).unwrap();
        let base = "- id: quakes\n  name: Quakes\n  filter: { event_kind: earthquake }\n  style: { icon: quake, color: '#ff0000' }\n  refresh_interval: 5m\n  window: 24h\n";
        write(base);
        assert_eq!(load_layers(&path).unwrap().len(), 1);
        write(&format!("{base}{base}"));
        assert!(
            load_layers(&path)
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        write(&base.replace("'#ff0000'", "red"));
        assert!(
            load_layers(&path)
                .unwrap_err()
                .to_string()
                .contains("#rrggbb")
        );
        write(&base.replace("{ event_kind: earthquake }", "{ layer: other }"));
        assert!(load_layers(&path).is_err());
        assert_eq!(load_layers(&dir.path().join("none.yaml")).unwrap().len(), 0);
    }
}
