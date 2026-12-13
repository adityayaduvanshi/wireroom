//! Map placement from the text (gazetteer), falling back to the source country's centroid.

use std::sync::Arc;

use wireroom_core::{
    ClassifiedField, CountryCode, GeoPrecision, GeoScope, ProvenanceSource, RawLocation,
};
use wireroom_geo::Precision;

use crate::draft::Draft;
use crate::knowledge::Knowledge;
use crate::pipeline::{Stage, StageContext, StageError};
use crate::stages::provenance;

/// Finds the place a story is about (city, subdivision or country named in the title, else in the
/// summary) and sets region, coordinates and precision. Items with source coordinates keep them.
/// Without a named place, the item is put at a jittered centroid of its (source) country.
pub struct GeoStage {
    knowledge: Arc<Knowledge>,
}

impl GeoStage {
    /// Creates the stage.
    pub fn new(knowledge: Arc<Knowledge>) -> Self {
        Self { knowledge }
    }
}

/// Reverse geocoding: a place within this distance gives the item its country and subdivision
/// (covers events just off a coast).
const NEAR_COUNTRY_KM: f64 = 300.0;
/// A city within this distance is named as the item's city.
const NEAR_CITY_KM: f64 = 50.0;

impl GeoStage {
    /// Places an item at the coordinates its source gave. The region comes from the source's
    /// country, else from the nearest gazetteer city.
    fn place_at_source_location(
        &self,
        draft: &mut Draft,
        ctx: &StageContext<'_>,
        location: &RawLocation,
    ) {
        draft.geo = Some(location.point);
        draft.geo_precision = Some(GeoPrecision::Exact);
        draft.classification.record(
            ClassifiedField::Geo,
            provenance(
                ProvenanceSource::SourceDefault,
                1.0,
                Some("source coordinates".into()),
            ),
        );
        let nearest = self
            .knowledge
            .gazetteer
            .nearest_city(location.point, NEAR_COUNTRY_KM);
        let given = location
            .country
            .as_deref()
            .and_then(|c| CountryCode::parse(c).ok());
        let country = given
            .clone()
            .or_else(|| nearest.map(|(city, _)| city.country.clone()));
        let Some(country) = country else {
            // Open ocean or a remote area: coordinates only.
            draft.region = wireroom_core::Region::default();
            return;
        };
        let mut region = ctx
            .taxonomy
            .region_for_country(country.as_str())
            .unwrap_or_default();
        let mut detail = given.as_ref().map(|_| "source country".to_owned());
        if let Some((city, km)) = nearest.filter(|(city, _)| city.country == country) {
            region.state.clone_from(&city.subdivision);
            if km <= NEAR_CITY_KM {
                region.city = Some(city.name.clone());
                region.geoname_id = Some(city.geoname_id);
            }
            if detail.is_none() {
                detail = Some(format!("nearest city {} ({km:.0} km)", city.name));
            }
        }
        let confidence = if given.is_some() { 0.9 } else { 0.75 };
        let source = if given.is_some() {
            ProvenanceSource::SourceDefault
        } else {
            ProvenanceSource::Gazetteer
        };
        draft.region = region;
        draft.classification.record(
            ClassifiedField::Region,
            provenance(source, confidence, detail),
        );
    }
}

impl Stage for GeoStage {
    fn name(&self) -> &'static str {
        "geo"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        if let Some(location) = draft.raw.location.clone() {
            self.place_at_source_location(draft, ctx, &location);
            return Ok(());
        }
        if draft.geo.is_some() {
            return Ok(());
        }
        let gazetteer = &self.knowledge.gazetteer;
        let source_country = draft
            .raw
            .source
            .reference
            .country
            .clone()
            .or_else(|| draft.region.country.clone());
        let seed = draft
            .url
            .as_ref()
            .map_or_else(|| draft.title.clone(), ToString::to_string);

        if let Some(p) = gazetteer.locate(
            &draft.title,
            draft.summary.as_deref(),
            source_country.as_ref(),
            &seed,
        ) {
            let mut region = ctx
                .taxonomy
                .region_for_country(p.country.as_str())
                .unwrap_or_default();
            region.state.clone_from(&p.state);
            if let Some(city) = &p.city {
                region.city = Some(city.name.clone());
                region.geoname_id = Some(city.geoname_id);
            }
            if source_country.as_ref().is_some_and(|s| *s != p.country) {
                draft.scope = Some(GeoScope::International);
            }
            draft.region = region;
            draft.geo = p.point;
            draft.geo_precision = Some(match p.precision {
                Precision::City => GeoPrecision::City,
                Precision::State => GeoPrecision::State,
                Precision::Country => GeoPrecision::Country,
            });
            let confidence = match (p.precision, p.in_title) {
                (Precision::City, true) => 0.8,
                (Precision::State, true) => 0.75,
                (Precision::Country, true) => 0.7,
                (Precision::City, false) => 0.65,
                (Precision::State, false) => 0.6,
                (Precision::Country, false) => 0.55,
            };
            let detail = Some(format!(
                "{} ({})",
                p.evidence,
                if p.in_title { "title" } else { "summary" }
            ));
            draft.classification.record(
                ClassifiedField::Region,
                provenance(ProvenanceSource::Gazetteer, confidence, detail.clone()),
            );
            draft.classification.record(
                ClassifiedField::Geo,
                provenance(ProvenanceSource::Gazetteer, confidence, detail),
            );
            if let Some(city) = &p.city {
                draft.entities.places.push(city.name.clone());
            }
            return Ok(());
        }

        if let Some(country) = draft.region.country.clone()
            && let Some(point) = gazetteer.country_point(&country, &seed)
        {
            draft.geo = Some(point);
            draft.geo_precision = Some(GeoPrecision::Country);
            draft.classification.record(
                ClassifiedField::Geo,
                provenance(
                    ProvenanceSource::SourceDefault,
                    0.3,
                    Some("country centroid".into()),
                ),
            );
        }
        Ok(())
    }
}
