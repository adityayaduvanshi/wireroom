//! Wireroom enrichment: turns a [`wireroom_core::RawItem`] into a validated [`wireroom_core::Item`].
//!
//! A [`Pipeline`] runs [`Stage`]s in order on a mutable [`Draft`]. Each stage is synchronous,
//! measured (`wireroom_enrich_stage_seconds`) and either critical (failure rejects the item) or
//! best-effort (failure leaves its fields empty). Every enriched field records its provenance
//! in `Item::classification`.
//!
//! Milestone M1 stages: [`stages::NormalizeStage`], [`stages::DedupeKeysStage`],
//! [`stages::LanguageStage`], [`stages::SourceDefaultsStage`].

pub mod draft;
pub mod pipeline;
pub mod stages;
pub mod text;

pub use draft::Draft;
pub use pipeline::{Enriched, Pipeline, PipelineError, Stage, StageContext, StageError};

#[cfg(test)]
mod tests;
