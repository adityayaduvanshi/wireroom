//! Rule-based classification stages: categories, entities, sentiment, importance, key terms.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use wireroom_config::ImportanceConfig;
use wireroom_core::{
    CategoryId, ClassifiedField, Importance, ItemType, ProvenanceSource, Sentiment, Taxonomy,
};
use wireroom_geo::fold::fold;

use crate::draft::Draft;
use crate::knowledge::Knowledge;
use crate::pipeline::{Stage, StageContext, StageError};
use crate::rules::EntityRef;
use crate::stages::provenance;

fn texts(draft: &Draft) -> [(&str, bool); 2] {
    [
        (draft.title.as_str(), true),
        (draft.summary.as_deref().unwrap_or(""), false),
    ]
}

/// Category and subcategory from `config/rules/categories.yaml` (see that file for the scoring).
/// The source's default category gets a one-point prior, so rules override it only clearly.
pub struct CategoryRulesStage {
    knowledge: Arc<Knowledge>,
}

impl CategoryRulesStage {
    /// Creates the stage.
    pub fn new(knowledge: Arc<Knowledge>) -> Self {
        Self { knowledge }
    }
}

impl Stage for CategoryRulesStage {
    fn name(&self) -> &'static str {
        "categories"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        let rules = &self.knowledge.rules.categories;
        let mut rule_scores: BTreeMap<usize, (f32, Vec<String>)> = BTreeMap::new();
        let mut seen: HashSet<(usize, String)> = HashSet::new();
        for (text, in_title) in texts(draft) {
            for m in rules.matcher.find(text) {
                let term = fold(&text[m.range.clone()]);
                for &rule in m.values {
                    if !seen.insert((rule, term.clone())) {
                        continue;
                    }
                    let weight = rules.rules.get(rule).map_or(1.0, |r| r.weight);
                    let entry = rule_scores.entry(rule).or_default();
                    entry.0 += weight * if in_title { 2.0 } else { 1.0 };
                    entry.1.push(term.clone());
                }
            }
        }
        let mut category_scores: HashMap<&CategoryId, f32> = HashMap::new();
        for (&rule, (score, _)) in &rule_scores {
            if let Some(r) = rules.rules.get(rule) {
                *category_scores.entry(&r.category).or_default() += score;
            }
        }
        if category_scores.is_empty() {
            return Ok(());
        }
        let prior = draft.category.clone();
        if let Some(prior) = &prior
            && let Some(score) = category_scores.get_mut(prior)
        {
            *score += 1.0;
        }
        let mut ranked: Vec<(&CategoryId, f32)> = category_scores.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| a.0.as_str().cmp(b.0.as_str()))
        });
        let (best, best_score) = (ranked[0].0.clone(), ranked[0].1);
        let runner_up = ranked.get(1).map_or(0.0, |r| r.1);
        if best_score < rules.min_score || best_score - runner_up < rules.margin {
            return Ok(());
        }
        let (base, per_point, max) = rules.confidence;
        let confidence = f64::from((base + per_point * best_score).min(max));
        let detail = rule_scores
            .iter()
            .filter(|(r, _)| rules.rules.get(**r).is_some_and(|r| r.category == best))
            .map(|(r, (_, terms))| format!("{}: {}", rules.rules[*r].id, terms.join(", ")))
            .collect::<Vec<_>>()
            .join("; ");
        let category_won = draft.classification.record(
            ClassifiedField::Category,
            provenance(ProvenanceSource::Rule, confidence, Some(detail.clone())),
        );
        if !category_won {
            return Ok(());
        }
        draft.category = Some(best.clone());
        // Best subcategory rule within the winning category.
        let sub = rule_scores
            .iter()
            .filter_map(|(r, (score, _))| rules.rules.get(*r).map(|rule| (rule, *score)))
            .filter(|(rule, _)| rule.category == best && rule.subcategory.is_some())
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .and_then(|(rule, _)| rule.subcategory.clone());
        match sub {
            Some(sub) => {
                draft.classification.record(
                    ClassifiedField::Subcategory,
                    provenance(ProvenanceSource::Rule, confidence, Some(detail)),
                );
                draft.subcategory = Some(sub);
            }
            None => {
                // Drop a source-default subcategory that belongs to another category.
                if let Some(old) = &draft.subcategory
                    && ctx.taxonomy.top_level_category(old.as_str()).map(|c| &c.id) != Some(&best)
                {
                    draft.subcategory = None;
                }
            }
        }
        Ok(())
    }
}

/// People, organisations and companies (with tickers) from the entity dictionaries.
pub struct EntityStage {
    knowledge: Arc<Knowledge>,
}

impl EntityStage {
    /// Creates the stage.
    pub fn new(knowledge: Arc<Knowledge>) -> Self {
        Self { knowledge }
    }
}

