//! Multilingual term matching shared by category rules, entity dictionaries and the sentiment
//! lexicon.
//!
//! Term syntax: a word or phrase matched case-insensitively as whole words; a trailing `*` matches
//! any word starting with the term (`elect*`); terms in upper case with at most five letters
//! (`AI`, `WHO`, `COP*`) match case-sensitively. Han and Kana terms match anywhere (no spaces).

use std::collections::HashMap;
use std::ops::Range;

use aho_corasick::{AhoCorasick, MatchKind};
use wireroom_geo::fold::{Folded, fold};

/// A term list could not be compiled.
#[derive(Debug, Clone, thiserror::Error)]
#[error("term `{term}`: {reason}")]
pub struct TermError {
    /// The term.
    pub term: String,
    /// What is wrong.
    pub reason: String,
}

#[derive(Debug)]
struct Entry<T> {
    values: Vec<T>,
    prefix: bool,
    bounded: bool,
    /// Exact spelling required (case-sensitive acronyms).
    exact: Option<String>,
}

/// Options for a matcher.
#[derive(Debug, Clone, Copy, Default)]
pub struct MatchOptions {
    /// Require an upper-case first letter in cased scripts (proper nouns: names, companies).
    pub proper_nouns: bool,
}

/// Compiled terms, each tagged with one or more values of type `T`.
#[derive(Debug)]
pub struct TermMatcher<T> {
    automaton: AhoCorasick,
    entries: Vec<Entry<T>>,
    options: MatchOptions,
}

/// One match.
#[derive(Debug, Clone)]
pub struct TermMatch<'a, T> {
    /// Values of the matched term.
    pub values: &'a [T],
    /// Byte range in the text.
    pub range: Range<usize>,
}

fn unbounded_script(term: &str) -> bool {
    term.chars().any(|c| {
        let cp = u32::from(c);
        (0x4E00..=0x9FFF).contains(&cp)
            || (0x3040..=0x30FF).contains(&cp)
            || (0x3400..=0x4DBF).contains(&cp)
    })
}

fn is_acronym(term: &str) -> bool {
    let letters: Vec<char> = term.chars().filter(|c| c.is_alphabetic()).collect();
    !letters.is_empty() && letters.len() <= 5 && letters.iter().all(|c| c.is_uppercase())
}

impl<T: Clone + PartialEq> TermMatcher<T> {
    /// Compiles `(term, value)` pairs. Duplicate terms collect all their values.
    pub fn new(
        terms: impl IntoIterator<Item = (String, T)>,
        options: MatchOptions,
    ) -> Result<Self, TermError> {
        let mut keys: HashMap<String, usize> = HashMap::new();
        let mut patterns: Vec<String> = Vec::new();
        let mut entries: Vec<Entry<T>> = Vec::new();
        for (raw, value) in terms {
            let term = raw.trim();
            let (body, prefix) = term
                .strip_suffix('*')
                .map_or((term, false), |b| (b.trim_end(), true));
            if body.is_empty() {
                return Err(TermError {
                    term: raw.clone(),
                    reason: "empty".into(),
                });
            }
            if body.contains('*') {
                return Err(TermError {
                    term: raw.clone(),
                    reason: "`*` is only allowed at the end".into(),
                });
            }
            let exact = is_acronym(body).then(|| body.to_owned());
            let key = format!(
                "{}{}{}",
                u8::from(prefix),
                if exact.is_some() { "=" } else { "~" },
                fold(body)
            );
            let idx = *keys.entry(key).or_insert_with(|| {
                patterns.push(fold(body));
                entries.push(Entry {
                    values: Vec::new(),
                    prefix,
                    bounded: !unbounded_script(body),
                    exact: exact.clone(),
                });
                entries.len() - 1
            });
            if let Some(entry) = entries.get_mut(idx)
                && !entry.values.contains(&value)
            {
                entry.values.push(value);
            }
        }
        let automaton = AhoCorasick::builder()
            .match_kind(MatchKind::Standard)
            .build(&patterns)
            .map_err(|e| TermError {
                term: String::new(),
                reason: e.to_string(),
            })?;
        Ok(Self {
            automaton,
            entries,
            options,
        })
    }

    /// Number of distinct terms.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are no terms.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All matches in `text` (overlapping terms are all reported; a term matching inside a longer
    /// word is not).
    pub fn find<'a>(&'a self, text: &str) -> Vec<TermMatch<'a, T>> {
        let folded = Folded::new(text);
        let mut out = Vec::new();
        for m in self.automaton.find_overlapping_iter(folded.text()) {
            let Some(entry) = self.entries.get(m.pattern().as_usize()) else {
                continue;
            };
            let (start, mut end) = folded.original_range(m.start(), m.end());
            if entry.bounded {
                let before = text[..start].chars().next_back();
                if before.is_some_and(char::is_alphanumeric) {
                    continue;
                }
                let after = text[end..].chars().next();
                if entry.prefix {
                    // Extend to the end of the word.
                    end += text[end..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric())
                        .map(char::len_utf8)
                        .sum::<usize>();
                } else if after.is_some_and(char::is_alphanumeric) {
                    continue;
                }
            }
            let original = &text[start..end];
            if let Some(exact) = &entry.exact
                && !original.starts_with(exact.as_str())
            {
                continue;
            }
            if self.options.proper_nouns
                && entry.bounded
                && original.chars().next().is_some_and(char::is_lowercase)
            {
                continue;
            }
            out.push(TermMatch {
                values: &entry.values,
                range: start..end,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher(terms: &[&str], proper: bool) -> TermMatcher<usize> {
        TermMatcher::new(
            terms.iter().enumerate().map(|(i, t)| ((*t).to_owned(), i)),
            MatchOptions {
                proper_nouns: proper,
            },
        )
        .unwrap()
    }

    fn hits(m: &TermMatcher<usize>, text: &str) -> Vec<usize> {
        let mut v: Vec<usize> = m
            .find(text)
            .iter()
            .flat_map(|h| h.values.iter().copied())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    #[test]
    fn whole_words_prefixes_and_phrases() {
        let m = matcher(
            &["war", "elect*", "Premier League", "premier", "足球"],
            false,
        );
        assert_eq!(hits(&m, "The war ends"), vec![0]);
        assert_eq!(
            hits(&m, "A software bug"),
            Vec::<usize>::new(),
            "inside a word"
        );
        assert_eq!(hits(&m, "Elections, elected, electoral"), vec![1]);
        assert_eq!(hits(&m, "Premier League title race"), vec![2, 3]);
        assert_eq!(hits(&m, "中国足球队"), vec![4]);
    }

    #[test]
    fn acronyms_are_case_sensitive() {
        let m = matcher(&["WHO", "AI", "IA"], false);
        assert_eq!(hits(&m, "WHO warns of outbreak"), vec![0]);
        assert_eq!(hits(&m, "who knew"), Vec::<usize>::new());
        assert_eq!(
            hits(&m, "Ia mengatakan bahwa"),
            Vec::<usize>::new(),
            "Indonesian pronoun"
        );
        assert_eq!(hits(&m, "La IA generativa"), vec![2]);
    }

    #[test]
    fn proper_nouns() {
        let m = matcher(&["Apple", "Musk"], true);
        assert_eq!(hits(&m, "Apple shares rise"), vec![0]);
        assert_eq!(hits(&m, "an apple a day"), Vec::<usize>::new());
    }

    #[test]
    fn rejects_inner_wildcards() {
        assert!(TermMatcher::new([("a* b".to_owned(), 0)], MatchOptions::default()).is_err());
    }
}
