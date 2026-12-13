//! The wire format of a filter: JSON body / WebSocket subscription, or URL query parameters.

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

use crate::error::{FilterError, FilterIssue};

/// A radius search.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NearSpec {
    /// Latitude of the centre.
    pub lat: f64,
    /// Longitude of the centre.
    pub lon: f64,
    /// Radius in kilometres.
    pub radius_km: f64,
}

/// Accepts `"US"` as well as `["US", "GB"]` for list fields.
fn one_or_many<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(s)) => vec![s],
        Some(OneOrMany::Many(v)) => v,
    })
}

/// A filter as sent by a client. Every field is optional; values within a list field are OR-ed,
/// fields are AND-ed. Unknown fields are rejected.
///
/// The same structure is used by `GET /v1/items` (query parameters), `POST /v1/items/search`
/// (JSON body), WebSocket subscriptions and SSE.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    /// Item types: `news`, `quote`, `crypto`, `forex`, `commodity`, `index`, `weather`, `social`, `event`.
    #[serde(
        rename = "type",
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[schema(example = json!(["news"]))]
    pub item_type: Vec<String>,
    /// Category ids or aliases; matches an item's category **or** subcategory.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[schema(example = json!(["politics", "technology"]))]
    pub category: Vec<String>,
    /// Subcategory ids.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub subcategory: Vec<String>,
    /// Items with **any** of these tags.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    /// Items with **all** of these tags.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags_all: Vec<String>,
    /// Continents (`africa`, `americas`, `antarctica`, `asia`, `europe`, `oceania`).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub continent: Vec<String>,
    /// UN M49 subregions; a sub-region also matches its intermediate regions.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub subregion: Vec<String>,
    /// ISO 3166-1 alpha-2 country codes.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[schema(example = json!(["IN", "GB"]))]
    pub country: Vec<String>,
    /// ISO 3166-2 subdivision codes.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub state: Vec<String>,
    /// City names (case-insensitive exact match).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub city: Vec<String>,
    /// Blocs (`EU`, `G20`, `ASEAN`, ...): items from any member country.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub bloc: Vec<String>,
    /// `local`, `national`, `international`.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub scope: Vec<String>,
    /// ISO 639-1 language codes.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub lang: Vec<String>,
    /// Source ids.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub source: Vec<String>,
    /// Only sources with reliability tier ≤ this (1 = most reliable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_tier_max: Option<u8>,
    /// Any named entity (person, organization, place or ticker).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub entity: Vec<String>,
    /// People.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub person: Vec<String>,
    /// Organizations.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub org: Vec<String>,
    /// Tickers (mentioned, or the quote's own symbol).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub ticker: Vec<String>,
    /// Exchanges of market items.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub exchange: Vec<String>,
    /// Full-text query over title and summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Minimum sentiment (-1..=1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentiment_min: Option<f32>,
    /// Maximum sentiment (-1..=1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sentiment_max: Option<f32>,
    /// Minimum importance (0..=1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub importance_min: Option<f32>,
    /// Story cluster id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<String>,
    /// Published at or after: RFC 3339 timestamp, or a duration ago (`24h`, `7d`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "24h")]
    pub from: Option<String>,
    /// Published before: RFC 3339 timestamp, or a duration ago.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Only items with (or without) an image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_image: Option<bool>,
    /// Bounding box `[min_lon, min_lat, max_lon, max_lat]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = json!([-10.0, 35.0, 30.0, 60.0]))]
    pub bbox: Option<Vec<f64>>,
    /// Radius search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<NearSpec>,
    /// Only items with (or without) map coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_geo: Option<bool>,
    /// `exact`, `city`, `state`, `country`.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub geo_precision: Vec<String>,
    /// Event kinds (`earthquake`, `wildfire`, ...).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub event_kind: Vec<String>,
    /// Minimum normalized event severity (0..=1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity_min: Option<f32>,
    /// Map layers (`/v1/layers`): shorthand for each layer's own filter. Several layers match
    /// items of any of them.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub layer: Vec<String>,
    /// Exclude these categories (matched against category and subcategory).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub exclude_category: Vec<String>,
    /// Exclude these sources.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub exclude_source: Vec<String>,
    /// Exclude these countries (items without a country are kept).
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub exclude_country: Vec<String>,
    /// Exclude these event kinds (items that are not events are kept), e.g. `flight`.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub exclude_event_kind: Vec<String>,
}

/// Query parameters that are not filter fields (handled by the endpoint).
pub const RESERVED_PARAMS: &[&str] = &[
    "sort",
    "limit",
    "cursor",
    "fields",
    "cluster_zoom",
    "translate_to",
    "client",
    "since",
    "window",
];

fn split_list(value: &str) -> impl Iterator<Item = String> + '_ {
    value
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn parse_number<T: std::str::FromStr>(
    field: &str,
    value: &str,
    issues: &mut Vec<FilterIssue>,
) -> Option<T> {
    let parsed = value.trim().parse().ok();
    if parsed.is_none() {
        issues.push(FilterIssue::new(
            field,
            format!("`{value}` is not a valid number"),
        ));
    }
    parsed
}

fn parse_bool(field: &str, value: &str, issues: &mut Vec<FilterIssue>) -> Option<bool> {
    match value.trim() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        other => {
            issues.push(FilterIssue::new(
                field,
                format!("`{other}` is not true or false"),
            ));
            None
        }
    }
}

