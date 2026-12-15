//! GDELT 2.0 Global Knowledge Graph adapter (`type: gdelt`).
//!
//! Every 15 minutes GDELT publishes a GKG file listing the news articles it saw worldwide, with
//! page title, URL, publisher domain and date. The adapter polls the index (`lastupdate.txt`, or
//! `lastupdate-translation.txt` for the machine-translated feed covering 65 languages), downloads
//! each new GKG file once, and emits one raw item per article. Titles and links only; articles
//! stay on the publishers' sites.
//!
//! Options (`options:` in the source definition):
//! * `feed`: `english` (default) or `translation`;
//! * `max_items`: articles per file (default 300);
//! * `per_domain`: articles per publisher per file (default 5), so one site cannot dominate.

use std::collections::HashMap;
use std::io::Read;

use async_trait::async_trait;
use serde::Deserialize;
use time::OffsetDateTime;
use time::macros::format_description;
use url::Url;
use wireroom_core::{RawItem, SourceId, SourceSnapshot};

use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::{Conditional, FetchContext, Fetched};
use crate::source::{Source, SourceKind, SourceState};

const ENGLISH_INDEX: &str = "https://data.gdeltproject.org/gdeltv2/lastupdate.txt";
const TRANSLATION_INDEX: &str = "https://data.gdeltproject.org/gdeltv2/lastupdate-translation.txt";

/// GKG 2.1 column indexes.
const COL_RECORD: usize = 0;
const COL_DATE: usize = 1;
const COL_COLLECTION: usize = 2;
const COL_DOMAIN: usize = 3;
const COL_URL: usize = 4;
const COL_TONE: usize = 15;
const COL_TRANSLATION: usize = 25;
const COL_EXTRAS: usize = 26;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Feed {
    #[default]
    English,
    Translation,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    feed: Feed,
    #[serde(default = "default_max_items")]
    max_items: usize,
    #[serde(default = "default_per_domain")]
    per_domain: usize,
}

fn default_max_items() -> usize {
    300
}

fn default_per_domain() -> usize {
    5
}

/// GDELT GKG source.
pub struct GdeltSource {
    id: SourceId,
    index: Url,
    feed: Feed,
    max_items: usize,
    per_domain: usize,
    snapshot: SourceSnapshot,
}

impl GdeltSource {
    /// Builds the adapter from its definition (`url` overrides the index URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = if def.options.is_null() {
            serde_json::from_value(serde_json::json!({}))
        } else {
            serde_json::from_value(def.options.clone())
        }
        .map_err(|e| {
            SourceError::new(
                ErrorKind::Definition,
                format!("source {}: invalid gdelt options: {e}", def.id),
            )
        })?;
        let index = match &def.url {
            Some(url) => url.clone(),
            None => Url::parse(match options.feed {
                Feed::English => ENGLISH_INDEX,
                Feed::Translation => TRANSLATION_INDEX,
            })
            .map_err(|e| SourceError::new(ErrorKind::Definition, e.to_string()))?,
        };
        if options.max_items == 0 || options.per_domain == 0 {
            return Err(SourceError::new(
                ErrorKind::Definition,
                format!(
                    "source {}: max_items and per_domain must be positive",
                    def.id
                ),
            ));
        }
        Ok(Self {
            id: def.id.clone(),
            index,
            feed: options.feed,
            max_items: options.max_items,
            per_domain: options.per_domain,
            snapshot: def.snapshot(),
        })
    }
}

/// GDELT's download host; its index lists `http://` URLs that are also served over HTTPS.
const GDELT_HOST: &str = "data.gdeltproject.org";

/// The GKG file URL from an index document (third column of the `.gkg.csv.zip` line); GDELT's own
/// host is fetched over HTTPS.
pub fn gkg_url(index: &str) -> Option<Url> {
    let mut url = index
        .lines()
        .filter_map(|line| line.split_whitespace().nth(2))
        .find(|u| u.ends_with(".gkg.csv.zip"))
        .and_then(|u| Url::parse(u).ok())?;
    if url.scheme() == "http" && url.host_str() == Some(GDELT_HOST) {
        url.set_scheme("https").ok()?;
    }
    Some(url)
}

/// Quarter-hour slots tried when the newest listed file is not available yet.
const FALLBACK_SLOTS: usize = 4;

