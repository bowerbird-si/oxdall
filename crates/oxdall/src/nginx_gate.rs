//! LinuxServer nginx access-control detection. Run this before opening a listener.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use crate::{OxdallError, Result};

mod htpasswd;
pub use htpasswd::HtpasswdStore;
pub(crate) use htpasswd::verify_bcrypt;

/// Native Oxdall treatment of the existing nginx policy.
#[non_exhaustive]
#[derive(Clone)]
pub enum NginxAccessPolicy {
    /// No active inherited HTTP access control was found.
    Open,
    /// Enforce this password file for the entire Oxdall router.
    BasicAuth(HtpasswdStore),
}

const MAX_FILE: u64 = 512 * 1024;
const MAX_FILES: usize = 128;

/// Inspects the LinuxServer volume before binding. Unknown policy is fatal
/// unless the operator explicitly opts out.
///
/// ```no_run
/// let policy = oxdall::nginx_gate::inspect("/config", false)?;
/// # Ok::<(), oxdall::OxdallError>(())
/// ```
pub fn inspect(config_dir: impl AsRef<Path>, allow_unmanaged: bool) -> Result<NginxAccessPolicy> {
    match inspect_inner(config_dir.as_ref()) {
        Err(err) if allow_unmanaged => {
            eprintln!("warning: {err}; continuing with access control delegated to the operator");
            Ok(NginxAccessPolicy::Open)
        }
        result => result,
    }
}

fn inspect_inner(config_dir: &Path) -> Result<NginxAccessPolicy> {
    let dir = config_dir.join("nginx");
    if !present(&dir)? {
        return Ok(NginxAccessPolicy::Open);
    }
    let mut scan = Scan {
        dir: &dir,
        config_dir,
        visited: BTreeSet::new(),
        active: BTreeSet::new(),
        realms: BTreeSet::new(),
        stores: BTreeSet::new(),
        off: false,
        http_listen: false,
        https_listen: false,
    };
    let main = dir.join("nginx.conf");
    if present(&main)? {
        scan.file(&main, 0, Scope::Main, false)?;
    }
    let sites = dir.join("site-confs");
    if present(&sites)? {
        scan.directory(&sites, 0, Scope::Http)?;
    }
    if scan.https_listen && !scan.http_listen {
        return Err(unmanaged(
            &dir,
            "nginx config disables plaintext HTTP; serve behind a reverse proxy or explicitly delegate access control",
        ));
    }
    if scan.realms.is_empty() {
        if present(&dir.join(".htpasswd"))? || present(&config_dir.join(".htpasswd"))? {
            eprintln!("info: an nginx .htpasswd exists without active auth_basic");
        }
        return Ok(NginxAccessPolicy::Open);
    }
    if scan.realms.len() != 1 || scan.stores.len() != 1 || scan.off {
        return Err(unmanaged(
            &dir,
            "auth_basic settings conflict or no unique static password file is configured",
        ));
    }
    let store = scan
        .stores
        .first()
        .ok_or_else(|| unmanaged(&dir, "auth_basic_user_file is missing"))?;
    Ok(NginxAccessPolicy::BasicAuth(HtpasswdStore::parse(
        &read(store)?,
        store,
    )?))
}

fn unmanaged(path: &Path, reason: &'static str) -> OxdallError {
    OxdallError::UnmanagedNginxAccessControl {
        path: path.into(),
        reason,
    }
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(unmanaged(path, "cannot inspect path")),
    }
}

fn read(path: &Path) -> Result<String> {
    let meta = fs::metadata(path).map_err(|_| unmanaged(path, "configured file is not readable"))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(unmanaged(path, "configured target is not a bounded regular file"));
    }
    let mut contents = String::new();
    File::open(path)
        .and_then(|file| file.take(MAX_FILE + 1).read_to_string(&mut contents))
        .map_err(|_| unmanaged(path, "configured file is not readable UTF-8"))?;
    if contents.len() as u64 > MAX_FILE || contents.contains('\0') {
        return Err(unmanaged(path, "invalid config text"));
    }
    Ok(contents)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Main,
    Events,
    Http,
    Server,
    RootLocation,
    PhpLocation,
    Types,
}

