//! robots.txt cache (RFC 9309 semantics).
//!
//! * 2xx: parse and obey.
//! * 4xx: no restrictions.
//! * 5xx / network error: treat as complete disallow, retried after a short TTL.
//!
//! Besides allow/disallow rules, the group that applies to us may set a pace and a window:
//! `Crawl-delay: S`, `Request-rate: N/S` (non-standard, honoured as a minimum spacing between
//! requests to the origin) and `Visit-time: HHMM-HHMM` (UTC; requests only inside the window).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use texting_robots::Robot;
use tokio::sync::Mutex;
use url::Url;

/// Cached decision for one origin.
enum Rules {
    AllowAll,
    DisallowAll,
    Parsed(Box<Robot>, Pace),
}

/// Pace and time window from the applicable group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pace {
    /// Minimum time between requests (`Crawl-delay`, `Request-rate`).
    pub spacing: Option<Duration>,
    /// Allowed window in minutes after midnight UTC, `(start, end)`; may wrap past midnight.
    pub window: Option<(u16, u16)>,
}

impl Pace {
    /// Time until the window opens, or `None` if `minute_of_day` (UTC) is inside it.
    pub fn wait(&self, minute_of_day: u16) -> Option<Duration> {
        let (start, end) = self.window?;
        let inside = if start <= end {
            (start..=end).contains(&minute_of_day)
        } else {
            minute_of_day >= start || minute_of_day <= end
        };
        if inside {
            return None;
        }
        let minutes = (u32::from(start) + 1440 - u32::from(minute_of_day)) % 1440;
        Some(Duration::from_secs(u64::from(minutes) * 60))
    }
}

/// What robots.txt says about one URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Fetch, spacing requests to the origin by at least `spacing`.
    Allowed {
        /// Minimum spacing, if any.
        spacing: Option<Duration>,
    },
    /// Never fetch.
    Disallowed,
    /// Allowed, but only after the visit window opens in this long.
    NotNow(Duration),
}

fn parse_hhmm(s: &str) -> Option<u16> {
    let s = s.trim();
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: u16 = s[..2].parse().ok()?;
    let m: u16 = s[2..].parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// `Request-rate: N/T[s|m|h]` as the spacing `T / N`.
fn parse_rate(s: &str) -> Option<Duration> {
    let (n, t) = s.split_once('/')?;
    let n: f64 = n.trim().parse().ok().filter(|n: &f64| *n > 0.0)?;
    let t = t.trim();
    let (digits, unit) = t.split_at(t.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(t.len()));
    let t: f64 = digits.trim().parse().ok()?;
    let seconds = match unit.trim() {
        "" | "s" => t,
        "m" => t * 60.0,
        "h" => t * 3600.0,
        _ => return None,
    };
    Duration::try_from_secs_f64(seconds / n).ok()
}

/// A robots.txt group: its user agents and its `(directive, value)` lines.
type Group = (Vec<String>, Vec<(String, String)>);

/// Reads `Request-rate` and `Visit-time` from the group that applies to `agent` (else `*`).
pub fn parse_pace(agent: &str, body: &str) -> Pace {
    let agent = agent.to_ascii_lowercase();
    let mut groups: Vec<Group> = Vec::new();
    let mut in_agents = false;
    for line in body.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim().to_owned());
        if key == "user-agent" {
            if !in_agents {
                groups.push((Vec::new(), Vec::new()));
            }
            in_agents = true;
            if let Some(g) = groups.last_mut() {
                g.0.push(value.to_ascii_lowercase());
            }
        } else {
            in_agents = false;
            if let Some(g) = groups.last_mut() {
                g.1.push((key, value));
            }
        }
    }
    let ours = groups
        .iter()
        .find(|(agents, _)| {
            agents
                .iter()
                .any(|a| a != "*" && agent.starts_with(a.as_str()))
        })
        .or_else(|| {
            groups
                .iter()
                .find(|(agents, _)| agents.iter().any(|a| a == "*"))
        });
    let mut pace = Pace::default();
    if let Some((_, directives)) = ours {
        for (key, value) in directives {
            match key.as_str() {
                "request-rate" => {
                    if let Some(d) = parse_rate(value) {
                        pace.spacing = Some(pace.spacing.map_or(d, |s| s.max(d)));
                    }
                }
                "visit-time" => {
                    let window = value.split_once('-').and_then(|(a, b)| {
                        Some((parse_hhmm(a)?, parse_hhmm(b.split_whitespace().next()?)?))
                    });
                    if window.is_some() {
                        pace.window = window;
                    }
                }
                _ => {}
            }
        }
    }
    pace
}

