//! Fixed transport state machines for the explicitly allowlisted identities.

use std::{
    collections::BTreeMap,
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll as IoPoll},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit as _, Mac as _};
use reqwest::{
    Method,
    cookie::{CookieStore as _, Jar},
    header::{self, HeaderMap},
};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    time::Instant,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Error as WsError, Message, protocol::WebSocketConfig},
};

use super::{
    engine::{Data, insert, required, trusted_header},
    policy::{ConnectorError, Poll, REQUEST_TIMEOUT, Reply, resolve, safe_segment},
    spec::{Config, text, truth},
};

const CORE: &str = "a1e408cd7144157cd6400993af4f68046bf77fd5";
const SCALE: &str = "03eeace210850159a5e9d11ffe1f8923bc2f876b";
const UNIFI: &str = "8cdba423d7bb49fad21662247750cd715f08cdc5";
type Results = BTreeMap<&'static str, Data>;
trait WsIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> WsIo for T {}
type Socket = WebSocketStream<BudgetStream>;

struct BudgetStream {
    stream: Box<dyn WsIo>,
    remaining: Arc<AtomicUsize>,
}

impl AsyncRead for BudgetStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> IoPoll<io::Result<()>> {
        let allowed = self.remaining.load(Ordering::Relaxed);
        if allowed == 0 {
            return IoPoll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response byte budget exceeded",
            )));
        }
        let limit = buf.remaining().min(allowed);
        let mut sub = ReadBuf::new(buf.initialize_unfilled_to(limit));
        let result = Pin::new(&mut self.stream).poll_read(cx, &mut sub);
        if matches!(result, IoPoll::Ready(Ok(()))) {
            let read = sub.filled().len();
            buf.advance(read);
            let _ = self
                .remaining
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    Some(n.saturating_sub(read))
                });
        }
        result
    }
}

impl AsyncWrite for BudgetStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> IoPoll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> IoPoll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> IoPoll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub(super) fn supports(id: &str) -> bool {
    matches!(id, CORE | SCALE | UNIFI)
}

pub(super) async fn run(
    id: &str,
    poll: &mut Poll,
    config: &Config,
    testing: bool,
    deadline: Instant,
) -> Result<Option<Results>, ConnectorError> {
    match id {
        CORE | SCALE => truenas(poll, config, testing).await.map(Some),
        UNIFI => unifi(poll, config, deadline).await.map(Some),
        _ => Ok(None),
    }
}

async fn truenas(poll: &mut Poll, config: &Config, testing: bool) -> Result<Results, ConnectorError> {
    let key = required(config, "apikey")?;
    let mode = text(config.get("api_mode")).unwrap_or("auto");
    if mode != "rest" {
        let remaining = Arc::new(AtomicUsize::new(poll.remaining));
        let ws = tokio::time::timeout(
            REQUEST_TIMEOUT,
            truenas_ws(poll, &remaining, config, key, testing),
        )
        .await
        .unwrap_or(Err(ConnectorError::Timeout));
        // A cancelled read can leave an incomplete frame or message buffered.
        // Debit those bytes before interpreting the result or attempting REST.
        poll.remaining = remaining.load(Ordering::Relaxed);
        match ws {
            Err(ConnectorError::Request | ConnectorError::Response | ConnectorError::Timeout)
                if poll.remaining == 0 =>
            {
                return Err(ConnectorError::Budget);
            }
            // Do not turn a rejected destination, rejected key, or malformed/over-budget
            // WS response into another outbound request.
            Err(ConnectorError::Request | ConnectorError::Timeout) if mode == "auto" => {}
            other => return other,
        }
    }
    let mut headers = HeaderMap::new();
    insert(&mut headers, "authorization", &format!("Bearer {key}"))?;
    insert(&mut headers, "content-type", "application/json")?;
    if testing {
        let reply = get(poll, "api/v2.0/core/ping", &headers).await?;
        if !matches!(
            std::str::from_utf8(&reply.bytes).map(str::trim),
            Ok("pong" | "\"pong\"")
        ) {
            return Err(ConnectorError::Response);
        }
        return Ok(Results::new());
    }
    let info = read_json(&get(poll, "api/v2.0/system/info", &headers).await?)?;
    let alerts = read_json(&get(poll, "api/v2.0/alert/list", &headers).await?)?;
    truenas_stats(info, alerts)
}