fn parse_floats(
    field: &str,
    value: &str,
    expected: usize,
    issues: &mut Vec<FilterIssue>,
) -> Option<Vec<f64>> {
    let parts: Vec<&str> = value.split(',').map(str::trim).collect();
    if parts.len() != expected {
        issues.push(FilterIssue::new(
            field,
            format!("expected {expected} comma-separated numbers"),
        ));
        return None;
    }
    let numbers: Option<Vec<f64>> = parts.iter().map(|p| p.parse().ok()).collect();
    if numbers.is_none() {
        issues.push(FilterIssue::new(
            field,
            format!("`{value}` contains a value that is not a number"),
        ));
    }
    numbers
}

impl Filter {
    /// Parses URL query parameters. List fields accept comma-separated values and/or repeated
    /// parameters (`country=US,GB` or `country=US&country=GB`); `bbox=minLon,minLat,maxLon,maxLat`;
    /// `near=lat,lon,radius_km`. Returns the filter and the reserved (non-filter) parameters.
    #[allow(clippy::too_many_lines)] // one arm per filter field
    pub fn from_query(query: &str) -> Result<(Self, Vec<(String, String)>), FilterError> {
        let mut f = Self::default();
        let mut reserved = Vec::new();
        let mut issues = Vec::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            let (key, value) = (key.into_owned(), value.into_owned());
            let list: Option<&mut Vec<String>> = match key.as_str() {
                "type" => Some(&mut f.item_type),
                "category" => Some(&mut f.category),
                "subcategory" => Some(&mut f.subcategory),
                "tags" => Some(&mut f.tags),
                "tags_all" => Some(&mut f.tags_all),
                "continent" => Some(&mut f.continent),
                "subregion" => Some(&mut f.subregion),
                "country" => Some(&mut f.country),
                "state" => Some(&mut f.state),
                "city" => Some(&mut f.city),
                "bloc" => Some(&mut f.bloc),
                "scope" => Some(&mut f.scope),
                "lang" => Some(&mut f.lang),
                "source" => Some(&mut f.source),
                "entity" => Some(&mut f.entity),
                "person" => Some(&mut f.person),
                "org" => Some(&mut f.org),
                "ticker" => Some(&mut f.ticker),
                "exchange" => Some(&mut f.exchange),
                "geo_precision" => Some(&mut f.geo_precision),
                "event_kind" => Some(&mut f.event_kind),
                "layer" => Some(&mut f.layer),
                "exclude_category" => Some(&mut f.exclude_category),
                "exclude_source" => Some(&mut f.exclude_source),
                "exclude_country" => Some(&mut f.exclude_country),
                "exclude_event_kind" => Some(&mut f.exclude_event_kind),
                _ => None,
            };
            if let Some(list) = list {
                // Cities may contain commas rarely; still split for consistency with other fields.
                list.extend(split_list(&value));
                continue;
            }
            match key.as_str() {
                "q" => f.q = Some(value),
                "from" => f.from = Some(value),
                "to" => f.to = Some(value),
                "cluster_id" => f.cluster_id = Some(value),
                "source_tier_max" => f.source_tier_max = parse_number(&key, &value, &mut issues),
                "sentiment_min" => f.sentiment_min = parse_number(&key, &value, &mut issues),
                "sentiment_max" => f.sentiment_max = parse_number(&key, &value, &mut issues),
                "importance_min" => f.importance_min = parse_number(&key, &value, &mut issues),
                "severity_min" => f.severity_min = parse_number(&key, &value, &mut issues),
                "has_image" => f.has_image = parse_bool(&key, &value, &mut issues),
                "has_geo" => f.has_geo = parse_bool(&key, &value, &mut issues),
                "bbox" => f.bbox = parse_floats(&key, &value, 4, &mut issues),
                "near" => {
                    f.near = parse_floats(&key, &value, 3, &mut issues).map(|v| NearSpec {
                        lat: v[0],
                        lon: v[1],
                        radius_km: v[2],
                    });
                }
                k if RESERVED_PARAMS.contains(&k) => reserved.push((key, value)),
                _ => issues.push(FilterIssue::new(&key, "unknown parameter".to_owned())),
            }
        }
        if issues.is_empty() {
            Ok((f, reserved))
        } else {
            Err(FilterError(issues))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_query_lists_and_scalars() {
        let (f, reserved) = Filter::from_query(
            "country=US,GB&country=IN&type=news&q=climate+summit&from=24h&has_image=true&bbox=-10,35,30,60&near=51.5,-0.1,25&limit=10&sort=-importance",
        )
        .unwrap();
        assert_eq!(f.country, vec!["US", "GB", "IN"]);
        assert_eq!(f.item_type, vec!["news"]);
        assert_eq!(f.q.as_deref(), Some("climate summit"));
        assert_eq!(f.has_image, Some(true));
        assert_eq!(f.bbox, Some(vec![-10.0, 35.0, 30.0, 60.0]));
        assert_eq!(
            f.near,
            Some(NearSpec {
                lat: 51.5,
                lon: -0.1,
                radius_km: 25.0
            })
        );
        assert_eq!(
            reserved,
            vec![
                ("limit".into(), "10".into()),
                ("sort".into(), "-importance".into())
            ]
        );
    }

    #[test]
    fn rejects_unknown_and_malformed_parameters() {
        let err = Filter::from_query("colour=red&sentiment_min=abc&bbox=1,2,3&has_geo=maybe")
            .unwrap_err();
        let fields: Vec<&str> = err.0.iter().map(|i| i.field.as_str()).collect();
        assert_eq!(fields, vec!["colour", "sentiment_min", "bbox", "has_geo"]);
    }

    #[test]
    fn json_accepts_scalar_or_array_and_rejects_unknown_fields() {
        let f: Filter =
            serde_json::from_str(r#"{"country":"US","category":["politics"],"type":"news"}"#)
                .unwrap();
        assert_eq!(f.country, vec!["US"]);
        assert_eq!(f.item_type, vec!["news"]);
        assert!(serde_json::from_str::<Filter>(r#"{"colour":"red"}"#).is_err());
    }
}
