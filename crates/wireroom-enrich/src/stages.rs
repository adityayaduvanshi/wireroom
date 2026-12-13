//! Stages: normalize, dedupe keys, language detection, source-default classification, and
//! country-centroid map placement.

use std::collections::{HashMap, HashSet};

use lingua::{LanguageDetector, LanguageDetectorBuilder};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use wireroom_core::{
    CategoryId, ClassifiedField, Confidence, GeoPoint, GeoPrecision, Importance, Item,
    LanguageCode, Provenance, ProvenanceSource, Tag, Taxonomy,
};

use crate::draft::Draft;
use crate::pipeline::{Stage, StageContext, StageError};
use crate::text::{canonical_url, clamp_chars, clean_text};

fn provenance(source: ProvenanceSource, confidence: f64, detail: Option<String>) -> Provenance {
    #[allow(clippy::cast_possible_truncation)] // confidences are in 0..=1
    let confidence = Confidence::clamped(confidence as f32);
    Provenance {
        source,
        confidence,
        detail,
    }
}

/// Cleans text, canonicalizes URLs and fixes dates. Critical: an item without a usable title is
/// rejected.
pub struct NormalizeStage {
    /// Summary length cap in characters.
    pub summary_max_chars: usize,
}

impl Stage for NormalizeStage {
    fn name(&self) -> &'static str {
        "normalize"
    }

    fn critical(&self) -> bool {
        true
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        let title = clamp_chars(
            &clean_text(&draft.raw.title),
            wireroom_core::item::MAX_TITLE_CHARS,
        );
        if title.is_empty() {
            return Err(StageError::Rejected("title is empty after cleaning".into()));
        }
        let summary = draft
            .raw
            .summary
            .as_deref()
            .map(clean_text)
            .filter(|s| !s.is_empty() && *s != title)
            .map(|s| clamp_chars(&s, self.summary_max_chars));
        draft.title = title;
        draft.summary = summary;
        draft.url = draft.raw.url.as_deref().and_then(canonical_url);
        draft.image_url = draft.raw.image_url.as_deref().and_then(canonical_url);

        // Dates: prefer published, then updated, then fetch time; reject implausible values.
        let fetched = draft.raw.fetched_at;
        let candidate = draft.raw.published_at.or(draft.raw.updated_at);
        let plausible =
            |t: OffsetDateTime| t <= ctx.now + Duration::minutes(10) && t.year() >= 1990;
        draft.published_at = match candidate {
            Some(t) if plausible(t) => t,
            Some(t) => {
                draft
                    .extra
                    .insert("published_at_reported".into(), t.to_string().into());
                fetched
            }
            None => fetched,
        }
        .to_offset(time::UtcOffset::UTC);
        if let Some(guid) = &draft.raw.guid {
            draft.extra.insert("guid".into(), guid.clone().into());
        }
        if !draft.raw.authors.is_empty() {
            draft
                .extra
                .insert("authors".into(), draft.raw.authors.clone().into());
        }
        Ok(())
    }
}

fn hash(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

/// Computes exact-duplicate keys: canonical URL hash (cross-source) and source + GUID hash.
/// Critical: without at least one key the item cannot be stored idempotently.
pub struct DedupeKeysStage;

impl Stage for DedupeKeysStage {
    fn name(&self) -> &'static str {
        "dedupe_keys"
    }

    fn critical(&self) -> bool {
        true
    }

    fn apply(&self, draft: &mut Draft, _ctx: &StageContext<'_>) -> Result<(), StageError> {
        let source = draft.raw.source.reference.id.as_str().to_owned();
        let mut keys = Vec::new();
        if let Some(url) = &draft.url {
            keys.push(format!("url:{}", hash(url.as_str())));
        }
        if let Some(guid) = draft
            .raw
            .guid
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            keys.push(format!("guid:{source}:{}", hash(guid)));
        }
        if keys.is_empty() {
            let basis = format!(
                "{}|{}",
                draft.title.to_lowercase(),
                draft.published_at.date()
            );
            keys.push(format!("title:{source}:{}", hash(&basis)));
        }
        draft.keys = keys;
        Ok(())
    }
}

