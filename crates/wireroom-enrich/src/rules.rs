//! Loading of `config/rules/`: category rules, entity dictionaries, sentiment lexicon, stopwords.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use wireroom_core::{CategoryId, Symbol, Taxonomy};

use crate::terms::{MatchOptions, TermError, TermMatcher};

/// A rules file is missing or invalid.
#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    /// Unreadable file.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// Malformed or inconsistent content.
    #[error("{path}: {reason}")]
    Invalid {
        /// File.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
}

fn load_yaml<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, RulesError> {
    let text = fs::read_to_string(path).map_err(|source| RulesError::Io {
        path: path.to_owned(),
        source,
    })?;
    serde_saphyr::from_str(&text).map_err(|e| RulesError::Invalid {
        path: path.to_owned(),
        reason: e.to_string(),
    })
}

fn invalid(path: &Path, reason: impl Into<String>) -> RulesError {
    RulesError::Invalid {
        path: path.to_owned(),
        reason: reason.into(),
    }
}

fn term_err(path: &Path, e: &TermError) -> RulesError {
    invalid(path, e.to_string())
}

// ------------------------------------------------------------------ categories

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CategoriesFile {
    min_score: f32,
    margin: f32,
    confidence: ConfidenceFile,
    rules: Vec<RuleFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfidenceFile {
    base: f32,
    per_point: f32,
    max: f32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    id: String,
    category: String,
    #[serde(default)]
    subcategory: Option<String>,
    #[serde(default = "one")]
    weight: f32,
    terms: Vec<String>,
}

fn one() -> f32 {
    1.0
}

/// One category rule.
#[derive(Debug, Clone)]
pub struct CategoryRule {
    /// Rule id (provenance detail).
    pub id: String,
    /// Top-level category.
    pub category: CategoryId,
    /// Subcategory (child of `category`).
    pub subcategory: Option<CategoryId>,
    /// Score multiplier.
    pub weight: f32,
}

/// Compiled category rules.
#[derive(Debug)]
pub struct CategoryRules {
    /// Term → rule indices.
    pub matcher: TermMatcher<usize>,
    /// Rules.
    pub rules: Vec<CategoryRule>,
    /// Minimum winning score.
    pub min_score: f32,
    /// Minimum lead over the runner-up category.
    pub margin: f32,
    /// Confidence = min(max, base + `per_point` × score).
    pub confidence: (f32, f32, f32),
}

impl CategoryRules {
    fn load(path: &Path, taxonomy: &Taxonomy) -> Result<Self, RulesError> {
        let file: CategoriesFile = load_yaml(path)?;
        let mut rules = Vec::new();
        let mut terms = Vec::new();
        let mut ids = HashSet::new();
        for (idx, r) in file.rules.into_iter().enumerate() {
            if !ids.insert(r.id.clone()) {
                return Err(invalid(path, format!("duplicate rule id `{}`", r.id)));
            }
            let category = taxonomy
                .category(&r.category)
                .filter(|c| c.parent.is_none())
                .ok_or_else(|| {
                    invalid(
                        path,
                        format!(
                            "rule `{}`: `{}` is not a top-level category",
                            r.id, r.category
                        ),
                    )
                })?
                .id
                .clone();
            let subcategory = match &r.subcategory {
                None => None,
                Some(s) => {
                    let sub = taxonomy.category(s).ok_or_else(|| {
                        invalid(path, format!("rule `{}`: unknown subcategory `{s}`", r.id))
                    })?;
                    if taxonomy.top_level_category(sub.id.as_str()).map(|t| &t.id)
                        != Some(&category)
                    {
                        return Err(invalid(
                            path,
                            format!("rule `{}`: `{s}` is not under `{}`", r.id, r.category),
                        ));
                    }
                    Some(sub.id.clone())
                }
            };
            if r.weight.is_nan() || r.weight <= 0.0 {
                return Err(invalid(
                    path,
                    format!("rule `{}`: weight must be positive", r.id),
                ));
            }
            terms.extend(r.terms.into_iter().map(|t| (t, idx)));
            rules.push(CategoryRule {
                id: r.id,
                category,
                subcategory,
                weight: r.weight,
            });
        }
        let matcher =
            TermMatcher::new(terms, MatchOptions::default()).map_err(|e| term_err(path, &e))?;
        let c = file.confidence;
        Ok(Self {
            matcher,
            rules,
            min_score: file.min_score,
            margin: file.margin,
            confidence: (c.base, c.per_point, c.max),
        })
    }
}

// ------------------------------------------------------------------ entities

#[derive(Debug, Deserialize)]
struct CompaniesFile {
    companies: Vec<CompanyFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompanyFile {
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    ticker: Option<String>,
    #[serde(default)]
    #[allow(dead_code)] // used by the markets milestone
    exchange: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PeopleFile {
    people: Vec<NamedFile>,
}

#[derive(Debug, Deserialize)]
struct OrgsFile {
    orgs: Vec<NamedFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedFile {
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    #[allow(dead_code)] // informational
    country: Option<String>,
}

/// What an entity term refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityRef {
    /// A person (canonical name).
    Person(String),
    /// An organisation (canonical name).
    Org(String),
    /// A company (canonical name, ticker).
    Company(String, Option<Symbol>),
}

/// Compiled entity dictionaries.
#[derive(Debug)]
pub struct Entities {
    /// Name / alias → entity.
    pub matcher: TermMatcher<EntityRef>,
}

impl Entities {
    fn load(dir: &Path) -> Result<Self, RulesError> {
        let mut terms: Vec<(String, EntityRef)> = Vec::new();
        let companies_path = dir.join("companies.yaml");
        let companies: CompaniesFile = load_yaml(&companies_path)?;
        for c in companies.companies {
            let ticker = match &c.ticker {
                Some(t) => Some(
                    Symbol::parse(t)
                        .map_err(|e| invalid(&companies_path, format!("{}: {e}", c.name)))?,
                ),
                None => None,
            };
            let entity = EntityRef::Company(c.name.clone(), ticker);
            terms.push((c.name, entity.clone()));
            terms.extend(c.aliases.into_iter().map(|a| (a, entity.clone())));
        }
        let people: PeopleFile = load_yaml(&dir.join("people.yaml"))?;
        for p in people.people {
            let entity = EntityRef::Person(p.name.clone());
            terms.push((p.name, entity.clone()));
            terms.extend(p.aliases.into_iter().map(|a| (a, entity.clone())));
        }
        let orgs: OrgsFile = load_yaml(&dir.join("orgs.yaml"))?;
        for o in orgs.orgs {
            let entity = EntityRef::Org(o.name.clone());
            terms.push((o.name, entity.clone()));
            terms.extend(o.aliases.into_iter().map(|a| (a, entity.clone())));
        }
        let matcher = TermMatcher::new(terms, MatchOptions { proper_nouns: true })
            .map_err(|e| term_err(dir, &e))?;
        Ok(Self { matcher })
    }
}

// ------------------------------------------------------------------ sentiment

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SentimentFile {
    smoothing: f32,
    title_weight: f32,
    positive: Vec<String>,
    negative: Vec<String>,
}

/// Compiled sentiment lexicon (`true` = positive).
#[derive(Debug)]
pub struct Lexicon {
    /// Term → polarity.
    pub matcher: TermMatcher<bool>,
    /// Added to the denominator.
    pub smoothing: f32,
    /// Title hits count this many times.
    pub title_weight: f32,
}

impl Lexicon {
    fn load(path: &Path) -> Result<Self, RulesError> {
        let file: SentimentFile = load_yaml(path)?;
        let terms = file
            .positive
            .into_iter()
            .map(|t| (t, true))
            .chain(file.negative.into_iter().map(|t| (t, false)));
        let matcher =
            TermMatcher::new(terms, MatchOptions::default()).map_err(|e| term_err(path, &e))?;
        Ok(Self {
            matcher,
            smoothing: file.smoothing,
            title_weight: file.title_weight,
        })
    }
}

/// Function words per language, merged.
pub(crate) fn load_stopwords(path: &Path) -> Result<HashSet<String>, RulesError> {
    let by_lang: BTreeMap<String, Vec<String>> = load_yaml(path)?;
    Ok(by_lang
        .into_values()
        .flatten()
        .map(|w| w.to_lowercase())
        .collect())
}

/// All rule data.
#[derive(Debug)]
pub struct Rules {
    /// Category rules.
    pub categories: CategoryRules,
    /// Entity dictionaries.
    pub entities: Entities,
    /// Sentiment lexicon.
    pub lexicon: Lexicon,
    /// Stopwords for key-term extraction.
    pub stopwords: HashSet<String>,
}

impl Rules {
    /// Loads `dir` (normally `config/rules`) and validates it against the taxonomy.
    pub fn load(dir: &Path, taxonomy: &Taxonomy) -> Result<Self, RulesError> {
        Ok(Self {
            categories: CategoryRules::load(&dir.join("categories.yaml"), taxonomy)?,
            entities: Entities::load(&dir.join("entities"))?,
            lexicon: Lexicon::load(&dir.join("sentiment.yaml"))?,
            stopwords: load_stopwords(&dir.join("stopwords.yaml"))?,
        })
    }
}
