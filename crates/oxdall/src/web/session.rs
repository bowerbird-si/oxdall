use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, HeaderValue, header};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hmac::{Hmac, Mac as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{OxdallError, Result, config::Config, data::User};

const SESSION: &str = "heimdall_session";
const REMEMBER: &str = "heimdall_remember";
const SHORT: u64 = 2 * 60 * 60;
const LONG: u64 = 400 * 24 * 60 * 60;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Claims {
    pub profile: i64,
    pub proof: Option<String>,
    nonce: String,
    expires: u64,
}

pub(super) struct Sessions {
    key: [u8; 32],
    path: String,
    secure: bool,
}

impl Sessions {
    pub fn new(config: &Config) -> Result<Self> {
        let key = match config.app_key.as_deref().filter(|v| !v.is_empty()) {
            Some(value) => {
                let key = match value.strip_prefix("base64:") {
                    Some(encoded) => STANDARD.decode(encoded).ok().filter(|v| v.len() >= 32),
                    None => (value.len() >= 32).then(|| value.as_bytes().to_vec()),
                }
                .ok_or_else(|| OxdallError::InvalidConfig {
                    key: "APP_KEY".into(),
                })?;
                Sha256::digest(key).into()
            }
            None => {
                let mut key = [0; 32];
                getrandom::fill(&mut key).map_err(|_| OxdallError::Randomness)?;
                key
            }
        };
        let path = config.app_url.path().trim_end_matches('/');
        if path.contains([';', '{', '}', '*']) || path.contains("//") {
            return Err(OxdallError::InvalidConfig {
                key: "APP_URL".into(),
            });
        }
        Ok(Self {
            key,
            path: if path.is_empty() { "/".into() } else { path.into() },
            secure: config.force_https || config.app_url.scheme() == "https",
        })
    }

    fn mac(&self, domain: &str, data: &[u8]) -> Hmac<Sha256> {
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&self.key) else {
            unreachable!("HMAC accepts any key length")
        };
        mac.update(domain.as_bytes());
        mac.update(&[0]);
        mac.update(self.path.as_bytes());
        mac.update(&[0]);
        mac.update(data);
        mac
    }

    pub fn random() -> Result<String> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| OxdallError::Randomness)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn claims(&self, profile: i64, user: Option<&User>) -> Result<Claims> {
        Ok(Claims {
            profile,
            proof: user.map(|u| self.proof(u)),
            nonce: Self::random()?,
            expires: now() + SHORT,
        })
    }

    pub fn proof(&self, user: &User) -> String {
        let mut mac = self.mac("profile", &user.id.to_be_bytes());
        mac.update(user.password.as_deref().unwrap_or("").as_bytes());
        mac.update(&[0]);
        mac.update(user.remember_token.as_deref().unwrap_or("").as_bytes());
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    pub fn read(&self, headers: &HeaderMap) -> Option<(Claims, bool)> {
        self.read_cookie(headers, SESSION)
            .map(|claims| (claims, false))
            .or_else(|| {
                self.read_cookie(headers, REMEMBER)
                    .filter(|v| v.proof.is_some())
                    .map(|claims| (claims, true))
            })
    }

    fn read_cookie(&self, headers: &HeaderMap, name: &str) -> Option<Claims> {
        let raw = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|v| v.trim().split_once('='))
            .find_map(|(k, v)| (k == name && v.len() < 1024).then_some(v))?;
        let (body, signature) = raw.split_once('.')?;
        let sig = URL_SAFE_NO_PAD.decode(signature).ok()?;
        self.mac(name, body.as_bytes()).verify_slice(&sig).ok()?;
        let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()?;
        (claims.expires > now()).then_some(claims)
    }

    pub fn csrf(&self, claims: &Claims) -> String {
        URL_SAFE_NO_PAD.encode(self.mac("csrf", claims.nonce.as_bytes()).finalize().into_bytes())
    }

    pub fn check_csrf(&self, claims: &Claims, token: &str) -> bool {
        token.len() == 43
            && URL_SAFE_NO_PAD.decode(token).is_ok_and(|bytes| {
                self.mac("csrf", claims.nonce.as_bytes())
                    .verify_slice(&bytes)
                    .is_ok()
            })
    }

    pub fn set_session(&self, headers: &mut HeaderMap, claims: &Claims) {
        let mut claims = claims.clone();
        claims.expires = now() + SHORT;
        self.write(headers, SESSION, Some(&claims), None);
    }

    pub fn set_remember(&self, headers: &mut HeaderMap, claims: Option<&Claims>) {
        let claims = claims.cloned().map(|mut c| {
            c.expires = now() + LONG;
            c
        });
        self.write(
            headers,
            REMEMBER,
            claims.as_ref(),
            Some(if claims.is_some() { LONG } else { 0 }),
        );
    }

    fn write(&self, headers: &mut HeaderMap, name: &str, claims: Option<&Claims>, max_age: Option<u64>) {
        let value = if let Some(claims) = claims {
            let Ok(bytes) = serde_json::to_vec(claims) else {
                return;
            };
            let body = URL_SAFE_NO_PAD.encode(bytes);
            let sig = URL_SAFE_NO_PAD.encode(self.mac(name, body.as_bytes()).finalize().into_bytes());
            format!("{body}.{sig}")
        } else {
            String::new()
        };
        let mut raw = format!("{name}={value}; Path={}; HttpOnly; SameSite=Lax", self.path);
        if self.secure {
            raw.push_str("; Secure");
        }
        if let Some(age) = max_age {
            raw.push_str(&format!("; Max-Age={age}"));
        }
        if let Ok(value) = HeaderValue::from_str(&raw) {
            headers.append(header::SET_COOKIE, value);
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
