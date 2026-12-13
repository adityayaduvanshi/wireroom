//! Lower-casing that remembers where each folded byte came from, so matches found in the folded
//! text map back to exact byte ranges of the original.

/// Case-folded text (simple lower-casing).
pub fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Folded text plus, for every folded byte, the byte range of the original character.
pub struct Folded {
    text: String,
    origin: Vec<(usize, usize)>,
}

impl Folded {
    /// Folds `original`.
    pub fn new(original: &str) -> Self {
        let mut text = String::with_capacity(original.len());
        let mut origin = Vec::with_capacity(original.len());
        for (start, ch) in original.char_indices() {
            let end = start + ch.len_utf8();
            for lower in ch.to_lowercase() {
                for _ in 0..lower.len_utf8() {
                    origin.push((start, end));
                }
                text.push(lower);
            }
        }
        Self { text, origin }
    }

    /// The folded text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Original byte range for the folded range `start..end` (non-empty).
    pub fn original_range(&self, start: usize, end: usize) -> (usize, usize) {
        let first = self.origin.get(start).map_or(0, |r| r.0);
        let last = end
            .checked_sub(1)
            .and_then(|i| self.origin.get(i))
            .map_or(first, |r| r.1);
        (first, last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_back_across_length_changes() {
        // 'İ' (2 bytes) lowercases to "i̇" (3 bytes).
        let text = "Visit İstanbul now";
        let folded = Folded::new(text);
        let start = folded.text().find("stanbul").unwrap() - "i̇".len();
        let end = start + "i̇stanbul".len();
        let (a, b) = folded.original_range(start, end);
        assert_eq!(&text[a..b], "İstanbul");
    }
}
