//! Geographic primitives: points, precision, scope and GeoJSON-compatible geometries.

use serde::{Deserialize, Serialize};

/// Invalid coordinates or geometry.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum GeoError {
    /// Latitude outside `-90..=90` or not finite.
    #[error("latitude must be finite and within -90..=90, got {0}")]
    Latitude(f64),
    /// Longitude outside `-180..=180` or not finite.
    #[error("longitude must be finite and within -180..=180, got {0}")]
    Longitude(f64),
    /// Geometry is structurally invalid.
    #[error("invalid geometry: {0}")]
    Geometry(&'static str),
}

/// A WGS84 point.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawPoint")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GeoPoint {
    lat: f64,
    lon: f64,
}

#[derive(Deserialize)]
struct RawPoint {
    lat: f64,
    lon: f64,
}

impl TryFrom<RawPoint> for GeoPoint {
    type Error = GeoError;
    fn try_from(raw: RawPoint) -> Result<Self, Self::Error> {
        Self::new(raw.lat, raw.lon)
    }
}

impl GeoPoint {
    /// Validates and creates a point.
    pub fn new(lat: f64, lon: f64) -> Result<Self, GeoError> {
        if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
            return Err(GeoError::Latitude(lat));
        }
        if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
            return Err(GeoError::Longitude(lon));
        }
        Ok(Self { lat, lon })
    }

    /// Latitude in degrees.
    pub fn lat(self) -> f64 {
        self.lat
    }

    /// Longitude in degrees.
    pub fn lon(self) -> f64 {
        self.lon
    }

    /// Great-circle distance in kilometres (haversine, mean Earth radius 6371.0088 km).
    pub fn distance_km(self, other: Self) -> f64 {
        const R: f64 = 6371.0088;
        let (p1, p2) = (self.lat.to_radians(), other.lat.to_radians());
        let dp = p2 - p1;
        let dl = (other.lon - self.lon).to_radians();
        let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
        2.0 * R * a.sqrt().atan2((1.0 - a).sqrt())
    }
}

/// How precisely an item's [`GeoPoint`] locates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum GeoPrecision {
    /// Coordinates from the source itself (e.g. an earthquake epicentre).
    Exact,
    /// City centroid.
    City,
    /// State / subdivision centroid.
    State,
    /// Country centroid.
    Country,
}

/// Geographic reach of a story.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum GeoScope {
    /// Local (city / region) relevance.
    Local,
    /// National relevance.
    National,
    /// International relevance.
    International,
}

/// A GeoJSON position: `[longitude, latitude]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema), schema(value_type = Vec<f64>))]
pub struct Position(pub [f64; 2]);

impl Position {
    fn validate(self) -> Result<(), GeoError> {
        GeoPoint::new(self.0[1], self.0[0]).map(|_| ())
    }
}

/// A GeoJSON geometry (RFC 7946) restricted to the types Wireroom uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "coordinates")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Geometry {
    /// A single position.
    Point(Position),
    /// A line through two or more positions.
    LineString(Vec<Position>),
    /// Linear rings: the first is the exterior, the rest are holes.
    Polygon(Vec<Vec<Position>>),
    /// Several polygons.
    MultiPolygon(Vec<Vec<Vec<Position>>>),
}

fn validate_ring(ring: &[Position]) -> Result<(), GeoError> {
    if ring.len() < 4 {
        return Err(GeoError::Geometry(
            "polygon rings need at least 4 positions",
        ));
    }
    if ring.first() != ring.last() {
        return Err(GeoError::Geometry("polygon rings must be closed"));
    }
    ring.iter().try_for_each(|p| p.validate())
}

fn validate_polygon(rings: &[Vec<Position>]) -> Result<(), GeoError> {
    if rings.is_empty() {
        return Err(GeoError::Geometry("polygon needs an exterior ring"));
    }
    rings.iter().try_for_each(|r| validate_ring(r))
}

impl Geometry {
    /// Checks coordinate ranges and structural rules (closed rings, minimum sizes).
    pub fn validate(&self) -> Result<(), GeoError> {
        match self {
            Self::Point(p) => p.validate(),
            Self::LineString(line) => {
                if line.len() < 2 {
                    return Err(GeoError::Geometry("line strings need at least 2 positions"));
                }
                line.iter().try_for_each(|p| p.validate())
            }
            Self::Polygon(rings) => validate_polygon(rings),
            Self::MultiPolygon(polys) => {
                if polys.is_empty() {
                    return Err(GeoError::Geometry(
                        "multipolygon needs at least one polygon",
                    ));
                }
                polys.iter().try_for_each(|p| validate_polygon(p))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_validation() {
        assert!(GeoPoint::new(51.5, -0.12).is_ok());
        assert!(GeoPoint::new(91.0, 0.0).is_err());
        assert!(GeoPoint::new(0.0, 181.0).is_err());
        assert!(GeoPoint::new(f64::NAN, 0.0).is_err());
        assert!(serde_json::from_str::<GeoPoint>(r#"{"lat":100,"lon":0}"#).is_err());
    }

    #[test]
    fn distance_london_paris() {
        let london = GeoPoint::new(51.5074, -0.1278).unwrap();
        let paris = GeoPoint::new(48.8566, 2.3522).unwrap();
        let d = london.distance_km(paris);
        assert!((d - 343.5).abs() < 2.0, "{d}");
    }

    #[test]
    fn geometry_geojson_shape() {
        let g = Geometry::Point(Position([10.0, 20.0]));
        assert_eq!(
            serde_json::to_value(&g).unwrap(),
            serde_json::json!({"type":"Point","coordinates":[10.0,20.0]})
        );
        let poly: Geometry = serde_json::from_value(serde_json::json!({
            "type": "Polygon",
            "coordinates": [[[0,0],[1,0],[1,1],[0,0]]]
        }))
        .unwrap();
        assert!(poly.validate().is_ok());
        let open = Geometry::Polygon(vec![vec![
            Position([0.0, 0.0]),
            Position([1.0, 0.0]),
            Position([1.0, 1.0]),
            Position([0.0, 1.0]),
        ]]);
        assert!(open.validate().is_err());
    }
}
