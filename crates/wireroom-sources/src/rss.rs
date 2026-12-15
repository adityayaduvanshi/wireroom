//! Generic RSS 0.9x/1.0/2.0, Atom and JSON Feed adapter (`type: rss`).

use async_trait::async_trait;
use feed_rs::model::{Entry, Feed};
use time::OffsetDateTime;
use url::Url;
use wireroom_core::{RawItem, SourceId, SourceSnapshot};

use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::{FetchContext, Fetched};
use crate::source::{Source, SourceKind, SourceState};

/// Entries considered per poll (newest feeds list far fewer; this bounds pathological feeds).
const MAX_ENTRIES: usize = 300;

/// RSS/Atom/JSON Feed source.
pub struct RssSource {
    id: SourceId,
    url: Url,
    snapshot: SourceSnapshot,
}

impl RssSource {
    /// Builds the adapter; the definition must have a `url`.
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let url = def.url.clone().ok_or_else(|| {
            SourceError::new(
                ErrorKind::Definition,
                format!("source {}: `url` is required for type rss", def.id),
            )
        })?;
        Ok(Self {
            id: def.id.clone(),
            url,
            snapshot: def.snapshot(),
        })
    }
}

fn to_time(nanos: Option<i128>) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(nanos?).ok()
}

fn entry_link(entry: &Entry) -> Option<String> {
    entry
        .links
        .iter()
        .find(|l| l.rel.as_deref().is_none_or(|r| r == "alternate"))
        .or_else(|| {
            entry
                .links
                .iter()
                .find(|l| !matches!(l.rel.as_deref(), Some("self" | "enclosure" | "edit")))
        })
        .map(|l| l.href.trim().to_owned())
        .filter(|h| !h.is_empty())
}

fn entry_image(entry: &Entry) -> Option<String> {
    let from_media = entry.media.iter().find_map(|m| {
        m.thumbnails
            .first()
            .map(|t| t.image.uri.clone())
            .or_else(|| {
                m.content
                    .iter()
                    .find(|c| {
                        c.content_type
                            .as_ref()
                            .is_none_or(|t| t.to_string().starts_with("image/"))
                    })
                    .and_then(|c| c.url.as_ref().map(ToString::to_string))
            })
    });
    from_media.or_else(|| {
        entry
            .links
            .iter()
            .find(|l| {
                l.rel.as_deref() == Some("enclosure")
                    && l.media_type
                        .as_deref()
                        .is_some_and(|t| t.starts_with("image/"))
            })
            .map(|l| l.href.clone())
    })
}

fn to_raw(
    feed: &Feed,
    entry: &Entry,
    snapshot: &SourceSnapshot,
    fetched_at: OffsetDateTime,
) -> Option<RawItem> {
    let title = entry
        .title
        .as_ref()
        .map(|t| t.content.trim().to_owned())
        .filter(|t| !t.is_empty());
    let summary = entry
        .summary
        .as_ref()
        .map(|s| s.content.clone())
        .or_else(|| entry.content.as_ref().and_then(|c| c.body.clone()))
        .filter(|s| !s.trim().is_empty());
    let title = title.or_else(|| summary.as_ref().map(|s| s.chars().take(160).collect()))?;
    Some(RawItem {
        source: snapshot.clone(),
        guid: Some(entry.id.clone()).filter(|g| !g.trim().is_empty()),
        url: entry_link(entry),
        title,
        summary,
        image_url: entry_image(entry),
        published_at: to_time(
            entry
                .published
                .as_ref()
                .map(|z| z.timestamp().as_nanosecond()),
        )
        .or_else(|| {
            to_time(
                entry
                    .updated
                    .as_ref()
                    .map(|z| z.timestamp().as_nanosecond()),
            )
        }),
        updated_at: to_time(
            entry
                .updated
                .as_ref()
                .map(|z| z.timestamp().as_nanosecond()),
        ),
        fetched_at,
        language: feed.language.clone(),
        authors: entry
            .authors
            .iter()
            .filter_map(|a| a.name.clone())
            .filter(|n| !n.trim().is_empty())
            .collect(),
        categories: entry
            .categories
            .iter()
            .map(|c| c.label.clone().unwrap_or_else(|| c.term.clone()))
            .filter(|c| !c.trim().is_empty())
            .collect(),
        extra: serde_json::Value::Null,
        location: None,
        event: None,
        quote: None,
    })
}

/// Parses a feed document into raw items (all entries, newest feed order preserved).
pub fn parse_feed(
    body: &[u8],
    snapshot: &SourceSnapshot,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let feed = feed_rs::parser::parse(body)
        .map_err(|e| SourceError::new(ErrorKind::Parse, format!("invalid feed: {e}")))?;
    Ok(feed
        .entries
        .iter()
        .take(MAX_ENTRIES)
        .filter_map(|e| to_raw(&feed, e, snapshot, fetched_at))
        .collect())
}

