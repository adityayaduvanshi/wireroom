//! Map placement from the text (gazetteer), falling back to the source country's centroid.

use std::sync::Arc;

use wireroom_core::{ClassifiedField, GeoPrecision, GeoScope, ProvenanceSource};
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

impl Stage for GeoStage {
    fn name(&self) -> &'static str {
        "geo"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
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
