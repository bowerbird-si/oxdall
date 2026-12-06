//! Native, allowlisted enhanced app adapters.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use reqwest::{Client, Response, cookie::Jar, redirect::Policy};
use serde::Deserialize;
use url::{Host, Url};

use crate::data::Item;

// Catalog identity from the pinned Heimdall-Apps app.json, not a PHP class name.
pub(crate) const QBITTORRENT: &str = "3ebd4dd8afe6308e392ccf09e3516eee99a1e8df";

#[derive(Deserialize)]
pub(crate) struct Credentials {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub override_url: Option<String>,
}

impl Credentials {
    pub(crate) fn saved(item: &Item) -> Option<(Self, Url)> {
        let config: Self = serde_json::from_str(item.description.as_deref()?).ok()?;
        let url = config
            .override_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .unwrap_or(&item.url);
        let url = destination(url)?;
        Some((config, url))
    }
}

pub(crate) fn destination(value: &str) -> Option<Url> {
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().starts_with('/')
    {
        return None;
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().ok()?.push("");
    }
    Some(url)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ConnectorError {
    #[error("connector destination is not allowed")]
    Destination,
    #[error("connector did not respond successfully")]
    Request,
    #[error("connector authentication failed")]
    Login,
    #[error("connector response is invalid or too large")]
    Response,
    #[error("connector request timed out")]
    Timeout,
}

#[derive(Deserialize)]
pub(crate) struct Torrent {
    pub progress: f64,
    #[serde(default)]
    pub dlspeed: u64,
    #[serde(default)]
    pub upspeed: u64,
}

pub(crate) async fn version(
    base: Url,
    credentials: Credentials,
    allow_loopback: bool,
) -> Result<(), ConnectorError> {
    tokio::time::timeout(Duration::from_secs(8), async {
        let client = login(&base, credentials, allow_loopback).await?;
        let response = client
            .get(endpoint(&base, "api/v2/app/version")?)
            .send()
            .await
            .map_err(|_| ConnectorError::Request)?;
        if body(response).await?.is_empty() {
            return Err(ConnectorError::Response);
        }
        Ok(())
    })
    .await
    .map_err(|_| ConnectorError::Timeout)?
}

pub(crate) async fn torrents(
    base: Url,
    credentials: Credentials,
    allow_loopback: bool,
) -> Result<Vec<Torrent>, ConnectorError> {
    tokio::time::timeout(Duration::from_secs(8), async {
        let client = login(&base, credentials, allow_loopback).await?;
        let response = client
            .get(endpoint(&base, "api/v2/torrents/info")?)
            .send()
            .await
            .map_err(|_| ConnectorError::Request)?;
        let torrents: Vec<Torrent> =
            serde_json::from_slice(&body(response).await?).map_err(|_| ConnectorError::Response)?;
        if torrents.iter().any(|t| !(0.0..=1.0).contains(&t.progress)) {
            return Err(ConnectorError::Response);
        }
        Ok(torrents)
    })
    .await
    .map_err(|_| ConnectorError::Timeout)?
}

async fn login(base: &Url, credentials: Credentials, allow_loopback: bool) -> Result<Client, ConnectorError> {
    let client = client(base, allow_loopback).await?;
    let origin = base.origin().ascii_serialization();
    let response = client
        .post(endpoint(base, "api/v2/auth/login")?)
        .header("Origin", origin)
        .header("Referer", base.as_str())
        .form(&[
            ("username", credentials.username),
            ("password", credentials.password),
        ])
        .send()
        .await
        .map_err(|_| ConnectorError::Request)?;
    if body(response).await?.as_slice() != b"Ok." {
        return Err(ConnectorError::Login);
    }
    Ok(client)
}

async fn client(base: &Url, allow_loopback: bool) -> Result<Client, ConnectorError> {
    let builder = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        // Private per poll, never reused by another tile or an anonymous request.
        .cookie_provider(Arc::new(Jar::default()));
    let port = base.port_or_known_default().ok_or(ConnectorError::Destination)?;
    let builder = match base.host().ok_or(ConnectorError::Destination)? {
        Host::Domain(host) => {
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
                .await
                .map_err(|_| ConnectorError::Destination)?
                .take(33)
                .collect();
            if addresses.is_empty()
                || addresses.len() > 32
                || addresses
                    .iter()
                    .any(|address| !permitted(address.ip(), allow_loopback))
            {
                return Err(ConnectorError::Destination);
            }
            builder.resolve_to_addrs(host, &addresses)
        }
        Host::Ipv4(ip) if permitted(ip.into(), allow_loopback) => builder,
        Host::Ipv6(ip) if permitted(ip.into(), allow_loopback) => builder,
        _ => return Err(ConnectorError::Destination),
    };
    builder.build().map_err(|_| ConnectorError::Request)
}

fn permitted(ip: IpAddr, loopback: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            if ip.is_loopback() {
                return loopback;
            }
            let [a, b, _, _] = ip.octets();
            // Always exclude special-use ranges, including link-local metadata,
            // cloud infrastructure virtual IPs, multicast and CGNAT.
            !matches!(
                (a, b),
                (0 | 224..=255, _) | (169, 254) | (100, 64..=127) | (192, 0) | (198, 18..=19)
            ) && ip != Ipv4Addr::new(168, 63, 129, 16)
                && !ip.is_documentation()
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return permitted(mapped.into(), loopback);
            }
            if ip.is_loopback() {
                return loopback;
            }
            let [first, second, ..] = ip.segments();
            // ULA (with known metadata blocked) and unicast, minus common
            // translation/tunnel and special-purpose prefixes.
            if first & 0xfe00 == 0xfc00 {
                return !(first == 0xfd00 && second == 0x0ec2);
            }
            first & 0xe000 == 0x2000
                && !matches!(
                    (first, second),
                    (0x2002, _) | (0x2001, 0..=0x1ff | 0x0db8) | (0x3fff, _)
                )
        }
    }
}

fn endpoint(base: &Url, path: &str) -> Result<Url, ConnectorError> {
    base.join(path).map_err(|_| ConnectorError::Destination)
}

async fn body(mut response: Response) -> Result<Vec<u8>, ConnectorError> {
    if !response.status().is_success() {
        return Err(ConnectorError::Request);
    }
    const MAX: usize = 2 * 1024 * 1024;
    if response.content_length().is_some_and(|len| len > MAX as u64) {
        return Err(ConnectorError::Response);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ConnectorError::Response)? {
        if chunk.len() > MAX - bytes.len() {
            return Err(ConnectorError::Response);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_destinations_block_metadata_and_preserve_base_paths() {
        for ip in [
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "fd00:ec2::254",
            "fe80::1",
            "64:ff9b::a9fe:a9fe",
            "0.0.0.0",
        ] {
            assert!(!permitted(ip.parse().unwrap(), true), "{ip}");
        }
        assert!(!permitted("127.0.0.1".parse().unwrap(), false));
        assert!(permitted("127.0.0.1".parse().unwrap(), true));
        assert!(permitted("192.168.1.1".parse().unwrap(), false));
        let base = destination("https://torrents.example/qb").unwrap();
        assert_eq!(
            endpoint(&base, "api/v2/auth/login").unwrap().as_str(),
            "https://torrents.example/qb/api/v2/auth/login"
        );
        assert!(destination("http://fixture:password@torrents.example/").is_none());
    }
}
