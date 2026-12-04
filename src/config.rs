//! Process configuration, resolved once at boot from environment variables.
//!
//! Source of truth for the variable list: `docs/spec.md §5` and `.env.example`.
//! Everything is fail-fast: a missing or malformed value aborts the process
//! before the database or the listener is touched, and the error names the
//! offending variable (HYP-305 AC-2). Values are never echoed — a secret that
//! ends up in stderr ends up in `docker logs`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use zeroize::Zeroize;

/// Exact length required for the AEAD master key (`docs/spec.md §6.1`).
pub const MASTER_KEY_LEN: usize = 32;

/// Default listen address (`docs/spec.md §5`).
pub const DEFAULT_BIND: &str = "0.0.0.0:8080";

/// Environment variable names, shared by the loader, the error messages and the
/// tests so a rename cannot drift.
pub mod var {
    pub const MASTER_KEY: &str = "ROUTER_MASTER_KEY";
    pub const DB_PATH: &str = "ROUTER_DB_PATH";
    pub const BIND: &str = "ROUTER_BIND";
    pub const BOOTSTRAP_ADMIN_EMAIL: &str = "ROUTER_BOOTSTRAP_ADMIN_EMAIL";
    pub const BOOTSTRAP_ADMIN_PASSWORD: &str = "ROUTER_BOOTSTRAP_ADMIN_PASSWORD";
    pub const SESSION_TTL_HOURS: &str = "ROUTER_SESSION_TTL_HOURS";
    pub const UPSTREAM_TIMEOUT_SECS: &str = "ROUTER_UPSTREAM_TIMEOUT_SECS";
    pub const USAGE_FLUSH_MS: &str = "ROUTER_USAGE_FLUSH_MS";
    pub const MAX_ATTEMPTS: &str = "ROUTER_MAX_ATTEMPTS";
    pub const RETRY_DEADLINE_MS: &str = "ROUTER_RETRY_DEADLINE_MS";
    pub const COOKIE_SECURE: &str = "ROUTER_COOKIE_SECURE";
    pub const ALLOW_INSECURE_UPSTREAM: &str = "ROUTER_ALLOW_INSECURE_UPSTREAM";
    pub const LOG_FORMAT: &str = "LOG_FORMAT";
    pub const RUST_LOG: &str = "RUST_LOG";
}

/// Configuration failures. Every variant names the variable; none carries a
/// secret value.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("missing required environment variable `{var}`{hint}")]
    Missing {
        var: &'static str,
        hint: &'static str,
    },
    #[error(
        "environment variable `{var}` must decode to exactly {expected} bytes, got {actual} bytes"
    )]
    BadKeyLength {
        var: &'static str,
        expected: usize,
        actual: usize,
    },
    #[error("environment variable `{var}` is not a valid {format} value")]
    BadFormat {
        var: &'static str,
        format: &'static str,
    },
    #[error("environment variable `{var}` must be between {min} and {max}, got {actual}")]
    OutOfRange {
        var: &'static str,
        min: u64,
        max: u64,
        actual: u64,
    },
    #[error("environment variable `{var}` must not be empty")]
    Empty { var: &'static str },
}

/// The AES-256-GCM master key for upstream secrets at rest.
///
/// `Debug` prints `<redacted>`, `Drop` zeroises the bytes, and there is no
/// `Display`/`Serialize` impl, so the key cannot leak through a log line, an
/// error or the dashboard by accident.
pub struct MasterKey([u8; MASTER_KEY_LEN]);

impl MasterKey {
    /// Wrap exactly 32 bytes.
    pub fn new(bytes: [u8; MASTER_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Parse the operator-facing forms (`docs/spec.md §5`): base64 of 32 bytes,
    /// or 64 hex characters.
    ///
    /// Deliberately **strict** — a bare 32-character string is not accepted as
    /// raw key material (CTO review, HYP-305): arbitrary text would otherwise
    /// become a low-entropy key, and the spec lists exactly two accepted forms.
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ConfigError::Empty {
                var: var::MASTER_KEY,
            });
        }

        let bad_len = |actual: usize| ConfigError::BadKeyLength {
            var: var::MASTER_KEY,
            expected: MASTER_KEY_LEN,
            actual,
        };

