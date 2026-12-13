//! The [`Stage`] trait and the [`Pipeline`] that runs stages in order.

use std::sync::Arc;
use std::time::Instant;

use time::OffsetDateTime;
use wireroom_config::EnricherConfig;
use wireroom_core::{Item, RawItem, Taxonomy};

use crate::classify::{
    CategoryRulesStage, EntityStage, ImportanceStage, KeyTermsStage, SentimentStage,
};
use crate::draft::Draft;
use crate::geo::GeoStage;
use crate::knowledge::Knowledge;
use crate::stages::{DedupeKeysStage, LanguageStage, NormalizeStage, SourceDefaultsStage};

/// Context shared by all stages for one item.
pub struct StageContext<'a> {
    /// Loaded taxonomy.
    pub taxonomy: &'a Taxonomy,
    /// Processing time.
    pub now: OffsetDateTime,
}

/// A stage failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum StageError {
    /// The item is unusable (permanent; it goes to the dead-letter stream).
    #[error("rejected: {0}")]
    Rejected(String),
    /// The stage could not do its job; non-critical stages leave their fields empty.
    #[error("failed: {0}")]
    Failed(String),
}

/// One enrichment step. Stages are synchronous, side-effect free, and individually testable.
pub trait Stage: Send + Sync {
    /// Stable name (metric label).
    fn name(&self) -> &'static str;

    /// Whether a failure rejects the item (otherwise the pipeline continues).
    fn critical(&self) -> bool {
        false
    }

    /// Mutates the draft.
    fn apply(&self, draft: &mut Draft, ctx: &StageContext<'_>) -> Result<(), StageError>;
}

/// Pipeline output.
#[derive(Debug, Clone)]
pub struct Enriched {
    /// The validated item.
    pub item: Item,
    /// Dedupe keys for storage.
    pub keys: Vec<String>,
    /// Key terms for near-duplicate clustering.
    pub terms: Vec<String>,
}

/// Processing failed permanently.
#[derive(Debug, Clone, thiserror::Error)]
#[error("stage `{stage}`: {error}")]
pub struct PipelineError {
    /// Failing stage (or `build` for final validation).
    pub stage: &'static str,
    /// Cause.
    pub error: String,
}

/// An ordered list of stages.
pub struct Pipeline {
    stages: Vec<Box<dyn Stage>>,
    taxonomy: Arc<Taxonomy>,
}

impl Pipeline {
    /// Creates a pipeline from explicit stages.
    pub fn new(stages: Vec<Box<dyn Stage>>, taxonomy: Arc<Taxonomy>) -> Self {
        Self { stages, taxonomy }
    }

    /// The standard pipeline: normalize → dedupe keys → language → source defaults → geo →
    /// categories → entities → sentiment → importance → key terms.
    pub fn standard(
        taxonomy: Arc<Taxonomy>,
        config: &EnricherConfig,
        knowledge: Arc<Knowledge>,
    ) -> Self {
        Self::new(
            vec![
                Box::new(NormalizeStage {
                    summary_max_chars: config.summary_max_chars,
                }),
                Box::new(DedupeKeysStage),
                Box::new(LanguageStage::new(
                    config.language.min_confidence,
                    config.language.expected_language_weight,
                )),
                Box::new(SourceDefaultsStage),
                Box::new(GeoStage::new(Arc::clone(&knowledge))),
                Box::new(CategoryRulesStage::new(Arc::clone(&knowledge))),
                Box::new(EntityStage::new(Arc::clone(&knowledge))),
                Box::new(SentimentStage::new(Arc::clone(&knowledge))),
                Box::new(ImportanceStage::new(config.importance.clone())),
                Box::new(KeyTermsStage::new(knowledge, config.clustering.max_terms)),
            ],
            taxonomy,
        )
    }

    /// Stage names in order.
    pub fn stage_names(&self) -> Vec<&'static str> {
        self.stages.iter().map(|s| s.name()).collect()
    }

    /// Runs every stage. Non-critical failures are logged and counted; critical failures and an
    /// invalid final item return an error.
    pub fn run(&self, raw: RawItem, now: OffsetDateTime) -> Result<Enriched, PipelineError> {
        let ctx = StageContext {
            taxonomy: &self.taxonomy,
            now,
        };
        let source = raw.source.reference.id.to_string();
        let mut draft = Draft::new(raw);
        for stage in &self.stages {
            let started = Instant::now();
            let result = stage.apply(&mut draft, &ctx);
            metrics::histogram!("wireroom_enrich_stage_seconds", "stage" => stage.name())
                .record(started.elapsed().as_secs_f64());
            if let Err(error) = result {
                metrics::counter!("wireroom_enrich_stage_errors_total", "stage" => stage.name())
                    .increment(1);
                if stage.critical() || matches!(error, StageError::Rejected(_)) {
                    return Err(PipelineError {
                        stage: stage.name(),
                        error: error.to_string(),
                    });
                }
                tracing::warn!(stage = stage.name(), %source, %error, "non-critical stage failed");
            }
        }
        let keys = draft.keys.clone();
        let terms = draft.terms.clone();
        let item = draft.into_item(now).map_err(|e| PipelineError {
            stage: "build",
            error: e.to_string(),
        })?;
        Ok(Enriched { item, keys, terms })
    }
}