async fn truenas_ws(
    poll: &Poll,
    remaining: &Arc<AtomicUsize>,
    config: &Config,
    key: &str,
    testing: bool,
) -> Result<Results, ConnectorError> {
    // The versioned JSON-RPC endpoint is api/current. Some deployments expose
    // JSON-RPC via websocket. Try that alias only when the upgrade is refused.
    let mut ws = match connect_ws(poll, remaining, "/api/current").await {
        Err(ConnectorError::Request) => connect_ws(poll, remaining, "/websocket").await?,
        result => result?,
    };
    let login = if let Some(user) = text(config.get("username")).filter(|s| !s.is_empty()) {
        rpc(
            &mut ws,
            1,
            "auth.login_ex",
            json!([{
                "mechanism": "API_KEY_PLAIN", "username": user, "api_key": key,
                "login_options": {"user_info": false}
            }]),
        )
        .await?
        .get("response_type")
            == Some(&json!("SUCCESS"))
    } else {
        rpc(&mut ws, 1, "auth.login_with_api_key", json!([key])).await? == json!(true)
    };
    if !login {
        return Err(ConnectorError::Login);
    }
    if testing {
        if rpc(&mut ws, 2, "core.ping", json!([])).await? != json!("pong") {
            return Err(ConnectorError::Response);
        }
        return Ok(Results::new());
    }
    let info = rpc(&mut ws, 2, "system.info", json!([])).await?;
    let alerts = rpc(&mut ws, 3, "alert.list", json!([])).await?;
    truenas_stats(info, alerts)
}

fn truenas_stats(info: Value, alerts: Value) -> Result<Results, ConnectorError> {
    if !info.is_object() || !alerts.is_array() {
        return Err(ConnectorError::Response);
    }
    Ok(BTreeMap::from([
        ("info", Data::Json(info)),
        ("alerts", Data::Json(alerts)),
    ]))
}

async fn connect_ws(poll: &Poll, remaining: &Arc<AtomicUsize>, path: &str) -> Result<Socket, ConnectorError> {
    let budget = remaining.load(Ordering::Relaxed);
    if budget == 0 {
        return Err(ConnectorError::Budget);
    }
    let host = poll
        .base
        .host_str()
        .ok_or(ConnectorError::Destination)?
        .trim_matches(['[', ']']);
    let port = poll
        .base
        .port_or_known_default()
        .ok_or(ConnectorError::Destination)?;
    let secure = poll.base.scheme() == "https";
    let origin = poll.base.origin().ascii_serialization();
    let url = format!(
        "{}://{}{path}",
        if secure { "wss" } else { "ws" },
        origin.split_once("://").ok_or(ConnectorError::Destination)?.1
    );
    // The handshake URL keeps the configured Host, but it never controls dialing.
    // Including an explicit non-default port is handled by Url::origin().
    let addresses = resolve(host, port, poll.allow_internal).await?;
    let tcp = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addresses.as_slice()))
        .await
        .map_err(|_| ConnectorError::Timeout)?
        .map_err(|_| ConnectorError::Request)?;
    let config = WebSocketConfig::default()
        .read_buffer_size(8192)
        .max_write_buffer_size(128 * 1024)
        .write_buffer_size(0)
        .max_message_size(Some(budget))
        .max_frame_size(Some(budget));
    let stream: Box<dyn WsIo> = if secure {
        Box::new(wrap_tls(tcp, host, poll.ignore_tls).await?)
    } else {
        Box::new(tcp)
    };
    // Handshake-only API. Neither redirects nor hostname resolution occur here.
    let stream = BudgetStream {
        stream,
        remaining: Arc::clone(remaining),
    };
    client_async_with_config(url, stream, Some(config))
        .await
        .map(|(ws, _)| ws)
        .map_err(|err| match err {
            WsError::Http(reply) if reply.status().is_redirection() => ConnectorError::Destination,
            WsError::Http(_) | WsError::Io(_) => ConnectorError::Request,
            _ => ConnectorError::Response,
        })
}

#[allow(deprecated)] // Use the same explicit ring provider as the container TLS listener.
async fn wrap_tls(
    stream: TcpStream,
    host: &str,
    ignore_tls: bool,
) -> Result<TlsStream<TcpStream>, ConnectorError> {
    let provider = rustls::crypto::ring::default_provider();
    let algorithms = provider.signature_verification_algorithms;
    let builder = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| ConnectorError::Request)?;
    let config = if ignore_tls {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(UnverifiedHost(algorithms)))
            .with_no_client_auth()
    } else {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    let name = ServerName::try_from(host.to_owned()).map_err(|_| ConnectorError::Destination)?;
    TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|_| ConnectorError::Request)
}