        let decoded: Vec<u8> =
            if raw.len() == MASTER_KEY_LEN * 2 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
                // 64 hex chars -> 32 bytes.
                decode_hex(raw).ok_or(ConfigError::BadFormat {
                    var: var::MASTER_KEY,
                    format: "hex",
                })?
            } else {
                // base64 is the other documented form. Anything else is a config
                // error naming the variable — never silently used as raw bytes.
                match base64::engine::general_purpose::STANDARD.decode(raw) {
                    Ok(decoded) => decoded,
                    Err(_) => {
                        return Err(ConfigError::BadFormat {
                            var: var::MASTER_KEY,
                            format: "base64 (32 bytes) or 64 hex characters",
                        })
                    }
                }
            };

        if decoded.len() != MASTER_KEY_LEN {
            return Err(bad_len(decoded.len()));
        }
        let mut bytes = [0u8; MASTER_KEY_LEN];
        bytes.copy_from_slice(&decoded);
        Ok(Self(bytes))
    }

    /// Borrow the key material.
    pub fn as_bytes(&self) -> &[u8; MASTER_KEY_LEN] {
        &self.0
    }

    /// Whether the key holds usable (non-zero) material. A zero key would make
    /// every ciphertext guessable, so `/readyz` treats it as "not loaded".
    pub fn is_usable(&self) -> bool {
        self.0.iter().any(|b| *b != 0)
    }
}

impl Clone for MasterKey {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(<redacted>)")
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()
}

/// Structured log rendering (`LOG_FORMAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Text,
}

impl LogFormat {
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "text" | "pretty" | "human" => Ok(Self::Text),
            _ => Err(ConfigError::BadFormat {
                var: var::LOG_FORMAT,
                format: "json|text",
            }),
        }
    }
}

/// Read-only view of the environment, so the loader is testable without
/// mutating the real process environment.
pub trait EnvSource {
    fn get(&self, var: &str) -> Option<String>;
}

impl EnvSource for std::collections::HashMap<String, String> {
    fn get(&self, var: &str) -> Option<String> {
        std::collections::HashMap::get(self, var).cloned()
    }
}

/// The real process environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn get(&self, var: &str) -> Option<String> {
        std::env::var(var).ok()
    }
}

/// Fully resolved configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub master_key: MasterKey,
    pub db_path: PathBuf,
    pub bind: String,
    /// One-time owner bootstrap, only used while `admin_user` is empty (T2).
    pub bootstrap_admin_email: Option<String>,
    pub bootstrap_admin_password: Option<String>,
    pub session_ttl: Duration,
    pub upstream_timeout: Duration,
    pub usage_flush: Duration,
    /// Attempt cap for one client request (`ROUTER_MAX_ATTEMPTS`,
    /// `docs/routing.md §10`). `1` disables every retry, restoring the
    /// pre-routing behaviour exactly.
    pub max_attempts: i64,
    /// Wall-clock budget for the whole attempt chain, measured from the arrival of
    /// the request (`ROUTER_RETRY_DEADLINE_MS`).
    pub retry_deadline: Duration,
    pub cookie_secure: bool,
    /// Permit `http://` upstreams. Tests and local wiremock need this; it is off
    /// by default so a real deployment cannot silently send keys in clear.
    pub allow_insecure_upstream: bool,
    pub log_format: LogFormat,
    pub rust_log: String,
}

