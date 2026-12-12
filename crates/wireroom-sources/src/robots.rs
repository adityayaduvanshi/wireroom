//! robots.txt cache (RFC 9309 semantics).
//!
//! * 2xx: parse and obey.
//! * 4xx: no restrictions.
//! * 5xx / network error: treat as complete disallow, retried after a short TTL.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use texting_robots::Robot;
use tokio::sync::Mutex;
use url::Url;

/// Cached decision for one origin.
enum Rules {
    AllowAll,
    DisallowAll,
    Parsed(Box<Robot>),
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
        let key = origin(url);
        {
            let entries = self.entries.lock().await;
            if let Some(entry) = entries.get(&key)
                && entry.expires > Instant::now()
            {
                return Self::decide(&entry.rules, url);
            }
        }
        let Some(robots_url) = Self::robots_url(url) else {
            return false;
        };
        let (rules, ttl) = match fetch(robots_url).await {
            RobotsFetch::Found(body) => match Robot::new(&self.agent, &body) {
                Ok(robot) => (Rules::Parsed(Box::new(robot)), self.ttl),
                // Unparseable file: be permissive like major crawlers, but recheck soon.
                Err(_) => (Rules::AllowAll, FAILURE_TTL),
            },
            RobotsFetch::Missing => (Rules::AllowAll, self.ttl),
            RobotsFetch::Unreachable => (Rules::DisallowAll, FAILURE_TTL),
        };
        let decision = Self::decide(&rules, url);
        self.entries.lock().await.insert(
            key,
            Entry {
                rules,
                expires: Instant::now() + ttl,
            },
        );
        decision
    }

    fn decide(rules: &Rules, url: &Url) -> bool {
        match rules {
            Rules::AllowAll => true,
            Rules::DisallowAll => false,
            Rules::Parsed(robot) => robot.allowed(url.as_str()),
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