/// `file` and up to `count - 1` earlier quarter-hour files (`YYYYMMDDHHMMSS` prefix in the name).
pub fn previous_slots(file: &Url, count: usize) -> Vec<Url> {
    let mut out = vec![file.clone()];
    let Some(name) = file
        .path_segments()
        .and_then(|mut s| s.next_back())
        .map(str::to_owned)
    else {
        return out;
    };
    let (stamp, rest) = name.split_at(name.len().min(14));
    let format = format_description!("[year][month][day][hour][minute][second]");
    let Ok(at) = time::PrimitiveDateTime::parse(stamp, &format) else {
        return out;
    };
    for i in 1..count {
        let minutes = i64::try_from(i).unwrap_or(0) * 15;
        let earlier = at - time::Duration::minutes(minutes);
        let Ok(stamp) = earlier.format(&format) else {
            continue;
        };
        let mut url = file.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop().push(&format!("{stamp}{rest}"));
        }
        out.push(url);
    }
    out
}

/// ISO 639-3/2 → 639-1 for the languages GDELT translates most.
fn language_2(code: &str) -> Option<&'static str> {
    Some(match code {
        "eng" => "en",
        "fra" | "fre" => "fr",
        "spa" => "es",
        "deu" | "ger" => "de",
        "por" => "pt",
        "ita" => "it",
        "rus" => "ru",
        "ara" => "ar",
        "zho" | "chi" => "zh",
        "jpn" => "ja",
        "kor" => "ko",
        "tur" => "tr",
        "ind" => "id",
        "hin" => "hi",
        "ukr" => "uk",
        "pol" => "pl",
        "nld" | "dut" => "nl",
        "vie" => "vi",
        "tha" => "th",
        "fas" | "per" => "fa",
        "heb" => "he",
        "ron" | "rum" => "ro",
        "ces" | "cze" => "cs",
        "hun" => "hu",
        "swe" => "sv",
        "ell" | "gre" => "el",
        "ben" => "bn",
        "urd" => "ur",
        "tam" => "ta",
        "swa" => "sw",
        "msa" | "may" => "ms",
        "dan" => "da",
        "fin" => "fi",
        "nor" | "nob" => "nb",
        "bul" => "bg",
        "srp" => "sr",
        "hrv" => "hr",
        "slk" | "slo" => "sk",
        _ => return None,
    })
}

fn extract_title(extras: &str) -> Option<String> {
    let start = extras.find("<PAGE_TITLE>")? + "<PAGE_TITLE>".len();
    let end = extras[start..].find("</PAGE_TITLE>")? + start;
    let title = extras[start..end].trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// Parses a GKG file (zipped TSV) into raw items, at most `max_items`, `per_domain` per publisher.
pub fn parse_gkg(
    zipped: &[u8],
    snapshot: &SourceSnapshot,
    translation: bool,
    max_items: usize,
    per_domain: usize,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zipped))
        .map_err(|e| SourceError::new(ErrorKind::Parse, format!("invalid GKG zip: {e}")))?;
    let mut text = String::new();
    {
        let mut file = archive
            .by_index(0)
            .map_err(|e| SourceError::new(ErrorKind::Parse, format!("empty GKG zip: {e}")))?;
        let mut raw = Vec::new();
        file.read_to_end(&mut raw)
            .map_err(|e| SourceError::new(ErrorKind::Parse, format!("cannot read GKG: {e}")))?;
        text.push_str(&String::from_utf8_lossy(&raw));
    }
    let date_format = format_description!("[year][month][day][hour][minute][second]");
    let mut per_publisher: HashMap<String, usize> = HashMap::new();
    let mut items = Vec::new();
    for line in text.lines() {
        if items.len() >= max_items {
            break;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() <= COL_EXTRAS || cols[COL_COLLECTION] != "1" {
            continue; // web articles only
        }
        let Some(title) = extract_title(cols[COL_EXTRAS]) else {
            continue;
        };
        let Ok(url) = Url::parse(cols[COL_URL]) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let domain = cols[COL_DOMAIN]
            .trim()
            .trim_start_matches("www.")
            .to_lowercase();
        let count = per_publisher.entry(domain.clone()).or_default();
        if *count >= per_domain {
            continue;
        }
        *count += 1;
        let published_at = time::PrimitiveDateTime::parse(cols[COL_DATE], &date_format)
            .ok()
            .map(time::PrimitiveDateTime::assume_utc);
        let language = if translation {
            cols[COL_TRANSLATION]
                .split(';')
                .find_map(|p| p.strip_prefix("srclc:"))
                .and_then(language_2)
                .map(str::to_owned)
        } else {
            Some("en".to_owned())
        };
        let tone: Option<f64> = cols[COL_TONE]
            .split(',')
            .next()
            .and_then(|t| t.parse().ok());
        // The publisher, not GDELT, is shown as the item's source (the source id stays filterable).
        let mut source = snapshot.clone();
        if !domain.is_empty() {
            source.reference.name.clone_from(&domain);
            source.reference.domain = Some(domain.clone());
        }
        items.push(RawItem {
            source,
            guid: Some(cols[COL_RECORD].to_owned()),
            url: Some(url.to_string()),
            title,
            summary: None,
            image_url: None,
            published_at,
            updated_at: None,
            fetched_at,
            language,
            authors: Vec::new(),
            categories: Vec::new(),
            extra: serde_json::json!({ "publisher": domain, "gdelt": { "record": cols[COL_RECORD], "tone": tone } }),
            location: None,
            event: None,
            quote: None,
        });
    }
    Ok(items)
}