impl Stage for EntityStage {
    fn name(&self) -> &'static str {
        "entities"
    }

    fn apply(&self, draft: &mut Draft, _ctx: &StageContext<'_>) -> Result<(), StageError> {
        let matcher = &self.knowledge.rules.entities.matcher;
        let mut found: Vec<EntityRef> = Vec::new();
        for (text, _) in texts(draft) {
            for m in matcher.find(text) {
                for e in m.values {
                    if !found.contains(e) {
                        found.push(e.clone());
                    }
                }
            }
        }
        if found.is_empty() {
            return Ok(());
        }
        let entities = &mut draft.entities;
        for e in found {
            match e {
                EntityRef::Person(name) => push_unique(&mut entities.people, name),
                EntityRef::Org(name) => push_unique(&mut entities.orgs, name),
                EntityRef::Company(name, ticker) => {
                    push_unique(&mut entities.orgs, name);
                    if let Some(t) = ticker
                        && !entities.tickers.contains(&t)
                    {
                        entities.tickers.push(t);
                    }
                }
            }
        }
        draft.classification.record(
            ClassifiedField::Entities,
            provenance(
                ProvenanceSource::Dictionary,
                0.7,
                Some("entity dictionaries".into()),
            ),
        );
        Ok(())
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// Coarse news tone from the sentiment lexicon (distinct terms; title hits weigh more).
pub struct SentimentStage {
    knowledge: Arc<Knowledge>,
}

impl SentimentStage {
    /// Creates the stage.
    pub fn new(knowledge: Arc<Knowledge>) -> Self {
        Self { knowledge }
    }
}

impl Stage for SentimentStage {
    fn name(&self) -> &'static str {
        "sentiment"
    }

    fn apply(&self, draft: &mut Draft, _ctx: &StageContext<'_>) -> Result<(), StageError> {
        if draft.item_type != ItemType::News && draft.item_type != ItemType::Social {
            // Sentiment of generated event / market titles would only measure the template.
            return Ok(());
        }
        let lexicon = &self.knowledge.rules.lexicon;
        let (mut positive, mut negative) = (0.0_f32, 0.0_f32);
        let mut seen = HashSet::new();
        for (text, in_title) in texts(draft) {
            for m in lexicon.matcher.find(text) {
                if !seen.insert(fold(&text[m.range.clone()])) {
                    continue;
                }
                let weight = if in_title { lexicon.title_weight } else { 1.0 };
                for &polarity in m.values {
                    if polarity {
                        positive += weight;
                    } else {
                        negative += weight;
                    }
                }
            }
        }
        if positive + negative <= 0.0 {
            return Ok(());
        }
        let score = (positive - negative) / (positive + negative + lexicon.smoothing);
        draft.sentiment = Some(Sentiment::clamped(score));
        draft.classification.record(
            ClassifiedField::Sentiment,
            provenance(
                ProvenanceSource::Dictionary,
                0.4,
                Some(format!("+{positive} / -{negative}")),
            ),
        );
        Ok(())
    }
}

/// Importance = Σ weight × factor (tier, category, entities, named place); see
/// [`ImportanceConfig`]. Multi-source coverage is added later, when the story is clustered.
pub struct ImportanceStage {
    config: ImportanceConfig,
}

impl ImportanceStage {
    /// Creates the stage.
    pub fn new(config: ImportanceConfig) -> Self {
        Self { config }
    }

    /// The score for a draft.
    pub fn score(&self, draft: &Draft, taxonomy: &Taxonomy) -> f32 {
        let c = &self.config;
        let tier = usize::from(draft.raw.source.reference.reliability_tier.get()).saturating_sub(1);
        let tier_factor = c.tiers.get(tier).or(c.tiers.last()).copied().unwrap_or(0.5);
        let category_factor = draft
            .category
            .as_ref()
            .and_then(|cat| taxonomy.top_level_category(cat.as_str()))
            .and_then(|top| c.categories.get(top.id.as_str()).copied())
            .unwrap_or(c.default_category);
        let entities = &draft.entities;
        #[allow(clippy::cast_precision_loss)] // tiny counts
        let entity_factor = ((entities.people.len() + entities.orgs.len()).min(3) as f32) / 3.0;
        let place_factor = match draft.classification.get(ClassifiedField::Region) {
            Some(p) if p.source == ProvenanceSource::Gazetteer => {
                if p.detail.as_deref().is_some_and(|d| d.ends_with("(title)")) {
                    1.0
                } else {
                    0.6
                }
            }
            _ => 0.0,
        };
        (c.tier_weight * tier_factor
            + c.category_weight * category_factor
            + c.entity_weight * entity_factor
            + c.place_weight * place_factor)
            .clamp(0.0, 1.0)
    }
}