impl Config {
    /// Load from the real environment (used by `main`).
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::load(&ProcessEnv)
    }

    /// Load from any [`EnvSource`] (used by tests).
    pub fn load(env: &impl EnvSource) -> Result<Self, ConfigError> {
        let master_key = match env.get(var::MASTER_KEY) {
            Some(raw) => MasterKey::parse(&raw)?,
            None => return Err(ConfigError::Missing {
                var: var::MASTER_KEY,
                hint:
                    " (32 bytes as base64 or 64 hex chars; generate with `openssl rand -base64 32`)",
            }),
        };

        let db_path = match env.get(var::DB_PATH) {
            Some(raw) if !raw.trim().is_empty() => PathBuf::from(raw.trim()),
            _ => {
                return Err(ConfigError::Missing {
                    var: var::DB_PATH,
                    hint: " (path to the SQLite file, e.g. /data/router.db)",
                })
            }
        };

        let bind = match env.get(var::BIND) {
            Some(raw) if !raw.trim().is_empty() => {
                let raw = raw.trim().to_string();
                // Fail-fast on a malformed listen address instead of dying later
                // inside `TcpListener::bind`, where the operator sees a runtime
                // error instead of a config error naming the variable.
                raw.parse::<std::net::SocketAddr>()
                    .map_err(|_| ConfigError::BadFormat {
                        var: var::BIND,
                        format: "socket address (host:port)",
                    })?;
                raw
            }
            _ => DEFAULT_BIND.to_string(),
        };

        let bootstrap_admin_email = non_empty(env.get(var::BOOTSTRAP_ADMIN_EMAIL));
        let bootstrap_admin_password = non_empty(env.get(var::BOOTSTRAP_ADMIN_PASSWORD));

        let log_format = match env.get(var::LOG_FORMAT) {
            Some(raw) => LogFormat::parse(&raw)?,
            None => LogFormat::Text,
        };

        Ok(Self {
            master_key,
            db_path,
            bind,
            bootstrap_admin_email,
            bootstrap_admin_password,
            session_ttl: Duration::from_secs(3600 * num(env, var::SESSION_TTL_HOURS, 12, 1, 720)?),
            upstream_timeout: Duration::from_secs(num(
                env,
                var::UPSTREAM_TIMEOUT_SECS,
                600,
                1,
                86_400,
            )?),
            usage_flush: Duration::from_millis(num(env, var::USAGE_FLUSH_MS, 250, 1, 60_000)?),
            // The DDL checks `usage_log.attempt_count BETWEEN 1 AND 20`, so the cap
            // is bounded there: a bigger value could never be recorded.
            max_attempts: i64::try_from(num(env, var::MAX_ATTEMPTS, 5, 1, 20)?).unwrap_or(5),
            retry_deadline: Duration::from_millis(num(
                env,
                var::RETRY_DEADLINE_MS,
                60_000,
                1,
                600_000,
            )?),
            cookie_secure: flag(env, var::COOKIE_SECURE, false)?,
            allow_insecure_upstream: flag(env, var::ALLOW_INSECURE_UPSTREAM, false)?,
            log_format,
            rust_log: match env.get(var::RUST_LOG) {
                Some(raw) if !raw.trim().is_empty() => raw.trim().to_string(),
                _ => "info".to_string(),
            },
        })
    }

    /// Parent directory of the SQLite file (created if missing at boot).
    pub fn db_dir(&self) -> Option<&Path> {
        self.db_path.parent().filter(|p| !p.as_os_str().is_empty())
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// Optional non-negative integer with an inclusive range.
fn num(
    env: &impl EnvSource,
    name: &'static str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, ConfigError> {
    let parsed = match env.get(name) {
        Some(raw) if !raw.trim().is_empty() => {
            raw.trim()
                .parse::<u64>()
                .map_err(|_| ConfigError::BadFormat {
                    var: name,
                    format: "unsigned integer",
                })?
        }
        _ => return Ok(default),
    };
    if parsed < min || parsed > max {
        return Err(ConfigError::OutOfRange {
            var: name,
            min,
            max,
            actual: parsed,
        });
    }
    Ok(parsed)
}

/// Optional boolean flags: `1`/`0`, `true`/`false`.
fn flag(env: &impl EnvSource, name: &'static str, default: bool) -> Result<bool, ConfigError> {
    match env.get(name) {
        Some(raw) if !raw.trim().is_empty() => match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(ConfigError::BadFormat {
                var: name,
                format: "boolean (1/0, true/false)",
            }),
        },
        _ => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// The 32-byte key material used by most tests, base64-encoded.
    const B64: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
    /// The same key material as raw text: `MML` is right, but it is NOT one of the
    /// two documented forms, so it must be rejected.
    const RAW_TEXT: &str = "0123456789abcdef0123456789abcdef";
    /// 64 hex chars = 32 bytes.
    const HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    fn base() -> Vec<(&'static str, &'static str)> {
        vec![(var::MASTER_KEY, B64), (var::DB_PATH, "/data/router.db")]
    }

    #[test]
    fn defaults_match_the_spec_table() {
        let cfg = Config::load(&env(&base())).expect("valid config");
        assert_eq!(cfg.bind, DEFAULT_BIND);
        assert_eq!(cfg.log_format, LogFormat::Text);
        assert_eq!(cfg.session_ttl, Duration::from_secs(12 * 3600));
        assert_eq!(cfg.upstream_timeout, Duration::from_secs(600));
        assert_eq!(cfg.usage_flush, Duration::from_millis(250));
        assert!(!cfg.cookie_secure, "secure cookie only when opted in");
        assert!(!cfg.allow_insecure_upstream, "https required by default");
        assert_eq!(cfg.db_path, PathBuf::from("/data/router.db"));
        assert!(cfg.bootstrap_admin_email.is_none());
    }

    #[test]
    fn accepts_base64_and_hex_master_keys() {
        for key in [B64, HEX] {
            let cfg = Config::load(&env(&[(var::MASTER_KEY, key), (var::DB_PATH, "/d/r.db")]))
                .expect("documented master key form accepted");
            assert_eq!(cfg.master_key.as_bytes().len(), MASTER_KEY_LEN);
            assert!(cfg.master_key.is_usable());
        }
        let hex_cfg =
            Config::load(&env(&[(var::MASTER_KEY, HEX), (var::DB_PATH, "/d/r.db")])).unwrap();
        assert_eq!(&hex_cfg.master_key.as_bytes()[..4], &[0, 1, 2, 3]);
        assert_eq!(HEX.len(), 64, "spec documents 64 hex chars");
    }

    #[test]
    fn raw_32_char_text_is_not_accepted_as_a_master_key() {
        // CTO review HYP-305: only base64 or 64 hex chars (spec §5). Text of the
        // right length must not silently become a low-entropy key.
        assert_eq!(RAW_TEXT.len(), MASTER_KEY_LEN, "this test is about length");
        let err = Config::load(&env(&[
            (var::MASTER_KEY, RAW_TEXT),
            (var::DB_PATH, "/d/r.db"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("ROUTER_MASTER_KEY"), "{err}");

        // The same failure must reach the process exit code, not just the parser.
        for key in ["AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHH", RAW_TEXT] {
            assert!(MasterKey::parse(key).is_err(), "{key} must be rejected");
        }
    }

    #[test]
    fn missing_master_key_names_the_variable() {
        let err = Config::load(&env(&[(var::DB_PATH, "/data/router.db")])).unwrap_err();
        match &err {
            ConfigError::Missing { var, .. } => assert_eq!(*var, "ROUTER_MASTER_KEY"),
            other => panic!("unexpected: {other}"),
        }
        assert!(err.to_string().contains("ROUTER_MASTER_KEY"));
    }

    #[test]
    fn wrong_master_key_length_is_rejected_and_names_the_variable() {
        for short in ["", "tooshort", "0123456789abcdef0123456789abcde"] {
            let err = Config::load(&env(&[(var::MASTER_KEY, short), (var::DB_PATH, "/d/r.db")]))
                .unwrap_err();
            assert!(err.to_string().contains("ROUTER_MASTER_KEY"), "{err}");
        }

        // Well-formed base64 that decodes to the wrong number of bytes: the
        // length check must fire (not just the "not base64" path).
        for (key, wrong_len) in [
            ("YWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYQ==", 31usize), // b64 of 31 B
            ("YWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFh", 33usize), // b64 of 33 B
        ] {
            let err = Config::load(&env(&[(var::MASTER_KEY, key), (var::DB_PATH, "/d/r.db")]))
                .unwrap_err();
            assert_eq!(
                err,
                ConfigError::BadKeyLength {
                    var: "ROUTER_MASTER_KEY",
                    expected: 32,
                    actual: wrong_len
                }
            );
        }

        // Not base64 at all: rejected as a format error naming the variable.
        for key in ["a".repeat(31), "a".repeat(33), "not base64!!".to_string()] {
            let err = Config::load(&env(&[(var::MASTER_KEY, &key), (var::DB_PATH, "/d/r.db")]))
                .unwrap_err();
            assert_eq!(
                err,
                ConfigError::BadFormat {
                    var: "ROUTER_MASTER_KEY",
                    format: "base64 (32 bytes) or 64 hex characters"
                }
            );
        }

        // 64 non-hex chars decode as base64 to 48 bytes: right length, wrong size.
        let b64_48 = "z".repeat(64);
        let err = Config::load(&env(&[
            (var::MASTER_KEY, &b64_48),
            (var::DB_PATH, "/d/r.db"),
        ]))
        .unwrap_err();
        assert_eq!(
            err,
            ConfigError::BadKeyLength {
                var: "ROUTER_MASTER_KEY",
                expected: 32,
                actual: 48
            }
        );
    }

    #[test]
    fn missing_or_blank_db_path_names_the_variable() {
        for value in [None, Some("   ")] {
            let mut map = env(&[(var::MASTER_KEY, B64)]);
            if let Some(v) = value {
                map.insert(var::DB_PATH.to_string(), v.to_string());
            }
            let err = Config::load(&map).unwrap_err();
            assert!(err.to_string().contains("ROUTER_DB_PATH"), "{err}");
        }
    }

    #[test]
    fn rejects_bad_scalars() {
        let mut bad_log = env(&base());
        bad_log.insert(var::LOG_FORMAT.into(), "yaml".into());
        assert_eq!(
            Config::load(&bad_log).unwrap_err(),
            ConfigError::BadFormat {
                var: "LOG_FORMAT",
                format: "json|text"
            }
        );

        let mut bad_ttl = env(&base());
        bad_ttl.insert(var::SESSION_TTL_HOURS.into(), "0".into());
        assert!(matches!(
            Config::load(&bad_ttl).unwrap_err(),
            ConfigError::OutOfRange {
                var: "ROUTER_SESSION_TTL_HOURS",
                ..
            }
        ));

        let mut bad_timeout = env(&base());
        bad_timeout.insert(var::UPSTREAM_TIMEOUT_SECS.into(), "soon".into());
        assert!(matches!(
            Config::load(&bad_timeout).unwrap_err(),
            ConfigError::BadFormat {
                var: "ROUTER_UPSTREAM_TIMEOUT_SECS",
                ..
            }
        ));

        let mut bad_flag = env(&base());
        bad_flag.insert(var::COOKIE_SECURE.into(), "maybe".into());
        assert!(matches!(
            Config::load(&bad_flag).unwrap_err(),
            ConfigError::BadFormat {
                var: "ROUTER_COOKIE_SECURE",
                ..
            }
        ));
    }

    #[test]
    fn boolean_flags_accept_the_usual_spellings() {
        for raw in ["1", "true", "TRUE", "yes", "on"] {
            let mut map = env(&base());
            map.insert(var::COOKIE_SECURE.into(), raw.into());
            assert!(Config::load(&map).unwrap().cookie_secure, "{raw}");
        }
        for raw in ["0", "false", "no", "off"] {
            let mut map = env(&base());
            map.insert(var::COOKIE_SECURE.into(), raw.into());
            assert!(!Config::load(&map).unwrap().cookie_secure, "{raw}");
        }
    }

    #[test]
    fn bootstrap_admin_is_optional_and_trimmed_empty_is_none() {
        let mut map = env(&base());
        map.insert(
            var::BOOTSTRAP_ADMIN_EMAIL.into(),
            "owner@example.com".into(),
        );
        map.insert(var::BOOTSTRAP_ADMIN_PASSWORD.into(), "   ".into());
        let cfg = Config::load(&map).unwrap();
        assert_eq!(
            cfg.bootstrap_admin_email.as_deref(),
            Some("owner@example.com")
        );
        assert!(cfg.bootstrap_admin_password.is_none());
    }

    #[test]
    fn master_key_never_leaks_through_debug() {
        let cfg = Config::load(&env(&base())).unwrap();
        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
        assert!(
            !rendered.contains("0123456789abcdef"),
            "key bytes must never be formatted"
        );
        assert!(
            !rendered.contains(B64),
            "encoded key must never be formatted"
        );
        assert!(!format!("{:?}", cfg.master_key).contains("MDEy"));
    }

    #[test]
    fn zeroed_master_key_is_not_usable() {
        assert!(!MasterKey::new([0u8; 32]).is_usable());
        assert!(MasterKey::new([1u8; 32]).is_usable());
    }
}
