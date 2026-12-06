use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use reqwest::{
    Client, Method, StatusCode,
    cookie::{CookieStore, Jar},
    header::{self, HeaderMap},
    redirect::Policy,
};
use url::{Host, Url};

pub(crate) const MAX_BODY: usize = 2 * 1024 * 1024;
pub(crate) const POLL_TIMEOUT: Duration = Duration::from_secs(12);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum ConnectorError {
    #[error("connector destination is not allowed")]
    Destination,
    #[error("connector did not respond successfully")]
    Request,
    #[error("connector authentication failed")]
    Login,
    #[error("connector response is invalid or too large")]
    Response,
    #[error("connector response is invalid or too large")]
    Budget,
    #[error("connector request timed out")]
    Timeout,
}

fn allowed_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn destination(value: &str, default_port: Option<u16>) -> Option<Url> {
    let mut url = Url::parse(value).ok()?;
    if !allowed_url(&url) || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    // URL normalizes explicit scheme-default ports away. Check the original
    // authority before applying the connector's nonstandard default.
    if let Some(port) = default_port {
        let authority = value.split_once("://")?.1.split('/').next()?;
        let host_port = authority.rsplit_once(']').map_or(authority, |(_, tail)| tail);
        if !host_port.contains(':') {
            url.set_port(Some(port)).ok()?;
        }
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().ok()?.push("");
    }
    Some(url)
}

pub(crate) struct Poll {
    pub base: Url,
    pub jar: Option<Jar>,
    pub allow_internal: bool,
    pub ignore_tls: bool,
    pub remaining: usize,
}

pub(crate) struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub bytes: Vec<u8>,
    pub same_origin: bool,
}

impl Poll {
    pub fn charge(&mut self, n: usize) -> Result<(), ConnectorError> {
        let Some(remaining) = self.remaining.checked_sub(n) else {
            self.remaining = 0;
            return Err(ConnectorError::Budget);
        };
        self.remaining = remaining;
        Ok(())
    }

    pub async fn request(
        &mut self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        body: Option<Vec<u8>>,
    ) -> Result<Reply, ConnectorError> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.follow(method, url, headers, body))
            .await
            .map_err(|_| ConnectorError::Timeout)?
    }

    async fn follow(
        &mut self,
        mut method: Method,
        mut url: Url,
        mut headers: HeaderMap,
        mut body: Option<Vec<u8>>,
    ) -> Result<Reply, ConnectorError> {
        let mut trusted = url.origin() == self.base.origin();
        if !trusted {
            return Err(ConnectorError::Destination);
        }
        for hop in 0..=3 {
            if self.remaining == 0 {
                return Err(ConnectorError::Budget);
            }
            let client = client(&url, self.allow_internal, self.ignore_tls && trusted).await?;
            let mut request = client
                .request(method.clone(), url.clone())
                .headers(headers.clone());
            if trusted && let Some(cookie) = self.jar.as_ref().and_then(|jar| jar.cookies(&url)) {
                request = request.header(header::COOKIE, cookie);
            }
            if let Some(bytes) = &body {
                request = request.body(bytes.clone());
            }
            let mut response = request.send().await.map_err(|_| ConnectorError::Request)?;
            let status = response.status();
            let response_headers = response.headers().clone();
            if trusted && let Some(jar) = &self.jar {
                jar.set_cookies(&mut response_headers.get_all(header::SET_COOKIE).iter(), &url);
            }
            let mut bytes = Vec::new();
            if response
                .content_length()
                .is_some_and(|len| len > self.remaining as u64)
            {
                self.remaining = 0;
                return Err(ConnectorError::Budget);
            }
            while let Some(chunk) = response.chunk().await.map_err(|_| ConnectorError::Response)? {
                self.charge(chunk.len())?;
                bytes.extend_from_slice(&chunk);
            }
            if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                if response_headers
                    .get(header::CONTENT_ENCODING)
                    .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"))
                {
                    // Charge both wire bytes and expanded bytes to the same poll.
                    let mut decoded = Vec::new();
                    let result = flate2::read::MultiGzDecoder::new(bytes.as_slice())
                        .take(self.remaining as u64 + 1)
                        .read_to_end(&mut decoded);
                    self.charge(decoded.len())?;
                    result.map_err(|_| ConnectorError::Response)?;
                    bytes = decoded;
                }
                return Ok(Reply {
                    status,
                    headers: response_headers,
                    bytes,
                    same_origin: trusted,
                });
            }
            if hop == 3 {
                break;
            }
            let target = response_headers
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(ConnectorError::Destination)?;
            let mut next = url.join(target).map_err(|_| ConnectorError::Destination)?;
            next.set_fragment(None);
            let crossed = url.origin() != next.origin();
            // Never forward credentials through a cross-origin redirect, even
            // if a later hop returns to the original origin. Strip arbitrary
            // connector headers, query credentials, and login bodies as well.
            if crossed {
                trusted = false;
                headers.clear();
                next.set_query(None);
            }
            if crossed
                || status == StatusCode::SEE_OTHER
                || (matches!(status.as_u16(), 301 | 302) && method == Method::POST)
            {
                method = Method::GET;
                body = None;
                headers.remove(header::CONTENT_TYPE);
            }
            url = next;
        }
        Err(ConnectorError::Destination)
    }
}