impl Stage for ImportanceStage {
    fn name(&self) -> &'static str {
        "importance"
    }

    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError> {
        let (score, detail) = match &draft.event {
            // Events rank by how severe they are; the source tier only nudges.
            Some(event) => {
                let tier = self.score(draft, ctx.taxonomy);
                (
                    0.85 * f32::from(event.severity) + 0.15 * tier,
                    "event severity",
                )
            }
            None => (self.score(draft, ctx.taxonomy), "formula"),
        };
        if draft.classification.record(
            ClassifiedField::Importance,
            provenance(ProvenanceSource::Rule, 0.6, Some(detail.into())),
        ) {
            draft.importance = Importance::clamped(score);
        }
        Ok(())
    }
}

/// Key terms of a story (for near-duplicate clustering across outlets): content words of the
/// title (double weight) and summary, plus known entities and the named place.
pub struct KeyTermsStage {
    knowledge: Arc<Knowledge>,
    max_terms: usize,
}

impl KeyTermsStage {
    /// Creates the stage.
    pub fn new(knowledge: Arc<Knowledge>, max_terms: usize) -> Self {
        Self {
            knowledge,
            max_terms,
        }
    }
}

/// Summary-only key terms kept per item.
const MAX_SUMMARY_TERMS: usize = 4;

/// Light, language-agnostic suffix stripping for Latin-script words (plurals, -ing, -ed).
fn stem(word: &str) -> String {
    let n = word.chars().count();
    if !word.chars().all(|c| c.is_ascii_alphabetic()) || n <= 4 {
        return word.to_owned();
    }
    for (suffix, replacement) in [("ies", "y"), ("ing", ""), ("ed", ""), ("es", ""), ("s", "")] {
        if let Some(stripped) = word.strip_suffix(suffix)
            && stripped.len() >= 4
            && !word.ends_with("ss")
        {
            return format!("{stripped}{replacement}");
        }
    }
    word.to_owned()
}

fn is_cjk(c: char) -> bool {
    let cp = u32::from(c);
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3040..=0x30FF).contains(&cp)
        || (0xAC00..=0xD7AF).contains(&cp)
}

/// Content tokens of `text`: lower-cased words without stopwords; CJK runs become bigrams.
pub(crate) fn tokens(text: &str, stopwords: &HashSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        if word.chars().any(is_cjk) {
            let chars: Vec<char> = word.chars().collect();
            out.extend(chars.windows(2).map(|w| w.iter().collect::<String>()));
            continue;
        }
        let lower = word.to_lowercase();
        if lower.chars().count() < 3
            || lower.chars().all(char::is_numeric)
            || stopwords.contains(&lower)
        {
            continue;
        }
        out.push(stem(&lower));
    }
    out
}

impl Stage for KeyTermsStage {
    fn name(&self) -> &'static str {
        "key_terms"
    }

    fn apply(&self, draft: &mut Draft, _ctx: &StageContext<'_>) -> Result<(), StageError> {
        if draft.item_type != ItemType::News {
            // Story clustering groups news coverage; events and quotes have their own identity.
            return Ok(());
        }
        let stopwords = &self.knowledge.rules.stopwords;
        let mut scores: Vec<(String, f32, usize)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut add = |term: String, weight: f32| {
            let order = index.len();
            let i = *index.entry(term.clone()).or_insert_with(|| {
                scores.push((term, 0.0, order));
                scores.len() - 1
            });
            scores[i].1 += weight;
        };
        // The title carries the story; summaries add little and are often boilerplate shared by
        // every item of a feed, so only a few of their terms are kept.
        let title_tokens = tokens(&draft.title, stopwords);
        let title_terms: HashSet<String> = title_tokens.iter().cloned().collect();
        for t in title_tokens {
            add(t, 2.0);
        }
        let mut summary_terms = 0;
        for t in tokens(draft.summary.as_deref().unwrap_or(""), stopwords) {
            if title_terms.contains(&t) {
                add(t, 1.0);
            } else if summary_terms < MAX_SUMMARY_TERMS {
                summary_terms += 1;
                add(t, 0.5);
            }
        }
        let e = &draft.entities;
        for name in e.people.iter().chain(&e.orgs).chain(&e.places) {
            add(format!("@{}", fold(name)), 3.0);
        }
        if let Some(city) = &draft.region.city {
            add(format!("@{}", fold(city)), 2.0);
        }
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.2.cmp(&b.2)));
        draft.terms = scores
            .into_iter()
            .take(self.max_terms)
            .map(|(t, _, _)| t)
            .collect();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_and_tokens() {
        assert_eq!(stem("elections"), "election");
        assert_eq!(stem("averting"), "avert");
        assert_eq!(stem("signs"), "sign");
        assert_eq!(stem("bill"), "bill", "short words stay");
        assert_eq!(stem("countries"), "country");
        let stop: HashSet<String> = ["the", "to"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(
            tokens("Trump signs bill to avert the shutdown", &stop),
            vec!["trump", "sign", "bill", "avert", "shutdown"]
        );
        assert_eq!(tokens("中国足球", &stop), vec!["中国", "国足", "足球"]);
    }
}
