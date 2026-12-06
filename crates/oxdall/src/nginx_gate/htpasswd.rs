use std::{collections::BTreeMap, path::Path, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use md5::{Digest as _, Md5};
use sha1::Sha1;
use subtle::ConstantTimeEq as _;

use super::unmanaged;
use crate::Result;

enum Hash {
    Bcrypt(String),
    Apr1 { salt: String, checksum: String },
    Sha([u8; 20]),
}

/// An immutable nginx htpasswd file shared by the authentication middleware.
/// Neither hashes nor supplied passwords are logged.
///
/// Load it through [`super::inspect`] rather than reading a PHP user database.
#[derive(Clone)]
pub struct HtpasswdStore(Arc<BTreeMap<String, Hash>>);

impl HtpasswdStore {
    pub(super) fn parse(text: &str, path: &Path) -> Result<Self> {
        let invalid = || unmanaged(path, "malformed or unsupported htpasswd entry");
        let mut entries = BTreeMap::new();
        for line in text.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.splitn(3, ':');
            let name = fields
                .next()
                .filter(|name| !name.is_empty())
                .ok_or_else(invalid)?;
            let raw = fields.next().ok_or_else(invalid)?;
            let hash = if let Some(sha) = raw.strip_prefix("{SHA}") {
                Hash::Sha(
                    STANDARD
                        .decode(sha)
                        .ok()
                        .and_then(|hash| hash.try_into().ok())
                        .ok_or_else(invalid)?,
                )
            } else if let Some(apr) = raw.strip_prefix("$apr1$") {
                let (salt, checksum) = apr.split_once('$').ok_or_else(invalid)?;
                if salt.is_empty()
                    || salt.len() > 8
                    || checksum.len() != 22
                    || !salt
                        .bytes()
                        .chain(checksum.bytes())
                        .all(|b| APR_ALPHABET.contains(&b))
                {
                    return Err(invalid());
                }
                Hash::Apr1 {
                    salt: salt.into(),
                    checksum: checksum.into(),
                }
            } else if bcrypt_hash(raw) {
                Hash::Bcrypt(raw.into())
            } else {
                return Err(invalid());
            };
            if entries.insert(name.into(), hash).is_some() {
                return Err(invalid());
            }
        }
        Ok(Self(Arc::new(entries)))
    }

    /// Verifies an HTTP Basic password against a recognized Apache hash.
    /// Use a blocking worker for the deliberately slow bcrypt algorithm.
    pub fn verify(&self, username: &str, password: &[u8]) -> bool {
        if password.len() > 1024 {
            return false;
        }
        match self.0.get(username) {
            Some(Hash::Bcrypt(hash)) => verify_bcrypt(password, hash),
            Some(Hash::Apr1 { salt, checksum }) => bool::from(
                apr1(password, salt.as_bytes())
                    .as_slice()
                    .ct_eq(checksum.as_bytes()),
            ),
            Some(Hash::Sha(hash)) => bool::from(Sha1::digest(password).as_slice().ct_eq(hash)),
            None => false,
        }
    }
}

fn bcrypt_hash(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 60 || !matches!(bytes.get(..4), Some(b"$2a$" | b"$2b$" | b"$2y$")) {
        return false;
    }
    // Authentication endpoints must not perform unbounded attacker-triggered
    // work for mistakenly configured hashes with impractical cost factors.
    raw.get(4..6)
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|cost| (4..=16).contains(&cost))
        && bytes[6] == b'$'
        && bytes[7..].iter().all(|b| APR_ALPHABET.contains(b))
}

pub(crate) fn verify_bcrypt(password: &[u8], hash: &str) -> bool {
    password.len() <= 72 && bcrypt_hash(hash) && bcrypt::verify(password, hash).unwrap_or(false)
}

const APR_ALPHABET: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn apr1(password: &[u8], salt: &[u8]) -> [u8; 22] {
    let mut context = Md5::new();
    context.update(password);
    context.update(b"$apr1$");
    context.update(salt);
    let alternate = Md5::new()
        .chain_update(password)
        .chain_update(salt)
        .chain_update(password)
        .finalize();
    let mut remaining = password.len();
    while remaining > 0 {
        let n = remaining.min(alternate.len());
        context.update(&alternate[..n]);
        remaining -= n;
    }
    let mut bits = password.len();
    while bits != 0 {
        context.update(if bits & 1 == 1 { &[0] } else { &password[..1] });
        bits >>= 1;
    }
    let mut digest = context.finalize();
    for round in 0..1000 {
        let mut context = Md5::new();
        if round & 1 == 1 {
            context.update(password);
        } else {
            context.update(digest);
        }
        if round % 3 != 0 {
            context.update(salt);
        }
        if round % 7 != 0 {
            context.update(password);
        }
        if round & 1 == 1 {
            context.update(digest);
        } else {
            context.update(password);
        }
        digest = context.finalize();
    }
    let mut out = [0; 22];
    for (chunk, (a, b, c)) in out.as_chunks_mut::<4>().0.iter_mut().zip([
        (0, 6, 12),
        (1, 7, 13),
        (2, 8, 14),
        (3, 9, 15),
        (4, 10, 5),
    ]) {
        encode(
            chunk,
            (u32::from(digest[a]) << 16) | (u32::from(digest[b]) << 8) | u32::from(digest[c]),
        );
    }
    encode(&mut out[20..], u32::from(digest[11]));
    out
}

fn encode(chunk: &mut [u8], mut word: u32) {
    for byte in chunk {
        *byte = APR_ALPHABET[(word & 63) as usize];
        word >>= 6;
    }
}