struct Scan<'a> {
    dir: &'a Path,
    config_dir: &'a Path,
    visited: BTreeSet<(PathBuf, u8)>,
    active: BTreeSet<PathBuf>,
    realms: BTreeSet<String>,
    stores: BTreeSet<PathBuf>,
    off: bool,
    http_listen: bool,
    https_listen: bool,
}

impl Scan<'_> {
    fn directory(&mut self, path: &Path, depth: u8, scope: Scope) -> Result<()> {
        let entries =
            fs::read_dir(path).map_err(|_| unmanaged(path, "cannot enumerate nginx include directory"))?;
        for entry in entries {
            let path = entry
                .map_err(|_| unmanaged(path, "cannot read include directory entry"))?
                .path();
            if path.extension().is_some_and(|ext| ext == "conf") {
                self.file(&path, depth, scope, false)?;
            }
        }
        Ok(())
    }

    fn file(&mut self, path: &Path, depth: u8, scope: Scope, optional_system: bool) -> Result<()> {
        if depth > 12 || self.visited.len() >= MAX_FILES {
            return Err(unmanaged(path, "too many nested nginx includes"));
        }
        if optional_system && !present(path)? {
            // Fixed nginx image support files may not exist on the new host.
            return Ok(());
        }
        let canonical = path
            .canonicalize()
            .map_err(|_| unmanaged(path, "cannot resolve nginx config file"))?;
        if self.active.contains(&canonical) {
            return Err(unmanaged(path, "recursive nginx include"));
        }
        if !self.visited.insert((canonical.clone(), scope as u8)) {
            return Ok(());
        }
        let text = read(path)?;
        let tokens = tokenize(&text).ok_or_else(|| unmanaged(path, "malformed nginx configuration"))?;
        let mut tokens = tokens.iter().peekable();
        self.active.insert(canonical.clone());
        let result = self.block(path, &mut tokens, scope, depth, false);
        self.active.remove(&canonical);
        result
    }

    fn block<'a>(
        &mut self,
        path: &Path,
        tokens: &mut std::iter::Peekable<impl Iterator<Item = &'a Token>>,
        scope: Scope,
        depth: u8,
        nested: bool,
    ) -> Result<()> {
        if depth > 12 {
            return Err(unmanaged(path, "too many nested nginx blocks"));
        }
        while let Some(token) = tokens.next() {
            let name = match token {
                Token::Word(name) => name.as_str(),
                Token::Close if nested => return Ok(()),
                _ => return Err(unmanaged(path, "unexpected nginx delimiter")),
            };
            let mut args = Vec::new();
            while let Some(Token::Word(arg)) = tokens.peek() {
                args.push(arg.as_str());
                tokens.next();
            }
            match tokens.next() {
                Some(Token::Open) => {
                    let child = match (scope, name, args.as_slice()) {
                        (Scope::Main, "http", []) => Scope::Http,
                        (Scope::Main, "events", []) => Scope::Events,
                        (Scope::Http, "server", []) => Scope::Server,
                        (Scope::Http, "types", []) => Scope::Types,
                        (Scope::Server, "location", ["/"]) => Scope::RootLocation,
                        (Scope::Server, "location", ["~" | "~*", "\\.php$" | "\\.php(/|$)"]) => {
                            Scope::PhpLocation
                        }
                        _ => return Err(unmanaged(path, "custom nginx block or location")),
                    };
                    self.block(path, tokens, child, depth + 1, true)?;
                }
                Some(Token::End) => self.directive(path, scope, depth, name, &args)?,
                _ => return Err(unmanaged(path, "unterminated nginx directive")),
            }
        }
        if nested {
            return Err(unmanaged(path, "unclosed nginx block"));
        }
        Ok(())
    }

    fn directive(&mut self, path: &Path, scope: Scope, depth: u8, name: &str, args: &[&str]) -> Result<()> {
        if args.is_empty() {
            return Err(unmanaged(path, "directive has no arguments"));
        }
        match (scope, name, args) {
            (
                Scope::Http | Scope::Server | Scope::RootLocation | Scope::PhpLocation,
                "auth_basic",
                [realm],
            ) => {
                if *realm == "off" {
                    self.off = true;
                } else if realm.is_empty() || realm.contains('$') {
                    return Err(unmanaged(path, "dynamic or empty auth_basic realm"));
                } else {
                    self.realms.insert((*realm).to_owned());
                }
            }
            (
                Scope::Http | Scope::Server | Scope::RootLocation | Scope::PhpLocation,
                "auth_basic_user_file",
                [file],
            ) => {
                let target = self
                    .resolve(file)
                    .ok_or_else(|| unmanaged(path, "dynamic auth_basic_user_file"))?;
                self.stores.insert(target);
            }
            (_, "include", [target]) => self.include(path, scope, depth + 1, target)?,
            (Scope::Server, "listen", [address, options @ ..]) if stock_listen(address, options) => {
                if matches!(*address, "80" | "[::]:80") {
                    self.http_listen = true;
                } else {
                    self.https_listen = true;
                }
            }
            (
                Scope::Server | Scope::RootLocation | Scope::PhpLocation,
                "try_files",
                [
                    "$uri",
                    "$uri/",
                    "/index.php?$query_string" | "/index.php?$args" | "/index.php",
                ],
            ) => (),
            (_, _, _) if harmless(scope, name) => (),
            _ => return Err(unmanaged(path, "unknown or access-bearing nginx directive")),
        }
        Ok(())
    }

    fn resolve(&self, target: &str) -> Option<PathBuf> {
        let path = Path::new(target);
        if target.is_empty()
            || target.contains(['$', '*', '?', '[', ']', '~'])
            || path.components().any(|c| matches!(c, Component::ParentDir))
        {
            return None;
        }
        Some(if let Ok(local) = path.strip_prefix("/config") {
            self.config_dir.join(local)
        } else if path.is_absolute() {
            path.to_owned()
        } else {
            self.dir.join(path)
        })
    }

    fn include(&mut self, from: &Path, scope: Scope, depth: u8, target: &str) -> Result<()> {
        let local = target.strip_prefix("/config/nginx/").unwrap_or(target);
        match (scope, local) {
            (Scope::Http, "site-confs/*.conf") => self.directory(&self.dir.join("site-confs"), depth, scope),
            (Scope::Http, "/etc/nginx/conf.d/*.conf") | (Scope::Main, "/etc/nginx/modules/*.conf") => {
                // A foreign host's copies are not necessarily those of the old container.
                // If present, scan them and reject unsupported directives rather than ignoring them.
                let dir = Path::new(target.trim_end_matches("/*.conf"));
                if present(dir)? {
                    self.directory(dir, depth, scope)?;
                }
                Ok(())
            }
            (Scope::Server, "ssl.conf" | "proxy.conf") | (Scope::Http, "resolver.conf" | "mime.types") => {
                self.file(&self.dir.join(local), depth, scope, false)
            }
            (Scope::Http, "/etc/nginx/mime.types")
            | (
                Scope::PhpLocation,
                "/etc/nginx/fastcgi_params" | "fastcgi_params" | "/etc/nginx/fastcgi.conf",
            ) => self.file(&Path::new("/etc/nginx").join(local), depth, scope, true),
            _ => Err(unmanaged(from, "custom nginx include")),
        }
    }
}