#[async_trait]
impl Source for GdeltSource {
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
        let (body, validators, status) = match ctx.get(&self.index, &state.conditional).await? {
            Fetched::NotModified { latency } => {
                state.last_status = Some(304);
                state.last_latency = latency;
                return Ok(Vec::new());
            }
            Fetched::Body {
                status,
                body,
                validators,
                latency,
            } => {
                state.last_latency = latency;
                (body, validators, status)
            }
        };
        state.last_status = Some(status);
        let index = String::from_utf8_lossy(&body);
        let newest = gkg_url(&index).ok_or_else(|| {
            SourceError::new(ErrorKind::Parse, "no GKG file in the GDELT index").with_status(status)
        })?;
        // GDELT sometimes lists a file before it is uploaded (or skips a slot, often for the
        // translation feed): fall back to the previous quarter-hours, newest unseen first.
        let mut found = None;
        for file in previous_slots(&newest, FALLBACK_SLOTS) {
            let key = file.to_string();
            if state.seen.contains(&key) {
                break; // everything older was handled before
            }
            match ctx.get(&file, &Conditional::default()).await {
                Ok(Fetched::Body { body, .. }) => {
                    found = Some((key, body));
                    break;
                }
                Ok(Fetched::NotModified { .. }) => break,
                Err(e) if e.status == Some(404) => {}
                Err(e) => return Err(e),
            }
        }
        let Some((key, zipped)) = found else {
            // Keep the old validators so the index is read again next time.
            return Ok(Vec::new());
        };
        let items = parse_gkg(
            &zipped,
            &self.snapshot,
            self.feed == Feed::Translation,
            self.max_items,
            self.per_domain,
            OffsetDateTime::now_utc(),
        )?;
        let mut seen: Vec<String> = vec![key];
        seen.extend(items.iter().map(RawItem::identity));
        state.seen.update(&seen, state.seen_capacity);
        state.conditional = validators;
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use wireroom_core::{ReliabilityTier, SourceDefaults, SourceRef};

    fn snapshot() -> SourceSnapshot {
        SourceSnapshot {
            reference: SourceRef {
                id: SourceId::parse("gdelt").unwrap(),
                name: "GDELT".into(),
                domain: None,
                country: None,
                reliability_tier: ReliabilityTier::new(4).unwrap(),
            },
            defaults: SourceDefaults::default(),
        }
    }

    fn row(record: &str, domain: &str, url: &str, title: &str, translation: &str) -> String {
        let mut cols = vec![""; 27];
        cols[COL_RECORD] = record;
        cols[COL_DATE] = "20261213034500";
        cols[COL_COLLECTION] = "1";
        cols[COL_DOMAIN] = domain;
        cols[COL_URL] = url;
        cols[COL_TONE] = "-2.5,1,3";
        cols[COL_TRANSLATION] = translation;
        let extras = format!("<PAGE_TITLE>{title}</PAGE_TITLE><PAGE_AUTHORS>x</PAGE_AUTHORS>");
        let mut line = cols.join("\t");
        line.push_str(&extras);
        line
    }

