use std::{
    io::{Read, Write},
    path::{Component, Path},
};

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use uuid::Uuid;

pub(crate) mod fetch;
pub(crate) mod geometric_bg;
pub(crate) mod svg_sanitizer;

pub(crate) use geometric_bg::GeometricBgConfig;

pub(crate) const MAX_IMAGE: usize = 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum Bucket {
    Icons,
    Avatars,
    Backgrounds,
}

impl Bucket {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "icons" | "supportedapps" => Some(Self::Icons),
            "avatars" => Some(Self::Avatars),
            "backgrounds" => Some(Self::Backgrounds),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Icons => "icons",
            Self::Avatars => "avatars",
            Self::Backgrounds => "backgrounds",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum MediaError {
    #[error("unsupported or oversized image")]
    Invalid,
    #[error("image is unavailable")]
    Io(#[from] std::io::Error),
}

fn bounded_image(
    bucket: Bucket,
    bytes: Vec<u8>,
    allow_svg: bool,
) -> Result<(&'static str, &'static str, Vec<u8>), MediaError> {
    if bytes.len() > MAX_IMAGE {
        return Err(MediaError::Invalid);
    }
    let kind = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("png", "image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        ("jpg", "image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("gif", "image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        ("webp", "image/webp")
    } else if allow_svg && matches!(bucket, Bucket::Icons) {
        return svg(bytes);
    } else {
        return Err(MediaError::Invalid);
    };
    Ok((kind.0, kind.1, bytes))
}

fn svg(bytes: Vec<u8>) -> Result<(&'static str, &'static str, Vec<u8>), MediaError> {
    let config = svg_sanitizer::SvgSanitizerConfig::default();
    let sanitized = svg_sanitizer::sanitize_svg(&bytes, &config).map_err(|_| MediaError::Invalid)?;
    Ok(("svg", "image/svg+xml", sanitized.into_bytes()))
}

fn directory(www: &Path, bucket: Bucket, create: bool) -> Result<Dir, MediaError> {
    if create {
        std::fs::create_dir_all(www)?;
    }
    let www = Dir::open_ambient_dir(www, ambient_authority())?;
    if create {
        match www.create_dir(bucket.name()) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    if www.canonicalize(bucket.name())? != Path::new(bucket.name()) {
        return Err(MediaError::Invalid);
    }
    Ok(www.open_dir(bucket.name())?)
}

pub(crate) fn remote_image(bytes: Vec<u8>) -> Result<(&'static str, Vec<u8>), MediaError> {
    let (_, mime, safe) = bounded_image(Bucket::Icons, bytes, true)?;
    Ok((mime, safe))
}

pub(crate) fn save(www: &Path, bucket: Bucket, bytes: Vec<u8>) -> Result<String, MediaError> {
    let (ext, _, image) = bounded_image(bucket, bytes, true)?;
    let dir = directory(www, bucket, true)?;
    let name = format!("{}.{ext}", Uuid::new_v4());
    let mut file = dir.open_with(&name, OpenOptions::new().write(true).create_new(true))?;
    file.write_all(&image)?;
    Ok(format!("{}/{name}", bucket.name()))
}

pub(crate) fn serve(www: &Path, bucket: Bucket, raw: &str) -> Result<(&'static str, Vec<u8>), MediaError> {
    let path = Path::new(raw);
    if raw.contains(['\\', '\0'])
        || raw.split('/').any(|p| p.is_empty() || matches!(p, "." | ".."))
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(MediaError::Invalid);
    }
    let dir = directory(www, bucket, false)?;
    let real_path = dir.canonicalize(path)?;
    if !dir.metadata(&real_path)?.is_file() {
        return Err(MediaError::Invalid);
    }
    let mut bytes = Vec::new();
    dir.open(&real_path)?
        .take((MAX_IMAGE + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_IMAGE {
        return Err(MediaError::Invalid);
    }
    let is_svg = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    };
    let (_, mime, bytes) = if is_svg(path) || is_svg(&real_path) {
        svg(bytes)?
    } else {
        bounded_image(bucket, bytes, false)?
    };
    Ok((mime, bytes))
}