fn stock_listen(address: &str, options: &[&str]) -> bool {
    let valid_options = options.iter().enumerate().all(|(i, option)| {
        matches!(
            *option,
            "ssl" | "http2" | "default_server" | "deferred" | "reuseport"
        ) && !options[..i].contains(option)
    });
    if !valid_options {
        return false;
    }
    match address {
        "80" | "[::]:80" => !options.contains(&"ssl"),
        "443" | "[::]:443" => options.contains(&"ssl"),
        _ => false,
    }
}

fn harmless(scope: Scope, name: &str) -> bool {
    // Opt in deliberately. In particular proxy_pass, satisfy, limit_except,
    // map, if, auth_request, allow, and deny are never treated as harmless.
    match scope {
        Scope::Main => matches!(
            name,
            "user" | "worker_processes" | "worker_rlimit_nofile" | "pid" | "error_log"
        ),
        Scope::Types => name
            .split_once('/')
            .is_some_and(|(family, subtype)| !family.is_empty() && !subtype.is_empty()),
        Scope::Events => matches!(name, "worker_connections" | "multi_accept" | "use"),
        Scope::Http | Scope::Server | Scope::RootLocation | Scope::PhpLocation => matches!(
            name,
            "server_name"
                | "root"
                | "index"
                | "access_log"
                | "error_log"
                | "log_format"
                | "sendfile"
                | "keepalive_timeout"
                | "tcp_nopush"
                | "tcp_nodelay"
                | "types_hash_max_size"
                | "default_type"
                | "gzip"
                | "gzip_types"
                | "gzip_vary"
                | "client_max_body_size"
                | "client_body_buffer_size"
                | "client_body_timeout"
                | "server_tokens"
                | "resolver"
                | "resolver_timeout"
                | "add_header"
                | "ssl_certificate"
                | "ssl_certificate_key"
                | "ssl_session_timeout"
                | "ssl_session_cache"
                | "ssl_session_tickets"
                | "ssl_protocols"
                | "ssl_ciphers"
                | "ssl_prefer_server_ciphers"
                | "ssl_dhparam"
                | "ssl_ecdh_curve"
                | "ssl_stapling"
                | "ssl_stapling_verify"
                | "ssl_trusted_certificate"
                | "error_page"
                | "proxy_set_header"
                | "proxy_http_version"
                | "proxy_read_timeout"
                | "proxy_send_timeout"
                | "proxy_connect_timeout"
                | "proxy_buffering"
                | "proxy_redirect"
                | "fastcgi_index"
                | "fastcgi_pass"
                | "fastcgi_param"
                | "fastcgi_split_path_info"
                | "fastcgi_read_timeout"
                | "fastcgi_buffers"
                | "fastcgi_buffer_size"
        ),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Open,
    Close,
    End,
}

fn tokenize(text: &str) -> Option<Vec<Token>> {
    let mut chars = text.chars().peekable();
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    while let Some(c) = chars.next() {
        if c == '\\' {
            let escaped = chars.next()?;
            if !matches!(escaped, '\\' | '\'' | '"' | ' ' | '\t' | '#' | ';' | '{' | '}') {
                word.push('\\');
            }
            word.push(escaped);
            started = true;
        } else if let Some(delimiter) = quote {
            if c == delimiter {
                quote = None;
            } else {
                word.push(c);
            }
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
            started = true;
        } else if c == '{' && word.ends_with('$') {
            word.push(c);
            loop {
                let c = chars.next()?;
                word.push(c);
                if c == '}' {
                    break;
                }
            }
        } else if c.is_ascii_whitespace() || (c == '#' && !started) || matches!(c, '{' | '}' | ';') {
            if started {
                tokens.push(Token::Word(std::mem::take(&mut word)));
                started = false;
            }
            match c {
                '{' => tokens.push(Token::Open),
                '}' => tokens.push(Token::Close),
                ';' => tokens.push(Token::End),
                '#' => {
                    for c in chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                _ => (),
            }
        } else {
            word.push(c);
            started = true;
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        tokens.push(Token::Word(word));
    }
    Some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stock_wildcard_listeners_and_front_controller_fallbacks() {
        let volume = tempfile::tempdir().unwrap();
        let dir = volume.path().join("nginx/site-confs");
        std::fs::create_dir_all(&dir).unwrap();
        let site = dir.join("default.conf");
        for (directive, allowed) in [
            ("listen 80 default_server deferred;", true),
            ("listen 80; listen [::]:443 ssl http2 reuseport;", true),
            ("listen [::]:443 ssl http2 reuseport;", false),
            ("listen 127.0.0.1:80;", false),
            ("listen [::1]:443 ssl;", false),
            ("listen 192.0.2.1:80;", false),
            ("listen 8080;", false),
            ("listen unix:/tmp/nginx.sock;", false),
            ("listen 443 proxy_protocol;", false),
            (
                "location / { try_files $uri $uri/ /index.php?$query_string; }",
                true,
            ),
            ("location / { try_files $uri $uri/ /index.php?$args; }", true),
            ("location / { try_files $uri $uri/ /index.php; }", true),
            ("location / { try_files $uri =403; }", false),
            ("location / { try_files $uri $uri/ =404; }", false),
        ] {
            std::fs::write(&site, format!("server {{ {directive} }}")).unwrap();
            assert_eq!(inspect(volume.path(), false).is_ok(), allowed, "{directive}");
        }
    }

    #[test]
    fn nginx_stock_and_unreferenced_htpasswd() {
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(
            inspect(d.path(), false).unwrap(),
            NginxAccessPolicy::Open
        ));
        let sites = d.path().join("nginx/site-confs");
        fs::create_dir_all(&sites).unwrap();
        fs::write(
            sites.join("default.conf"),
            r#"
          server {
            listen 80; root /app/www/public;
            # auth_basic "disabled example";
            location / { try_files $uri $uri/ /index.php?$query_string; }
            location ~ \.php$ { fastcgi_pass 127.0.0.1:9000; }
          }
        "#,
        )
        .unwrap();
        assert!(matches!(
            inspect(d.path(), false).unwrap(),
            NginxAccessPolicy::Open
        ));
        fs::write(
            d.path().join("nginx/.htpasswd"),
            "orphan:even-an-unreadable-format",
        )
        .unwrap();
        assert!(matches!(
            inspect(d.path(), false).unwrap(),
            NginxAccessPolicy::Open
        ));
    }

    #[test]
    fn nginx_detects_auth_in_an_included_file() {
        let d = tempfile::tempdir().unwrap();
        let sites = d.path().join("nginx/site-confs");
        fs::create_dir_all(&sites).unwrap();
        fs::write(
            sites.join("default.conf"),
            "server { include /config/nginx/ssl.conf; }",
        )
        .unwrap();
        fs::write(
            d.path().join("nginx/ssl.conf"),
            r#"auth_basic "Saved # realm"; auth_basic_user_file "/config/nginx/.htpasswd";"#,
        )
        .unwrap();
        let bcrypt = bcrypt::hash_with_salt("fixture-password", 4, [7; 16])
            .unwrap()
            .format_for_version(bcrypt::Version::TwoY);
        fs::write(d.path().join("nginx/.htpasswd"), format!(
            "sha:{{SHA}}+TEPeFoRJV8JdfOsnlz+4wcIEO4=\napr1:$apr1$hfT7jp2q$qJpThmDRTOmyPlkISvJBJ0\nbcrypt:{bcrypt}\n"
        )).unwrap();
        let NginxAccessPolicy::BasicAuth(store) = inspect(d.path(), false).unwrap() else {
            panic!("expected auth policy")
        };
        for user in ["sha", "apr1", "bcrypt"] {
            assert!(store.verify(user, b"fixture-password"));
            assert!(!store.verify(user, b"wrong"));
        }
        assert!(!store.verify("missing", b"fixture-password"));
    }

    #[test]
    fn nginx_unknown_policy_fails_closed() {
        let d = tempfile::tempdir().unwrap();
        let sites = d.path().join("nginx/site-confs");
        fs::create_dir_all(&sites).unwrap();
        for rule in [
            "auth_request /validate;",
            "allow 127.0.0.1; deny all;",
            "include /config/nginx/custom.conf;",
            "location = /admin { auth_basic \"Private\"; }",
            "auth_basic 'Private';",
            "auth_basic_user_file $file; auth_basic \"Private\";",
            "auth_basic \"unterminated",
            "satisfy any;",
            "include ;",
            "listen 443 ssl default_server;",
            "listen [::]:443 ssl;",
            "listen 80 ssl;",
            "listen 443;",
        ] {
            fs::write(sites.join("default.conf"), format!("server {{ {rule} }}")).unwrap();
            assert!(
                matches!(
                    inspect(d.path(), false),
                    Err(OxdallError::UnmanagedNginxAccessControl { .. })
                ),
                "{rule}"
            );
        }
        assert!(matches!(
            inspect(d.path(), true).unwrap(),
            NginxAccessPolicy::Open
        ));
    }
}
