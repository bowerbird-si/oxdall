use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use reqwest::{Client, header::LOCATION};
use url::{Host, Url};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum FetchError {
    #[error("not an HTTP(S) URL")]
    Invalid,
    #[error("destination is not allowed")]
    Blocked,
    #[error("remote resource could not be fetched")]
    Remote,
}

pub(crate) fn http_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub(crate) struct SafeUrlFetcher {
    pub allow_internal: bool,
}

impl SafeUrlFetcher {
    pub async fn fetch(&self, raw: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        let url = http_url(raw).ok_or(FetchError::Invalid)?;
        tokio::time::timeout(Duration::from_secs(8), self.get(url, max_bytes))
            .await
            .map_err(|_| FetchError::Remote)?
    }

    async fn get(&self, mut url: Url, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        for hop in 0..=5 {
            url.set_fragment(None);
            let mut response = self
                .client(&url)
                .await?
                .get(url.clone())
                .send()
                .await
                .map_err(|_| FetchError::Remote)?;
            if response.status().is_redirection() {
                if hop == 5 {
                    return Err(FetchError::Blocked);
                }
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(FetchError::Remote)?;
                let dest = url.join(location).map_err(|_| FetchError::Blocked)?;
                url = http_url(dest.as_str()).ok_or(FetchError::Blocked)?;
                continue;
            }
            if !response.status().is_success()
                || response
                    .content_length()
                    .is_some_and(|len| len > max_bytes as u64)
            {
                return Err(FetchError::Remote);
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Remote)? {
                if chunk.len() > max_bytes - body.len() {
                    return Err(FetchError::Remote);
                }
                body.extend_from_slice(&chunk);
            }
            return Ok(body);
        }
        Err(FetchError::Blocked)
    }

    async fn client(&self, url: &Url) -> Result<Client, FetchError> {
        let port = url.port_or_known_default().ok_or(FetchError::Invalid)?;
        let builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5));
        let builder = match url.host().ok_or(FetchError::Invalid)? {
            Host::Domain(host) => {
                let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
                    .await
                    .map_err(|_| FetchError::Remote)?
                    .take(33)
                    .collect();
                if addresses.is_empty()
                    || addresses.len() > 32
                    || addresses.iter().any(|a| !allowed(a.ip(), self.allow_internal))
                {
                    return Err(FetchError::Blocked);
                }
                builder.resolve_to_addrs(host, &addresses)
            }
            Host::Ipv4(ip) if allowed(ip.into(), self.allow_internal) => builder,
            Host::Ipv6(ip) if allowed(ip.into(), self.allow_internal) => builder,
            _ => return Err(FetchError::Blocked),
        };
        builder.build().map_err(|_| FetchError::Remote)
    }
}

fn allowed(ip: IpAddr, internal: bool) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !matches!(
                (a, b),
                (0 | 224..=255, _) | (169, 254) | (192, 0) | (198, 18..=19)
            ) && ip != Ipv4Addr::new(168, 63, 129, 16)
                && ip != Ipv4Addr::new(100, 100, 100, 200)
                && !ip.is_documentation()
                && (internal
                    || !(ip.is_private() || ip.is_loopback() || (a == 100 && (64..=127).contains(&b))))
        }
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            if ip.is_loopback() || ip.is_unique_local() {
                return internal && !(first == 0xfd00 && second == 0x0ec2);
            }
            first & 0xe000 == 0x2000
                && !matches!(
                    (first, second),
                    (0x2002, _) | (0x2001, 0..=0x1ff | 0xdb8) | (0x3fff, _)
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_policy() {
        for ip in ["127.0.0.1", "10.0.0.1", "::1", "fc00::1", "::ffff:192.168.1.1"] {
            let ip = ip.parse().unwrap();
            assert!(!allowed(ip, false));
            assert!(allowed(ip, true));
        }
        for ip in [
            "169.254.169.254",
            "::ffff:169.254.0.1",
            "fe80::1",
            "fd00:ec2::254",
            "64:ff9b::a9fe:a9fe",
            "100.100.100.200",
        ] {
            assert!(!allowed(ip.parse().unwrap(), true), "{ip}");
        }
    }
}

#[cfg(test)]
mod redirects {
    use axum::{Router, response::Redirect, routing::get};

    use super::*;

    #[tokio::test]
    async fn redirect_is_resolved_and_rechecked_before_network_access() {
        let local = Router::new()
            .route("/one", get(|| async { Redirect::temporary("/two") }))
            .route("/two", get(|| async { "safe" }))
            .route(
                "/blocked",
                get(|| async { Redirect::temporary("http://169.254.169.254/") }),
            )
            .route("/loop", get(|| async { Redirect::temporary("/loop") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, local).await.unwrap() });
        let fetcher = SafeUrlFetcher { allow_internal: true };
        assert_eq!(
            fetcher
                .fetch(&format!("http://{authority}/one"), 8)
                .await
                .unwrap(),
            b"safe"
        );
        for url in ["blocked", "loop"] {
            assert!(matches!(
                fetcher.fetch(&format!("http://{authority}/{url}"), 128).await,
                Err(FetchError::Blocked)
            ));
        }
        let external_only = SafeUrlFetcher {
            allow_internal: false,
        };
        assert!(matches!(
            external_only
                .fetch(&format!("http://{authority}/one"), 1024)
                .await,
            Err(FetchError::Blocked)
        ));
        task.abort();
    }
}