/// Drops capitalized words that do not start a sentence (names of people and places), keeping
/// the words that carry the language. Scripts without case are unaffected.
fn strip_proper_nouns(text: &str) -> String {
    let mut out = Vec::new();
    let mut sentence_start = true;
    for word in text.split_whitespace() {
        let capitalized = word
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(char::is_uppercase);
        if sentence_start || !capitalized {
            out.push(word);
        }
        sentence_start = word.ends_with(['.', '!', '?', ':', ';']);
    }
    out.join(" ")
}

/// Language detection: `lingua` on title + summary; falls back to the feed-declared language,
/// the source default, then `whatlang`.
pub struct LanguageStage {
    detector: LanguageDetector,
    min_confidence: f64,
    expected_weight: f64,
}

impl LanguageStage {
    /// Builds the detector for all languages compiled into this binary.
    pub fn new(min_confidence: f64, expected_weight: f64) -> Self {
        Self {
            detector: LanguageDetectorBuilder::from_all_languages().build(),
            min_confidence,
            expected_weight: expected_weight.max(1.0),
        }
    }

    fn scores(&self, text: &str) -> HashMap<String, f64> {
        self.detector
            .compute_language_confidence_values(text)
            .into_iter()
            .map(|(lang, p)| (lang.iso_code_639_1().to_string(), p))
            .collect()
    }

    /// Best language and its confidence. Scores of the full text and of the text without
    /// mid-sentence capitalized words (mostly foreign names, whose letters can make the detector
    /// rule out the real language) are averaged, then the expected languages get a prior.
    fn detect(&self, text: &str, expected: &[String]) -> Option<(String, f64)> {
        let full = self.scores(text);
        let stripped_text = strip_proper_nouns(text);
        let stripped = if stripped_text.split_whitespace().count() >= 3 {
            self.scores(&stripped_text)
        } else {
            full.clone()
        };
        let weighted: Vec<(String, f64)> = full
            .keys()
            .chain(stripped.keys())
            .collect::<HashSet<_>>()
            .into_iter()
            .map(|code| {
                let p = (full.get(code).unwrap_or(&0.0) + stripped.get(code).unwrap_or(&0.0)) / 2.0;
                let w = if expected.contains(code) {
                    self.expected_weight
                } else {
                    1.0
                };
                (code.clone(), p * w)
            })
            .collect();
        let total: f64 = weighted.iter().map(|(_, p)| p).sum();
        if total <= 0.0 {
            return None;
        }
        weighted
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(code, p)| (code, p / total))
    }

    fn known(taxonomy: &Taxonomy, code: &str) -> Option<LanguageCode> {
        let code = LanguageCode::parse(code).ok()?;
        taxonomy.language(code.as_str()).map(|_| code)
    }
}

impl Stage for LanguageStage {
    fn name(&self) -> &'static str {
        "language"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        let text = match &draft.summary {
            Some(s) => format!("{}. {s}", draft.title),
            None => draft.title.clone(),
        };
        let declared = draft
            .raw
            .language
            .as_deref()
            .and_then(|l| l.split(['-', '_']).next())
            .and_then(|l| Self::known(ctx.taxonomy, l));
        let expected: Vec<String> = [
            declared.as_ref(),
            draft.raw.source.defaults.language.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|c| c.as_str().to_owned())
        .collect();
        if let Some((code, confidence)) = self.detect(&text, &expected)
            && confidence >= self.min_confidence
            && let Some(code) = Self::known(ctx.taxonomy, &code)
        {
            draft.language = Some(code);
            draft.classification.record(
                ClassifiedField::Language,
                provenance(ProvenanceSource::Ml, confidence, Some("lingua".into())),
            );
            return Ok(());
        }
        if let Some(code) = declared {
            draft.language = Some(code);
            draft.classification.record(
                ClassifiedField::Language,
                provenance(
                    ProvenanceSource::SourceDefault,
                    0.6,
                    Some("feed language".into()),
                ),
            );
            return Ok(());
        }
        if let Some(code) = draft.raw.source.defaults.language.clone() {
            draft.language = Some(code);
            draft.classification.record(
                ClassifiedField::Language,
                provenance(
                    ProvenanceSource::SourceDefault,
                    0.5,
                    Some("source default".into()),
                ),
            );
            return Ok(());
        }
        let iso3 = whatlang::detect(&text).map(|info| (info.lang().code(), info.confidence()));
        let code = iso3.and_then(|(code3, conf)| {
            ctx.taxonomy
                .data()
                .languages
                .iter()
                .find(|l| l.iso639_3.as_deref() == Some(code3))
                .map(|l| (l.code.clone(), conf))
        });
        match code {
            Some((code, confidence)) => {
                draft.language = Some(code);
                draft.classification.record(
                    ClassifiedField::Language,
                    provenance(ProvenanceSource::Ml, confidence, Some("whatlang".into())),
                );
                Ok(())
            }
            None => Err(StageError::Failed(
                "language could not be determined".into(),
            )),
        }
    }
}