    pub(crate) fn gkg_zip(rows: &[String]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            zip.start_file(
                "20261213034500.gkg.csv",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(rows.join("\n").as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn index_points_to_https_gkg() {
        let index = "1 a http://data.gdeltproject.org/gdeltv2/20261213034500.export.CSV.zip\n\
                     2 b http://data.gdeltproject.org/gdeltv2/20261213034500.gkg.csv.zip\n";
        assert_eq!(
            gkg_url(index).unwrap().as_str(),
            "https://data.gdeltproject.org/gdeltv2/20261213034500.gkg.csv.zip"
        );
        assert!(gkg_url("garbage").is_none());
    }

    #[test]
    fn previous_quarter_hours() {
        let file = Url::parse(
            "https://data.gdeltproject.org/gdeltv2/20261213000000.translation.gkg.csv.zip",
        )
        .unwrap();
        let slots: Vec<String> = previous_slots(&file, 3)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            slots,
            vec![
                "https://data.gdeltproject.org/gdeltv2/20261213000000.translation.gkg.csv.zip",
                "https://data.gdeltproject.org/gdeltv2/20261212234500.translation.gkg.csv.zip",
                "https://data.gdeltproject.org/gdeltv2/20261212233000.translation.gkg.csv.zip",
            ]
        );
    }

    #[test]
    fn parses_titles_publishers_dates_and_caps() {
        let rows = vec![
            row(
                "r1",
                "nypost.com",
                "https://nypost.com/a",
                "Sheriff &amp; mayor clash",
                "",
            ),
            row("r2", "nypost.com", "https://nypost.com/b", "Second", ""),
            row(
                "r3",
                "nypost.com",
                "https://nypost.com/c",
                "Third (over the per-domain cap)",
                "",
            ),
            row(
                "r4",
                "lemonde.fr",
                "https://lemonde.fr/x",
                "Élections",
                "srclc:fra;eng:GT-FRA 1.0",
            ),
            row("r5", "bad", "not a url", "No URL", ""),
        ];
        let zipped = gkg_zip(&rows);
        let items = parse_gkg(
            &zipped,
            &snapshot(),
            false,
            10,
            2,
            OffsetDateTime::UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title, "Sheriff &amp; mayor clash");
        assert_eq!(items[0].source.reference.name, "nypost.com");
        assert_eq!(items[0].source.reference.id.as_str(), "gdelt");
        assert_eq!(items[0].language.as_deref(), Some("en"));
        assert_eq!(
            items[0].published_at.unwrap().unix_timestamp(),
            1_797_133_500
        ); // 2026-12-13T03:45:00Z
        assert_eq!(items[0].extra["gdelt"]["tone"], -2.5);
        let translated = parse_gkg(
            &zipped,
            &snapshot(),
            true,
            10,
            2,
            OffsetDateTime::UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(translated[2].language.as_deref(), Some("fr"));
        assert_eq!(
            parse_gkg(
                &zipped,
                &snapshot(),
                false,
                1,
                5,
                OffsetDateTime::UNIX_EPOCH
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[tokio::test]
    async fn polls_each_file_once() {
        use crate::fetch::tests::{ctx, test_config};
        use crate::source::SeenSet;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let file = format!("{}/gdeltv2/20261213034500.gkg.csv.zip", server.uri());
        Mock::given(method("GET"))
            .and(path("/gdeltv2/lastupdate.txt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!("1 x {file}\n")))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/gdeltv2/20261213034500.gkg.csv.zip"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(gkg_zip(&[row(
                "r1",
                "a.com",
                "https://a.com/1",
                "Hello",
                "",
            )])))
            .expect(1)
            .mount(&server)
            .await;

        let mut config = test_config();
        config.max_body_bytes = 1024 * 1024;
        let ctx = ctx(config);
        let def: SourceDefinition = serde_json::from_value(serde_json::json!({
            "id": "gdelt",
            "type": "gdelt",
            "name": "GDELT",
            "url": format!("{}/gdeltv2/lastupdate.txt", server.uri()),
        }))
        .unwrap();
        let source = GdeltSource::from_definition(&def).unwrap();
        let mut state = SourceState {
            seen: SeenSet::default(),
            seen_capacity: 100,
            ..SourceState::default()
        };
        let first = source.poll(&ctx, &mut state).await.unwrap();
        assert_eq!(first.len(), 1);
        let second = source.poll(&ctx, &mut state).await.unwrap();
        assert!(second.is_empty(), "same file is not downloaded twice");
    }
}
