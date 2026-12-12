//! Minimal HTTP health probe for container health checks (the runtime image has no curl).

use std::time::Duration;

use anyhow::{Context, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

/// Sends `GET <url>` over plain HTTP/1.1 and fails unless the status is 2xx.
pub(crate) async fn probe(url: &Url, timeout: Duration) -> anyhow::Result<u16> {
    if url.scheme() != "http" {
        bail!("only http:// URLs are supported, got `{url}`");
    }
    let host = url.host_str().context("URL has no host")?;
    let port = url.port_or_known_default().unwrap_or(80);
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: wireroom-admin-probe\r\nConnection: close\r\n\r\n"
    );
    let exchange = async {
        let mut stream = TcpStream::connect((host, port)).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut head = Vec::with_capacity(256);
        let mut buf = [0_u8; 256];
        while !head.windows(2).any(|w| w == b"\r\n") {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
            if head.len() > 8192 {
                break;
            }
        }
        Ok::<_, std::io::Error>(head)
    };
    let head = tokio::time::timeout(timeout, exchange)
        .await
        .context("probe timed out")?
        .with_context(|| format!("cannot reach {host}:{port}"))?;
    let status_line = String::from_utf8_lossy(&head);
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .context("malformed HTTP response")?;
    if (200..300).contains(&status) {
        Ok(status)
    } else {
        bail!("unhealthy: HTTP {status}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn serve_once(response: &'static str) -> Url {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0_u8; 1024];
            let _ = socket.read(&mut buf).await.unwrap();
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        format!("http://{addr}/healthz").parse().unwrap()
    }

    #[tokio::test]
    async fn healthy_and_unhealthy() {
        let ok = serve_once("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        assert_eq!(probe(&ok, Duration::from_secs(2)).await.unwrap(), 200);
        let bad = serve_once("HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n").await;
        assert!(probe(&bad, Duration::from_secs(2)).await.is_err());
    }

    #[tokio::test]
    async fn rejects_https_and_unreachable() {
        assert!(
            probe(
                &"https://example.com/".parse().unwrap(),
                Duration::from_secs(1)
            )
            .await
            .is_err()
        );
        assert!(
            probe(
                &"http://127.0.0.1:1/".parse().unwrap(),
                Duration::from_secs(1)
            )
            .await
            .is_err()
        );
    }
}
