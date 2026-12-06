use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest as _, Sha256};

use crate::{OxdallError, Result, config::Config};

const PREFIX: &str = "oxdall:v1:";
const PLAIN_PREFIX: &str = "oxdall:plain:";
const NONCE_LEN: usize = 12;
const DOMAIN: &[u8] = b"oxdall/items.description/v1";

#[derive(Clone, Default)]
pub(super) struct Credentials {
    key: Option<std::sync::Arc<LessSafeKey>>,
    encrypt: bool,
}

impl Credentials {
    pub fn from_config(config: &Config) -> Result<Self> {
        let key = app_key(config)?
            .map(|material| {
                let mut hash = Sha256::new();
                hash.update(DOMAIN);
                hash.update([0]);
                hash.update(material);
                UnboundKey::new(&AES_256_GCM, &hash.finalize())
                    .map(LessSafeKey::new)
                    .map(std::sync::Arc::new)
                    .map_err(|_| OxdallError::CredentialEnvelope)
            })
            .transpose()?;
        if config.encrypt_credentials && key.is_none() {
            return Err(invalid_key());
        }
        Ok(Self {
            key,
            encrypt: config.encrypt_credentials,
        })
    }

    pub fn write(&self, value: &str) -> Result<String> {
        if !self.encrypt {
            if value.starts_with(PREFIX) || value.starts_with(PLAIN_PREFIX) {
                return Ok(format!("{PLAIN_PREFIX}{value}"));
            }
            return Ok(value.to_owned());
        }
        let key = self.key.as_ref().ok_or_else(invalid_key)?;
        let mut nonce = [0; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| OxdallError::Randomness)?;
        let mut envelope = Vec::from(nonce);
        let mut ciphertext = value.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(DOMAIN),
            &mut ciphertext,
        )
        .map_err(|_| OxdallError::CredentialEnvelope)?;
        envelope.extend(ciphertext);
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(envelope)))
    }

    pub fn read(&self, value: String) -> Result<String> {
        if let Some(raw) = value.strip_prefix(PLAIN_PREFIX) {
            return Ok(raw.to_owned());
        }
        let Some(encoded) = value.strip_prefix(PREFIX) else {
            return Ok(value);
        };
        let key = self.key.as_ref().ok_or(OxdallError::CredentialEnvelope)?;
        let mut bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| OxdallError::CredentialEnvelope)?;
        let (nonce, ciphertext) = bytes
            .split_at_mut_checked(NONCE_LEN)
            .ok_or(OxdallError::CredentialEnvelope)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| OxdallError::CredentialEnvelope)?;
        let plaintext = key
            .open_in_place(nonce, Aad::from(DOMAIN), ciphertext)
            .map_err(|_| OxdallError::CredentialEnvelope)?;
        String::from_utf8(plaintext.to_vec()).map_err(|_| OxdallError::CredentialEnvelope)
    }
}

pub(crate) fn app_key(config: &Config) -> Result<Option<Vec<u8>>> {
    config
        .app_key
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(|value| {
            let key = match value.strip_prefix("base64:") {
                Some(encoded) => STANDARD.decode(encoded).ok(),
                None => Some(value.as_bytes().to_vec()),
            };
            key.filter(|v| v.len() >= 32).ok_or_else(invalid_key)
        })
        .transpose()
}

fn invalid_key() -> OxdallError {
    OxdallError::InvalidConfig {
        key: "APP_KEY".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_prefix_round_trips_without_breaking_cipher_auth() {
        let mut cfg =
            Config::from_values(std::path::PathBuf::from("."), &std::collections::BTreeMap::new()).unwrap();
        cfg.app_key = Some("0123456789abcdef0123456789abcdef".into());
        cfg.encrypt_credentials = false;
        let plain = Credentials::from_config(&cfg).unwrap();

        for literal in [
            "oxdall:v1:not-ciphertext",
            "oxdall:plain:already-prefixed",
            r#"{"apikey":"plain"}"#,
        ] {
            let stored = plain.write(literal).unwrap();
            assert_eq!(plain.read(stored).unwrap(), literal);
        }

        // Tampered genuine encrypted envelope still fails authentication.
        assert!(plain.read("oxdall:v1:AAAA".into()).is_err());

        // Genuine encrypted envelope decrypts cleanly even when encryption is disabled.
        cfg.encrypt_credentials = true;
        let enc = Credentials::from_config(&cfg).unwrap();
        let sealed = enc.write("oxdall:v1:nested").unwrap();
        assert!(sealed.starts_with(PREFIX));
        assert_eq!(plain.read(sealed).unwrap(), "oxdall:v1:nested");
    }
}
