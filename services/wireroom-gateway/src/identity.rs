//! Client identity. There is no authentication in this version: a client is its IP address,
//! taken from `X-Forwarded-For` only when the direct peer is a trusted proxy. Adding API keys or
//! JWT later means changing this extractor (and the rate-limit layer), not the handlers.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use ipnet::IpNet;

/// Who is calling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ClientIdentity {
    /// Client IP.
    pub(crate) ip: IpAddr,
}

/// Proxies whose `X-Forwarded-For` header is trusted.
#[derive(Debug, Clone, Default)]
pub(crate) struct TrustedProxies(pub(crate) Vec<IpNet>);

impl TrustedProxies {
    pub(crate) fn parse(entries: &[String]) -> Self {
        Self(
            entries
                .iter()
                .filter_map(|e| {
                    e.parse::<IpNet>()
                        .ok()
                        .or_else(|| e.parse::<IpAddr>().ok().map(IpNet::from))
                })
                .collect(),
        )
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|net| net.contains(&ip))
    }

    /// The client address: walks `X-Forwarded-For` from the right, skipping trusted proxies.
    pub(crate) fn resolve(&self, peer: IpAddr, forwarded_for: Option<&str>) -> IpAddr {
        if !self.trusts(peer) {
            return peer;
        }
        let Some(header) = forwarded_for else {
            return peer;
        };
        for hop in header.rsplit(',').map(str::trim) {
            match hop.parse::<IpAddr>() {
                Ok(ip) if self.trusts(ip) => {}
                Ok(ip) => return ip,
                Err(_) => break,
            }
        }
        peer
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientIdentity {
    type Rejection = std::convert::Infallible;

    #[allow(clippy::unused_async_trait_impl)] // signature fixed by axum's extractor trait
    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map_or(IpAddr::from([127, 0, 0, 1]), |c| c.0.ip());
        let trusted = parts
            .extensions
            .get::<TrustedProxies>()
            .cloned()
            .unwrap_or_default();
        let xff = parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok());
        Ok(Self {
            ip: trusted.resolve(peer, xff),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_only_from_trusted_proxies() {
        let proxies = TrustedProxies::parse(&["10.0.0.0/8".into(), "192.168.1.1".into()]);
        let client: IpAddr = "203.0.113.7".parse().unwrap();
        let proxy: IpAddr = "10.1.2.3".parse().unwrap();
        assert_eq!(
            proxies.resolve(proxy, Some("203.0.113.7, 10.9.9.9")),
            client
        );
        assert_eq!(
            proxies.resolve(client, Some("1.1.1.1")),
            client,
            "untrusted peer cannot spoof"
        );
        assert_eq!(proxies.resolve(proxy, Some("evil, 203.0.113.7")), client);
        assert_eq!(proxies.resolve(proxy, None), proxy);
        assert_eq!(
            TrustedProxies::default().resolve(proxy, Some("1.1.1.1")),
            proxy
        );
    }
}