/// Applies the source's defaults: item type, category/subcategory (validated against the
/// taxonomy), region (filled from the country), scope, tags, and a tier-based importance
/// baseline. Feed categories become tags.
pub struct SourceDefaultsStage;

/// Maximum tags kept from feed categories.
const MAX_FEED_TAGS: usize = 8;

impl SourceDefaultsStage {
    fn resolve_category(taxonomy: &Taxonomy, id: &CategoryId) -> Option<CategoryId> {
        taxonomy.category(id.as_str()).map(|c| c.id.clone())
    }
}

impl Stage for SourceDefaultsStage {
    fn name(&self) -> &'static str {
        "source_defaults"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        let defaults = draft.raw.source.defaults.clone();
        let tax = ctx.taxonomy;
        draft.item_type = defaults.item_type;

        let sub = defaults
            .subcategory
            .as_ref()
            .and_then(|s| Self::resolve_category(tax, s));
        let cat = defaults
            .category
            .as_ref()
            .and_then(|c| Self::resolve_category(tax, c));
        // A subcategory implies its top-level category; a non-top-level `category` is treated as
        // a subcategory of its top-level ancestor.
        let (category, subcategory) = match (cat, sub) {
            (_, Some(sub)) => (
                tax.top_level_category(sub.as_str()).map(|c| c.id.clone()),
                Some(sub),
            ),
            (Some(cat), None) => match tax.top_level_category(cat.as_str()) {
                Some(top) if top.id != cat => (Some(top.id.clone()), Some(cat)),
                _ => (Some(cat), None),
            },
            (None, None) => (None, None),
        };
        if category.is_some() {
            draft.classification.record(
                ClassifiedField::Category,
                provenance(ProvenanceSource::SourceDefault, 0.4, None),
            );
        }
        if subcategory.is_some() {
            draft.classification.record(
                ClassifiedField::Subcategory,
                provenance(ProvenanceSource::SourceDefault, 0.4, None),
            );
        }
        draft.category = category;
        draft.subcategory = subcategory;

        let mut region = defaults.region.clone();
        if let Some(country) = region.country.clone() {
            if let Some(filled) = tax.region_for_country(country.as_str()) {
                region.continent = region.continent.or(filled.continent);
                region.subregion = region.subregion.or(filled.subregion);
            } else {
                tracing::warn!(source = %draft.raw.source.reference.id, %country, "source default country not in taxonomy");
                region.country = None;
            }
        }
        if !region.is_empty() {
            draft.classification.record(
                ClassifiedField::Region,
                provenance(ProvenanceSource::SourceDefault, 0.4, None),
            );
        }
        draft.region = region;
        if let Some(scope) = defaults.scope {
            draft.scope = Some(scope);
            draft.classification.record(
                ClassifiedField::Scope,
                provenance(ProvenanceSource::SourceDefault, 0.4, None),
            );
        }