#[async_trait]
impl Source for RssSource {
    fn id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Poll
    }

    async fn poll(
        &self,
        ctx: &FetchContext,
        state: &mut SourceState,
    ) -> Result<Vec<RawItem>, SourceError> {
        match ctx.get(&self.url, &state.conditional).await? {
            Fetched::NotModified { latency } => {
                state.last_status = Some(304);
                state.last_latency = latency;
                Ok(Vec::new())
            }
            Fetched::Body {
                status,
                body,
                validators,
                latency,
            } => {
                state.last_status = Some(status);
                state.last_latency = latency;
                let items = parse_feed(&body, &self.snapshot, OffsetDateTime::now_utc())
                    .map_err(|e| e.with_status(status))?;
                let identities: Vec<String> = items.iter().map(RawItem::identity).collect();
                let new: Vec<RawItem> = items
                    .into_iter()
                    .filter(|i| !state.seen.contains(&i.identity()))
                    .collect();
                state.seen.update(&identities, state.seen_capacity);
                state.conditional = validators;
                Ok(new)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SeenSet;
    use wireroom_core::{ReliabilityTier, SourceDefaults, SourceRef};

    pub(crate) const RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/">
<channel>
  <title>Example News</title>
  <language>en-gb</language>
  <item>
    <title>Parliament passes &amp;quot;historic&amp;quot; budget</title>
    <link>https://news.example/politics/budget?utm_source=rss&amp;id=7</link>
    <guid isPermaLink="false">story-1</guid>
    <description>&lt;p&gt;Lawmakers approved the budget.&lt;/p&gt;</description>
    <pubDate>Thu, 10 Dec 2026 09:30:00 GMT</pubDate>
    <category>Politics</category>
    <media:thumbnail url="https://img.example/1.jpg"/>
  </item>
  <item>
    <title>Storm hits coast</title>
    <link>https://news.example/weather/storm</link>
    <guid>story-2</guid>
    <pubDate>Thu, 10 Dec 2026 08:00:00 +0100</pubDate>
  </item>
  <item>
    <description>Entry without title uses its summary</description>
    <guid>story-3</guid>
  </item>
</channel>
</rss>"#;

    pub(crate) fn snapshot() -> SourceSnapshot {
        SourceSnapshot {
            reference: SourceRef {
                id: SourceId::parse("example").unwrap(),
                name: "Example".into(),
                domain: Some("news.example".into()),
                country: None,
                reliability_tier: ReliabilityTier::default(),
            },
            defaults: SourceDefaults::default(),
        }
    }

    #[test]
    fn parses_rss_entries() {
        let items = parse_feed(RSS.as_bytes(), &snapshot(), OffsetDateTime::UNIX_EPOCH).unwrap();
        assert_eq!(items.len(), 3);
        let first = &items[0];
        assert_eq!(first.guid.as_deref(), Some("story-1"));
        assert_eq!(
            first.url.as_deref(),
            Some("https://news.example/politics/budget?utm_source=rss&id=7")
        );
        assert_eq!(first.language.as_deref(), Some("en-gb"));
        assert_eq!(
            first.image_url.as_deref(),
            Some("https://img.example/1.jpg")
        );
        assert_eq!(first.categories, vec!["Politics".to_owned()]);
        assert_eq!(first.published_at.unwrap().unix_timestamp(), 1_796_895_000);
        assert_eq!(
            items[1].published_at.unwrap().unix_timestamp(),
            1_796_886_000
        );
        assert_eq!(items[2].title, "Entry without title uses its summary");
    }

    #[test]
    fn parses_atom() {
        let atom = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xml:lang="de">
  <title>Beispiel</title><id>urn:x</id><updated>2026-12-10T10:00:00Z</updated>
  <entry>
    <title>Regierung beschließt Haushalt</title>
    <id>urn:entry:1</id>
    <link rel="alternate" href="https://beispiel.example/a"/>
    <updated>2026-12-10T10:00:00Z</updated>
    <summary>Kurzfassung</summary>
  </entry>
</feed>"#;
        let items = parse_feed(atom.as_bytes(), &snapshot(), OffsetDateTime::UNIX_EPOCH).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_deref(), Some("https://beispiel.example/a"));
        assert_eq!(items[0].summary.as_deref(), Some("Kurzfassung"));
        assert!(items[0].published_at.is_some());
    }

    #[test]
    fn rejects_garbage() {
        let err =
            parse_feed(b"<html>not a feed", &snapshot(), OffsetDateTime::UNIX_EPOCH).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Parse);
    }

    #[test]
    fn seen_filtering_is_by_identity() {
        let items = parse_feed(RSS.as_bytes(), &snapshot(), OffsetDateTime::UNIX_EPOCH).unwrap();
        let mut seen = SeenSet::default();
        seen.update(&[items[0].identity()], 10);
        assert!(seen.contains(&items[0].identity()));
        assert!(!seen.contains(&items[1].identity()));
    }
}