struct Entry {
    rules: Rules,
    expires: Instant,
}

/// TTL for robots.txt fetch failures (shorter than the success TTL).
const FAILURE_TTL: Duration = Duration::from_mins(15);

/// Per-origin robots.txt cache.
pub struct RobotsCache {
    agent: String,
    ttl: Duration,
    entries: Mutex<HashMap<String, Entry>>,
}

/// Outcome of fetching a robots.txt file, supplied by the caller (who owns the HTTP client).
pub enum RobotsFetch {
    /// 2xx with this body.
    Found(Vec<u8>),
    /// 4xx: no robots.txt.
    Missing,
    /// 5xx or network failure.
    Unreachable,
}

fn origin(url: &Url) -> String {
    format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default())
        + &url.port().map_or_else(String::new, |p| format!(":{p}"))
}

impl RobotsCache {
    /// Creates a cache for the given product token (e.g. `WireroomBot`).
    pub fn new(agent: &str, ttl: Duration) -> Self {
        let agent = agent.split('/').next().unwrap_or(agent).trim().to_owned();
        Self {
            agent,
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// The robots.txt URL for `url`.
    pub fn robots_url(url: &Url) -> Option<Url> {
        Url::parse(&format!("{}/robots.txt", origin(url))).ok()
    }

    /// Whether `url` may be fetched. `fetch` is called on a cache miss.
    pub async fn allowed<F, Fut>(&self, url: &Url, fetch: F) -> bool
    where
        F: FnOnce(Url) -> Fut,
        Fut: Future<Output = RobotsFetch>,
    {
        matches!(
            self.decision(url, time::OffsetDateTime::now_utc(), fetch)
                .await,
            Decision::Allowed { .. }
        )
    }

    /// The full decision for `url` at `now`. `fetch` is called on a cache miss.
    pub async fn decision<F, Fut>(&self, url: &Url, now: time::OffsetDateTime, fetch: F) -> Decision
    where
        F: FnOnce(Url) -> Fut,
        Fut: Future<Output = RobotsFetch>,
    {
        let minute = u16::from(now.hour()) * 60 + u16::from(now.minute());
        let key = origin(url);
        {
            let entries = self.entries.lock().await;
            if let Some(entry) = entries.get(&key)
                && entry.expires > Instant::now()
            {
                return Self::decide(&entry.rules, url, minute);
            }
        }
        let Some(robots_url) = Self::robots_url(url) else {
            return Decision::Disallowed;
        };
        let (rules, ttl) = match fetch(robots_url).await {
            RobotsFetch::Found(body) => match Robot::new(&self.agent, &body) {
                Ok(robot) => {
                    let mut pace = parse_pace(&self.agent, &String::from_utf8_lossy(&body));
                    if let Some(delay) = robot.delay.filter(|d| d.is_finite() && *d > 0.0) {
                        let delay = Duration::from_secs_f32(delay.min(3600.0));
                        pace.spacing = Some(pace.spacing.map_or(delay, |s| s.max(delay)));
                    }
                    (Rules::Parsed(Box::new(robot), pace), self.ttl)
                }
                // Unparseable file: be permissive like major crawlers, but recheck soon.
                Err(_) => (Rules::AllowAll, FAILURE_TTL),
            },
            RobotsFetch::Missing => (Rules::AllowAll, self.ttl),
            RobotsFetch::Unreachable => (Rules::DisallowAll, FAILURE_TTL),
        };
        let decision = Self::decide(&rules, url, minute);
        self.entries.lock().await.insert(
            key,
            Entry {
                rules,
                expires: Instant::now() + ttl,
            },
        );
        decision
    }

    fn decide(rules: &Rules, url: &Url, minute_of_day: u16) -> Decision {
        match rules {
            Rules::AllowAll => Decision::Allowed { spacing: None },
            Rules::DisallowAll => Decision::Disallowed,
            Rules::Parsed(robot, _) if !robot.allowed(url.as_str()) => Decision::Disallowed,
            Rules::Parsed(_, pace) => pace.wait(minute_of_day).map_or(
                Decision::Allowed {
                    spacing: pace.spacing,
                },
                Decision::NotNow,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[tokio::test]
    async fn obeys_rules_for_our_agent_and_caches() {
        let cache = RobotsCache::new("WireroomBot/0.1", Duration::from_secs(60));
        let body =
            b"User-agent: *\nDisallow: /private\n\nUser-agent: WireroomBot\nDisallow: /nobots\n"
                .to_vec();
        let fetched = std::sync::atomic::AtomicU32::new(0);
        let fetch = |_| {
            fetched.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let b = body.clone();
            async move { RobotsFetch::Found(b) }
        };
        assert!(
            cache
                .allowed(&url("https://news.example/rss.xml"), fetch)
                .await
        );
        assert!(
            !cache
                .allowed(&url("https://news.example/nobots/feed"), |_| async {
                    RobotsFetch::Missing
                })
                .await
        );
        // Our agent group replaces the `*` group.
        assert!(
            cache
                .allowed(&url("https://news.example/private/x"), |_| async {
                    RobotsFetch::Missing
                })
                .await
        );
        assert_eq!(
            fetched.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "cached per origin"
        );
    }

    #[test]
    fn pace_from_nonstandard_directives() {
        let body = "User-agent: *\nDisallow: \nRequest-rate: 1/60        # one a minute\nVisit-time: 0400-0645\n\nUser-agent: OtherBot\nRequest-rate: 1/1\n";
        let pace = parse_pace("WireroomBot", body);
        assert_eq!(pace.spacing, Some(Duration::from_secs(60)));
        assert_eq!(pace.window, Some((240, 405)));
        assert_eq!(pace.wait(300), None);
        assert_eq!(pace.wait(406), Some(Duration::from_mins(1274)));
        assert_eq!(pace.wait(200), Some(Duration::from_mins(40)));
        let night = Pace {
            spacing: None,
            window: Some((1380, 60)),
        };
        assert_eq!(night.wait(10), None);
        assert_eq!(night.wait(1400), None);
        assert!(night.wait(120).is_some());
        assert_eq!(parse_rate("2/1m"), Some(Duration::from_secs(30)));
        assert_eq!(parse_rate("x"), None);
        assert_eq!(
            parse_pace("WireroomBot", "User-agent: *\nDisallow: /x\n"),
            Pace::default()
        );
    }

    #[tokio::test]
    async fn visit_time_and_crawl_delay_decisions() {
        let cache = RobotsCache::new("WireroomBot", Duration::from_secs(60));
        let body = b"User-agent: *\nCrawl-delay: 5\nVisit-time: 0400-0645\n".to_vec();
        let at = |h: u8, m: u8| {
            time::OffsetDateTime::UNIX_EPOCH
                .replace_hour(h)
                .unwrap()
                .replace_minute(m)
                .unwrap()
        };
        let u = url("https://gdacs.example/api");
        let fetch = |_| {
            let b = body.clone();
            async move { RobotsFetch::Found(b) }
        };
        assert_eq!(
            cache.decision(&u, at(5, 0), fetch).await,
            Decision::Allowed {
                spacing: Some(Duration::from_secs(5))
            }
        );
        assert_eq!(
            cache
                .decision(&u, at(3, 0), |_| async { RobotsFetch::Missing })
                .await,
            Decision::NotNow(Duration::from_secs(3600))
        );
    }

    #[tokio::test]
    async fn missing_allows_and_unreachable_disallows() {
        let cache = RobotsCache::new("WireroomBot", Duration::from_secs(60));
        assert!(
            cache
                .allowed(&url("https://a.example/x"), |_| async {
                    RobotsFetch::Missing
                })
                .await
        );
        assert!(
            !cache
                .allowed(&url("https://b.example/x"), |_| async {
                    RobotsFetch::Unreachable
                })
                .await
        );
        assert_eq!(
            RobotsCache::robots_url(&url("http://c.example:8080/a/b?q"))
                .unwrap()
                .as_str(),
            "http://c.example:8080/robots.txt"
        );
    }
}
