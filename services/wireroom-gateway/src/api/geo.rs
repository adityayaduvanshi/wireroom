//! `GET /v1/geo/items`: GeoJSON for maps, with optional server-side grid clustering.

use std::collections::BTreeMap;
use std::f64::consts::PI;

use axum::Json;
use axum::extract::{RawQuery, State};
use serde_json::{Value, json};
use wireroom_core::{GeoPoint, Item};
use wireroom_storage::query::{ListSort, list_items};

use super::{parse_query, validate};
use crate::problem::Problem;
use crate::state::SharedState;

const DEFAULT_LIMIT: usize = 1000;
const MAX_LIMIT: usize = 5000;
const MAX_ZOOM: u8 = 20;

/// Web Mercator tile of a point at `zoom` (slippy-map numbering).
fn tile(p: GeoPoint, zoom: u8) -> (u32, u32) {
    let n = f64::from(1u32 << zoom);
    let lat = p.lat().clamp(-85.051_128, 85.051_128).to_radians();
    let x = ((p.lon() + 180.0) / 360.0 * n).floor();
    let y = ((1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / PI) / 2.0 * n).floor();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to [0, n)
    let clamp = |v: f64| v.clamp(0.0, n - 1.0) as u32;
    (clamp(x), clamp(y))
}

pub(crate) fn feature(item: &Item, point: GeoPoint) -> Value {
    let geometry = item
        .event
        .as_ref()
        .and_then(|e| e.geometry.as_ref())
        .and_then(|g| serde_json::to_value(g).ok())
        .unwrap_or_else(|| json!({ "type": "Point", "coordinates": [point.lon(), point.lat()] }));
    json!({
        "type": "Feature",
        "id": item.id.to_string(),
        "geometry": geometry,
        "properties": {
            "id": item.id.to_string(),
            "title": item.title,
            "item_type": item.item_type.as_str(),
            "source": item.source.id.as_str(),
            "published_at": item.published_at.format(&time::format_description::well_known::Rfc3339).ok(),
            "category": item.category.as_ref().map(ToString::to_string),
            "country": item.region.country.as_ref().map(ToString::to_string),
            "url": item.url.as_ref().map(ToString::to_string),
            "importance": item.importance,
            "geo_precision": item.geo_precision,
            "event_kind": item.event.as_ref().map(|e| e.kind.as_str().to_owned()),
            "severity": item.event.as_ref().map(|e| e.severity),
            "event_status": item.event.as_ref().map(|e| e.status),
            "native_severity": item.event.as_ref().and_then(|e| e.native_severity.as_ref()),
            "ends_at": item.event.as_ref().and_then(|e| e.ends_at).and_then(|t| t.format(&time::format_description::well_known::Rfc3339).ok()),
            "summary": item.summary,
        }
    })
}

fn cluster(items: &[(Item, GeoPoint)], zoom: u8) -> Vec<Value> {
    let mut cells: BTreeMap<(u32, u32), Vec<&(Item, GeoPoint)>> = BTreeMap::new();
    for entry in items {
        cells.entry(tile(entry.1, zoom)).or_default().push(entry);
    }
    cells
        .into_values()
        .map(|members| {
            if let [(item, point)] = members.as_slice() {
                return feature(item, *point);
            }
            #[allow(clippy::cast_precision_loss)] // cluster sizes are far below 2^52
            let n = members.len() as f64;
            let lat = members.iter().map(|(_, p)| p.lat()).sum::<f64>() / n;
            let lon = members.iter().map(|(_, p)| p.lon()).sum::<f64>() / n;
            let ids: Vec<String> = members
                .iter()
                .take(20)
                .map(|(i, _)| i.id.to_string())
                .collect();
            json!({
                "type": "Feature",
                "geometry": { "type": "Point", "coordinates": [lon, lat] },
                "properties": { "cluster": true, "point_count": members.len(), "item_ids": ids }
            })
        })
        .collect()
}

/// Items with coordinates as a GeoJSON `FeatureCollection`.
#[utoipa::path(
    get, path = "/v1/geo/items", tag = "geo",
    params(crate::openapi::FilterParams, crate::openapi::GeoParams),
    responses(
        (status = 200, description = "GeoJSON FeatureCollection (newest items first, at most `limit`)", body = Object, content_type = "application/geo+json"),
        (status = 400, description = "Invalid filter or parameters", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn items(
    State(state): State<SharedState>,
    RawQuery(raw): RawQuery,
) -> Result<([(axum::http::HeaderName, &'static str); 1], Json<Value>), Problem> {
    let (mut filter, params) = parse_query(&state, raw.as_deref())?;
    filter.has_geo = Some(true);
    let valid = validate(&state, &filter)?;
    let limit = params
        .limit
        .as_deref()
        .map(|l| {
            l.trim()
                .parse::<usize>()
                .ok()
                .filter(|l| (1..=MAX_LIMIT).contains(l))
        })
        .map_or(Ok(DEFAULT_LIMIT), |l| {
            l.ok_or_else(|| Problem::bad_request(format!("limit must be within 1..={MAX_LIMIT}")))
        })?;
    let zoom = params
        .cluster_zoom
        .as_deref()
        .map(|z| {
            z.trim()
                .parse::<u8>()
                .ok()
                .filter(|z| *z <= MAX_ZOOM)
                .ok_or_else(|| {
                    Problem::bad_request(format!("cluster_zoom must be within 0..={MAX_ZOOM}"))
                })
        })
        .transpose()?;
    let rows = list_items(
        &state.pool,
        &valid,
        ListSort::PublishedDesc,
        None,
        i64::try_from(limit).unwrap_or(1000),
    )
    .await
    .map_err(|e| Problem::internal(&e))?;
    let located: Vec<(Item, GeoPoint)> = rows
        .into_iter()
        .filter_map(|(i, _)| i.geo.map(|g| (i, g)))
        .collect();
    let features = match zoom {
        Some(z) => cluster(&located, z),
        None => located.iter().map(|(i, p)| feature(i, *p)).collect(),
    };
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/geo+json")],
        Json(
            json!({ "type": "FeatureCollection", "features": features, "meta": { "count": located.len(), "clustered": zoom.is_some() } }),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_match_slippy_map_numbering() {
        let london = GeoPoint::new(51.5074, -0.1278).unwrap();
        assert_eq!(tile(london, 0), (0, 0));
        assert_eq!(tile(london, 10), (511, 340));
        let sydney = GeoPoint::new(-33.8688, 151.2093).unwrap();
        assert_eq!(tile(sydney, 3), (7, 4));
    }
}