async fn client(url: &Url, allow_internal: bool, ignore_tls: bool) -> Result<Client, ConnectorError> {
    if !allowed_url(url) {
        return Err(ConnectorError::Destination);
    }
    let builder = Client::builder()
        .no_proxy()
        .no_gzip()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .danger_accept_invalid_certs(ignore_tls);
    let port = url.port_or_known_default().ok_or(ConnectorError::Destination)?;
    let builder = match url.host().ok_or(ConnectorError::Destination)? {
        Host::Domain(host) => {
            let addresses = resolve(host, port, allow_internal).await?;
            builder.resolve_to_addrs(host, &addresses)
        }
        Host::Ipv4(ip) if permitted(ip.into(), allow_internal) => builder,
        Host::Ipv6(ip) if permitted(ip.into(), allow_internal) => builder,
        _ => return Err(ConnectorError::Destination),
    };
    builder.build().map_err(|_| ConnectorError::Request)
}

pub(crate) async fn resolve(
    host: &str,
    port: u16,
    allow_internal: bool,
) -> Result<Vec<SocketAddr>, ConnectorError> {
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| ConnectorError::Destination)?
        .take(33)
        .collect();
    if addresses.is_empty()
        || addresses.len() > 32
        || addresses.iter().any(|addr| !permitted(addr.ip(), allow_internal))
    {
        return Err(ConnectorError::Destination);
    }
    Ok(addresses)
}

