//! Rust port of linuxserver/heimdall: rust port of linuxserver/Heimdall, the self-hosted application dashboard. Community package, not affiliated with Laravel.
//!
//! Upstream: <https://packagist.org/packages/linuxserver/heimdall>
//!
//! ```
//! assert_eq!(oxdall::version(), env!("CARGO_PKG_VERSION"));
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// The version of this crate.
///
/// ```
/// assert!(!oxdall::version().is_empty());
/// ```
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
    }
}
