//! Text and URL normalization helpers.

use url::Url;

/// Query parameters that only track campaigns/clicks and never change the resource.
const TRACKING_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "yclid",
    "twclid",
    "igshid",
    "mc_cid",
    "mc_eid",
    "_ga",
    "_gl",
    "_hsenc",
    "_hsmi",
    "ocid",
    "cmpid",
    "cmp",
    "icid",
    "xtor",
    "s_cid",
    "smid",
    "smtyp",
    "ref_src",
    "ref_url",
    "at_medium",
    "at_campaign",
    "at_custom1",
    "at_custom2",
    "at_custom3",
    "at_custom4",
    "ns_mchannel",
    "ns_source",
    "ns_campaign",
    "ns_linkname",
    "ns_fee",
    "spm",
    "share",
    "fromrss",
    "rss_source",
];

/// Removes HTML tags (dropping `<script>`/`<style>` contents), decodes entities, removes control
/// characters and collapses whitespace.
pub fn clean_text(input: &str) -> String {
    let stripped = strip_tags(input);
    let decoded = html_escape::decode_html_entities(&stripped);
    // Entity-encoded markup (e.g. "&lt;p&gt;") decodes into tags; strip once more.
    let decoded = if decoded.contains('<') && decoded.contains('>') {
        strip_tags(&decoded)
    } else {
        decoded.into_owned()
    };
    decoded
        .chars()
        .map(|c| {
            if c.is_control() || c == '\u{a0}' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Byte offset of the next `<` that starts a tag (`<a`, `</a`, `<!--`, `<?`), if any.
fn next_tag(s: &str) -> Option<usize> {
    s.match_indices('<').map(|(i, _)| i).find(|&i| {
        s[i + 1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
    })
}

fn strip_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = next_tag(rest) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let inner = &after[1..end];
        let closing = inner.starts_with('/');
        let name: String = inner
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        rest = &after[end + 1..];
        if !closing && matches!(name.as_str(), "script" | "style") {
            let close = format!("</{name}");
            rest = rest
                .to_ascii_lowercase()
                .find(&close)
                .map_or("", |i| &rest[i..]);
            continue;
        }
        out.push(' ');
    }
    out.push_str(rest);
    out
}

/// Truncates to at most `max` characters at a word boundary, adding `…` when cut.
pub fn clamp_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    let next_is_break = text
        .chars()
        .nth(max.saturating_sub(1))
        .is_some_and(char::is_whitespace);
    let trimmed = if next_is_break {
        cut.as_str()
    } else {
        cut.rfind(char::is_whitespace)
            .filter(|&i| i > cut.len() / 2)
            .map_or(cut.as_str(), |i| &cut[..i])
    };
    format!(
        "{}…",
        trimmed.trim_end_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
    )
}

/// Parses and canonicalizes an article URL: http(s) only, no fragment, no tracking parameters.
pub fn canonical_url(input: &str) -> Option<Url> {
    let mut url = Url::parse(input.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    url.set_fragment(None);
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !k.starts_with("utm_") && !TRACKING_PARAMS.contains(&k.as_str())
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_html_and_entities() {
        assert_eq!(
            clean_text("<p>Hello&nbsp;<b>world</b></p>\n\n"),
            "Hello world"
        );
        assert_eq!(
            clean_text("Tom &amp; Jerry &quot;live&quot;"),
            "Tom & Jerry \"live\""
        );
        assert_eq!(
            clean_text("&lt;p&gt;Escaped markup&lt;/p&gt;"),
            "Escaped markup"
        );
        assert_eq!(
            clean_text("a <script>alert(1)</script> b<style>x{}</style>c"),
            "a b c"
        );
        assert_eq!(clean_text("5 < 6 and 7 > 3"), "5 < 6 and 7 > 3");
        assert_eq!(clean_text("Line<br/>break"), "Line break");
    }

    #[test]
    fn clamps_at_word_boundary() {
        assert_eq!(clamp_chars("short", 10), "short");
        assert_eq!(
            clamp_chars("The quick brown fox jumps over", 16),
            "The quick brown…"
        );
        assert!(clamp_chars(&"é".repeat(50), 10).chars().count() <= 10);
    }

    #[test]
    fn canonicalizes_urls() {
        let u =
            canonical_url("https://News.Example.com/a/b?utm_source=rss&id=7&fbclid=x#top").unwrap();
        assert_eq!(u.as_str(), "https://news.example.com/a/b?id=7");
        assert_eq!(
            canonical_url("https://x.example/?utm_medium=a")
                .unwrap()
                .as_str(),
            "https://x.example/"
        );
        assert!(canonical_url("javascript:alert(1)").is_none());
        assert!(canonical_url("not a url").is_none());
        assert_eq!(
            canonical_url("http://x.example:80/p").unwrap().as_str(),
            "http://x.example/p"
        );
    }
}