        let mut tags = defaults.tags.clone();
        for raw in draft.raw.categories.iter().take(MAX_FEED_TAGS * 2) {
            if tags.len() >= defaults.tags.len() + MAX_FEED_TAGS {
                break;
            }
            if let Ok(tag) = Tag::parse(&clean_text(raw))
                && !tags.contains(&tag)
            {
                tags.push(tag);
            }
        }
        draft.tags = tags;

        let tier = draft.raw.source.reference.reliability_tier.get();
        draft.importance = Importance::clamped(0.7 - 0.1 * f32::from(tier));
        draft.classification.record(
            ClassifiedField::Importance,
            provenance(
                ProvenanceSource::SourceDefault,
                0.3,
                Some(format!("tier {tier} baseline")),
            ),
        );
        Ok(())
    }
}

/// Largest offset (degrees) applied around a country centroid, so markers of the same country do
/// not stack exactly. Deterministic per item.
const CENTROID_JITTER_DEG: f64 = 0.35;

/// A point near `country`'s centroid, jittered deterministically by `seed` (e.g. the item URL).
pub fn country_point(taxonomy: &Taxonomy, country: &str, seed: &str) -> Option<GeoPoint> {
    let centroid = taxonomy.country(country)?.centroid?;
    let digest = Sha256::digest(seed.as_bytes());
    let unit = |bytes: &[u8]| {
        let mut raw = [0u8; 4];
        raw.copy_from_slice(bytes);
        f64::from(u32::from_le_bytes(raw)) / f64::from(u32::MAX) * 2.0 - 1.0
    };
    let lat = (centroid.lat() + unit(&digest[0..4]) * CENTROID_JITTER_DEG).clamp(-89.9, 89.9);
    let mut lon = centroid.lon() + unit(&digest[4..8]) * CENTROID_JITTER_DEG;
    if lon > 180.0 {
        lon -= 360.0;
    } else if lon < -180.0 {
        lon += 360.0;
    }
    GeoPoint::new(lat, lon).ok()
}

fn centroid_provenance() -> Provenance {
    provenance(
        ProvenanceSource::SourceDefault,
        0.3,
        Some("country centroid".into()),
    )
}

/// Places an already-stored item without coordinates at its country's centroid (backfill).
/// Returns whether the item changed.
pub fn place_item_at_country(item: &mut Item, taxonomy: &Taxonomy) -> bool {
    if item.geo.is_some() {
        return false;
    }
    let Some(country) = item.region.country.as_ref() else {
        return false;
    };
    let seed = item
        .url
        .as_ref()
        .map_or_else(|| item.title.clone(), ToString::to_string);
    let Some(point) = country_point(taxonomy, country.as_str(), &seed) else {
        return false;
    };
    item.geo = Some(point);
    item.geo_precision = Some(GeoPrecision::Country);
    item.classification
        .record(ClassifiedField::Geo, centroid_provenance());
    true
}

/// Gives items that have a country but no coordinates a map position at the country centroid
/// (with jitter, precision `country`). The M4 gazetteer replaces this with city-level placement.
pub struct GeoCentroidStage;

impl Stage for GeoCentroidStage {
    fn name(&self) -> &'static str {
        "geo_centroid"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        if draft.geo.is_some() {
            return Ok(());
        }
        let Some(country) = draft.region.country.as_ref() else {
            return Ok(());
        };
        let seed = draft
            .url
            .as_ref()
            .map_or_else(|| draft.title.clone(), ToString::to_string);
        if let Some(point) = country_point(ctx.taxonomy, country.as_str(), &seed) {
            draft.geo = Some(point);
            draft.geo_precision = Some(GeoPrecision::Country);
            draft
                .classification
                .record(ClassifiedField::Geo, centroid_provenance());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::strip_proper_nouns;

    #[test]
    fn strips_mid_sentence_names_only() {
        assert_eq!(
            strip_proper_nouns("Three people die in fire in Rýmařov. Police said"),
            "Three people die in fire in Police said"
        );
        assert_eq!(
            strip_proper_nouns("政府は予算案を決定"),
            "政府は予算案を決定"
        );
    }
}