pub(crate) fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value != "."
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn permitted(ip: IpAddr, allow_internal: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            if ip.is_loopback() {
                return allow_internal;
            }
            if ip.is_private() {
                return allow_internal;
            }
            let [a, b, _, _] = ip.octets();
            !matches!(
                (a, b),
                (0 | 224..=255, _) | (169, 254) | (100, 64..=127) | (192, 0) | (198, 18..=19)
            ) && ip != Ipv4Addr::new(168, 63, 129, 16)
                && !ip.is_documentation()
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return permitted(mapped.into(), allow_internal);
            }
            if ip.is_loopback() {
                return allow_internal;
            }
            let [first, second, ..] = ip.segments();
            if first & 0xfe00 == 0xfc00 {
                return allow_internal && !(first == 0xfd00 && second == 0x0ec2);
            }
            first & 0xe000 == 0x2000
                && !matches!(
                    (first, second),
                    (0x2002, _) | (0x2001, 0..=0x1ff | 0x0db8) | (0x3fff, _)
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Request, response::IntoResponse};

    #[test]
    fn connector_network_boundaries_and_default_port() {
        for ip in [
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "fd00:ec2::254",
            "fe80::1",
            "64:ff9b::a9fe:a9fe",
            "0.0.0.0",
            "168.63.129.16",
            "100.100.100.200",
        ] {
            assert!(!permitted(ip.parse().unwrap(), true), "{ip}");
        }
        for ip in ["10.0.0.2", "172.16.0.2", "192.168.10.5", "fd01::1"] {
            assert!(!permitted(ip.parse().unwrap(), false), "{ip}");
            assert!(permitted(ip.parse().unwrap(), true), "{ip}");
        }
        assert!(!permitted("127.0.0.1".parse().unwrap(), false));
        assert!(permitted("127.0.0.1".parse().unwrap(), true));
        assert_eq!(
            destination("http://plex.test/", Some(32400)).unwrap().port(),
            Some(32400)
        );
        assert_eq!(
            destination("http://[::1]:80/", Some(32400))
                .unwrap()
                .port_or_known_default(),
            Some(80)
        );
        assert!(destination("https://name:secret@plex.test", None).is_none());
    }

    async fn serve(app: Router) -> (Url, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, task)
    }

    #[tokio::test]
    async fn cross_origin_redirect_drops_all_auth_cookies_query_and_body() {
        let (target, observed) = serve(Router::new().fallback(|req: Request| async move {
            assert_eq!(req.method(), Method::GET);
            assert!(req.uri().query().is_none());
            for name in [
                "authorization",
                "cookie",
                "x-api-key",
                "x-connector-auth",
                "referer",
            ] {
                assert!(!req.headers().contains_key(name), "{name}");
            }
            assert!(
                axum::body::to_bytes(req.into_body(), 1024)
                    .await
                    .unwrap()
                    .is_empty()
            );
            "accepted"
        }))
        .await;
        let (base, redirect) = serve(Router::new().fallback(move |req: Request| {
            let location = target.join("target?secret=fixture").unwrap();
            async move {
                assert_eq!(req.headers()["cookie"], "session=fixture");
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(header::LOCATION, location.to_string())],
                )
                    .into_response()
            }
        }))
        .await;
        let jar = Jar::default();
        jar.add_cookie_str("session=fixture; Path=/", &base);
        let mut poll = Poll {
            base: base.clone(),
            jar: Some(jar),
            allow_internal: true,
            ignore_tls: false,
            remaining: MAX_BODY,
        };
        let mut headers = HeaderMap::new();
        for name in ["authorization", "x-api-key", "x-connector-auth", "referer"] {
            headers.insert(name, "fixture".parse().unwrap());
        }
        let reply = poll
            .request(Method::POST, base, headers, Some(b"fixture".to_vec()))
            .await
            .unwrap();
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.bytes, b"accepted");
        assert!(!reply.same_origin);
        redirect.abort();
        observed.abort();
    }

    #[tokio::test]
    async fn redirects_revalidate_addresses_and_stop_after_three_hops() {
        use std::sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        };
        let requests = Arc::new(AtomicU8::new(0));
        let shared = requests.clone();
        let (base, task) = serve(Router::new().fallback(move |req: Request| {
            let shared = shared.clone();
            async move {
                shared.fetch_add(1, Ordering::SeqCst);
                let target = match req.uri().path() {
                    "/metadata" => "http://169.254.169.254",
                    _ => "/",
                };
                (StatusCode::FOUND, [(header::LOCATION, target)])
            }
        }))
        .await;
        let mut poll = Poll {
            base: base.clone(),
            jar: None,
            allow_internal: true,
            ignore_tls: false,
            remaining: MAX_BODY,
        };
        for path in ["metadata", ""] {
            let result = poll
                .request(Method::GET, base.join(path).unwrap(), HeaderMap::new(), None)
                .await;
            assert!(matches!(result, Err(ConnectorError::Destination)));
        }
        assert_eq!(requests.load(Ordering::SeqCst), 5); // blocked destination + four redirect responses
        task.abort();
    }
}