#[derive(Debug)]
struct UnverifiedHost(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for UnverifiedHost {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(msg, cert, sig, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(msg, cert, sig, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

async fn rpc(ws: &mut Socket, id: u64, method: &str, params: Value) -> Result<Value, ConnectorError> {
    ws.send(Message::Text(
        json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params
        })
        .to_string()
        .into(),
    ))
    .await
    .map_err(|_| ConnectorError::Request)?;
    for _ in 0..32 {
        let msg = ws
            .next()
            .await
            .ok_or(ConnectorError::Response)?
            .map_err(|_| ConnectorError::Response)?;
        let body = match msg {
            Message::Text(body) => body,
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return Err(ConnectorError::Response),
        };
        let mut reply: Value = serde_json::from_str(&body).map_err(|_| ConnectorError::Response)?;
        if reply.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(ConnectorError::Response);
        }
        if reply.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if reply.get("error").is_some_and(|v| !v.is_null()) {
            return Err(if id == 1 {
                ConnectorError::Login
            } else {
                ConnectorError::Response
            });
        }
        return reply
            .as_object_mut()
            .and_then(|object| object.remove("result"))
            .ok_or(ConnectorError::Response);
    }
    Err(ConnectorError::Response)
}

async fn get(poll: &mut Poll, path: &str, headers: &HeaderMap) -> Result<Reply, ConnectorError> {
    let url = poll.base.join(path).map_err(|_| ConnectorError::Destination)?;
    let reply = poll.request(Method::GET, url, headers.clone(), None).await?;
    if !reply.same_origin {
        return Err(ConnectorError::Destination);
    }
    if !reply.status.is_success() {
        return Err(ConnectorError::Request);
    }
    Ok(reply)
}

fn read_json(reply: &Reply) -> Result<Value, ConnectorError> {
    serde_json::from_slice(&reply.bytes).map_err(|_| ConnectorError::Response)
}

#[derive(Clone, Copy)]
enum Controller {
    Classic,
    Os,
}
impl Controller {
    fn login(self) -> &'static str {
        match self {
            Self::Classic => "/api/login",
            Self::Os => "/api/auth/login",
        }
    }
    fn logout(self) -> &'static str {
        match self {
            Self::Classic => "/logout",
            Self::Os => "/api/auth/logout",
        }
    }
    fn health(self, site: &str) -> String {
        let base = match self {
            Self::Classic => "",
            Self::Os => "/proxy/network",
        };
        format!("{base}/api/s/{site}/stat/health")
    }
    fn other(self) -> Self {
        match self {
            Self::Classic => Self::Os,
            Self::Os => Self::Classic,
        }
    }
}

async fn unifi(poll: &mut Poll, config: &Config, deadline: Instant) -> Result<Results, ConnectorError> {
    let site = text(config.get("site")).unwrap_or("default");
    if !safe_segment(site) {
        return Err(ConnectorError::Destination);
    }
    let mut payload = json!({
        "username": required(config, "username")?,
        "password": required(config, "password")?,
    });
    let secret = text(config.get("totp_secret")).filter(|s| !s.is_empty());
    let uri = text(config.get("totp_uri")).filter(|s| !s.is_empty());
    let secret = match secret {
        Some(secret) => Some(secret.to_owned()),
        None => uri.map(totp_uri).transpose()?,
    };
    if let Some(secret) = secret {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ConnectorError::Login)?;
        payload["token"] = json!(totp(&secret, now.as_secs()).ok_or(ConnectorError::Login)?);
    }
    let mut family = if truth(config.get("self_hosted")) {
        Controller::Classic
    } else {
        Controller::Os
    };
    let mut headers = HeaderMap::new();
    insert(&mut headers, "content-type", "application/json")?;
    let login = tokio::time::timeout_at(deadline - Duration::from_secs(2), async {
        let mut reply = login_unifi(poll, family, &headers, &payload).await?;
        if matches!(reply.status.as_u16(), 401 | 403 | 404) {
            family = family.other();
            poll.jar = Some(Jar::default());
            reply = login_unifi(poll, family, &headers, &payload).await?;
        }
        if !reply.status.is_success() {
            return Err(ConnectorError::Login);
        }
        Ok(reply)
    })
    .await
    .map_err(|_| ConnectorError::Timeout)??;

    let logout = poll
        .base
        .join(family.logout())
        .map_err(|_| ConnectorError::Destination)?;
    let csrf = trusted_header(&login, "x-csrf-token")
        .ok()
        .map(str::to_owned)
        .or_else(|| poll.jar.as_ref().and_then(|jar| cookie_csrf(jar, &logout)));
    headers.remove(header::CONTENT_TYPE);
    if let Some(csrf) = csrf {
        insert(&mut headers, "x-csrf-token", &csrf)?;
    }
    let result = tokio::time::timeout_at(deadline - Duration::from_secs(2), async {
        if matches!(family, Controller::Classic)
            && read_json(&login)?.pointer("/meta/rc") != Some(&json!("ok"))
        {
            return Err(ConnectorError::Login);
        }
        let reply = get(poll, &family.health(site), &headers).await?;
        if let Ok(csrf) = trusted_header(&reply, "x-csrf-token") {
            insert(&mut headers, "x-csrf-token", csrf)?;
        }
        unifi_stats(read_json(&reply)?)
    })
    .await
    .unwrap_or(Err(ConnectorError::Timeout));
    let _ = poll.request(Method::POST, logout, headers, None).await;
    result
}

async fn login_unifi(
    poll: &mut Poll,
    family: Controller,
    headers: &HeaderMap,
    payload: &Value,
) -> Result<Reply, ConnectorError> {
    let url = poll
        .base
        .join(family.login())
        .map_err(|_| ConnectorError::Destination)?;
    let reply = poll
        .request(
            Method::POST,
            url,
            headers.clone(),
            Some(payload.to_string().into_bytes()),
        )
        .await?;
    if !reply.same_origin {
        return Err(ConnectorError::Destination);
    }
    Ok(reply)
}

fn unifi_stats(body: Value) -> Result<Results, ConnectorError> {
    if body.pointer("/meta/rc").is_some_and(|rc| rc != "ok") {
        return Err(ConnectorError::Response);
    }
    let rows = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or(ConnectorError::Response)?;
    let subsystem = |name| {
        rows.iter()
            .find(|row| row.get("subsystem").and_then(Value::as_str) == Some(name))
    };
    let count = |row: Option<&Value>, path| {
        row.and_then(|v| v.pointer(path))
            .and_then(Value::as_u64)
            .unwrap_or_default()
    };
    let wlan = subsystem("wlan");
    let info = json!({
        "wan": subsystem("wan").and_then(|v| v.pointer("/uptime_stats/WAN/availability")).cloned().unwrap_or(json!(0)),
        "lan": count(subsystem("lan"), "/num_user"),
        "wlan": count(wlan, "/num_user"),
        "ap": count(wlan, "/num_ap"),
        "disconnected": count(wlan, "/num_disconnected"),
    });
    Ok(BTreeMap::from([("health", Data::Json(info))]))
}

// A JWT in the same-origin cookie is already the session credential. Any claim
// here is only used as an opaque CSRF token, never to authorize the session.
fn cookie_csrf(jar: &Jar, url: &url::Url) -> Option<String> {
    let cookies = jar.cookies(url)?;
    for (name, value) in cookies
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|s| s.trim().split_once('='))
    {
        if name == "csrf_token" && !value.is_empty() && value.len() <= 8192 {
            return Some(value.into());
        }
        if name == "TOKEN"
            && value.len() <= 8192
            && let Some(claims) = value
                .split('.')
                .nth(1)
                .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
            && let Ok(json) = serde_json::from_slice::<Value>(&claims)
            && let Some(token) = text(json.get("csrfToken")).filter(|s| !s.is_empty())
        {
            return Some(token.into());
        }
    }
    None
}

fn totp_uri(raw: &str) -> Result<String, ConnectorError> {
    let uri = url::Url::parse(raw).map_err(|_| ConnectorError::Login)?;
    if uri.scheme() != "otpauth" || uri.host_str() != Some("totp") {
        return Err(ConnectorError::Login);
    }
    let mut secret = None;
    for (key, value) in uri.query_pairs() {
        match key.as_ref() {
            "secret" if secret.is_none() => secret = Some(value.into_owned()),
            "algorithm" if value.eq_ignore_ascii_case("sha1") => {}
            "digits" if value == "6" => {}
            "period" if value == "30" => {}
            "issuer" => {}
            _ => return Err(ConnectorError::Login),
        }
    }
    secret.ok_or(ConnectorError::Login)
}

fn totp(secret: &str, timestamp: u64) -> Option<String> {
    if secret.len() > 2048 {
        return None;
    }
    let mut key = Vec::new();
    let mut bits = 0;
    let mut buffer = 0u16;
    for b in secret.trim().trim_end_matches('=').bytes() {
        let n = match b.to_ascii_uppercase() {
            b'A'..=b'Z' => b.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => b - b'2' + 26,
            b' ' | b'-' => continue,
            _ => return None,
        };
        buffer = (buffer << 5) | u16::from(n);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            key.push((buffer >> bits) as u8);
        }
    }
    if key.is_empty() || bits >= 5 || buffer & ((1 << bits) - 1) != 0 {
        return None;
    }
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&key).ok()?;
    mac.update(&(timestamp / 30).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[19] & 15);
    let code = u32::from_be_bytes(digest[offset..offset + 4].try_into().ok()?) & 0x7fff_ffff;
    Some(format!("{:06}", code % 1_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unifi_rfc6238_sha1() {
        assert_eq!(
            totp("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59).as_deref(),
            Some("287082")
        );
        assert_eq!(totp("wrong!", 59), None);
    }
}
