//! Cryptography primitives (`docs/spec.md §6.1`, `§6.2`).
//!
//! * [`seal`] / [`open`] — AES-256-GCM envelope for upstream provider secrets at
//!   rest. Text format `v1:<base64(nonce12 ‖ ciphertext ‖ tag16)>`; AAD is
//!   `<provider_uid>|<field>` built by [`aad`]. A fresh random 12-byte nonce per
//!   seal and an authenticated AAD mean a ciphertext lifted from one row (or one
//!   column) cannot be replayed into another.
//! * [`hash_secret`] / [`verify_secret`] — argon2id PHC hashing for admin
//!   passwords and client-key secrets (m=19456 KiB, t=2, p=1 — OWASP baseline).
//! * [`sha256_hex`] — session-token hash (`§6.3`: the DB never stores the token).
//! * [`blake3_hex`] — `api_key_fingerprint` (`§6.1`) and the key-cache handle.
//! * [`KeyVerifyCache`] — bounded LRU + TTL cache so the hot proxy path does not
//!   pay a ~30-45 ms argon2 verification per request.

use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use lru::LruCache;
use sha2::{Digest as _, Sha256};

use crate::config::MasterKey;

/// Envelope version prefix (`§6.1`).
pub const ENVELOPE_PREFIX: &str = "v1:";
/// AES-GCM nonce length, bytes.
pub const NONCE_LEN: usize = 12;
/// AES-GCM tag length, bytes.
pub const TAG_LEN: usize = 16;
/// Smallest possible sealed payload: nonce + tag with an empty plaintext.
pub const MIN_SEALED_LEN: usize = NONCE_LEN + TAG_LEN;

/// argon2id cost parameters, chốt in `docs/spec.md §6.2`.
pub const ARGON2_M_COST: u32 = 19_456;
pub const ARGON2_T_COST: u32 = 2;
pub const ARGON2_P_COST: u32 = 1;

/// Crypto failures. No variant carries plaintext or key material.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("sealed value is not a valid envelope: {0}")]
    BadEnvelope(&'static str),
    #[error("authentication failed (wrong key, wrong AAD, or tampered ciphertext)")]
    Decrypt,
    #[error("encryption failed")]
    Encrypt,
    #[error("hash failure: {0}")]
    Hash(String),
}

/// AAD binding a ciphertext to one column of one provider row (`§6.1`).
///
/// `provider_uid` is the app-generated uuid v7, not the autoincrement id: the id
/// is unknown when the key is encrypted.
pub fn aad(provider_uid: &str, field: &str) -> String {
    format!("{provider_uid}|{field}")
}

/// AAD for one static provider header value (`docs/schema.md §3`).
pub fn aad_header(provider_uid: &str, header_name: &str) -> String {
    aad(
        provider_uid,
        &format!("header:{}", header_name.to_ascii_lowercase()),
    )
}

/// Which uid owns an upstream key ciphertext (`provider_key.aad_kind`,
/// `docs/routing.md §7.1`).
///
/// Rows copied out of `provider` by `migrations/0003_provider_keys.sql` were
/// sealed with AAD `<provider.uid>|api_key` and cannot be re-sealed by a pure
/// SQL migration (no master key there), so the kind is recorded next to the
/// ciphertext and drives which uid [`aad_key`] binds to.
pub const AAD_KIND_PROVIDER_UID: &str = "provider_uid";
/// Keys created after `0003` are bound to their own `provider_key.uid`.
pub const AAD_KIND_PROVIDER_KEY_UID: &str = "provider_key_uid";

/// AAD of an upstream key, given the recorded [`provider_key.aad_kind`] and the
/// uid that kind points at.
///
/// The two kinds produce the same `<uid>|api_key` shape on purpose: the binding
/// strength comes from the uid being per-row (a provider uuid v7, or a
/// provider-key uuid v7), not from the field name. Storing the kind is what
/// makes the *right* uid impossible to mix up at read time — a legacy key opened
/// with the provider-key uid (or vice versa) fails authentication instead of
/// silently decrypting.
pub fn aad_key(kind: &str, uid: &str) -> Result<String, CryptoError> {
    match kind {
        AAD_KIND_PROVIDER_UID | AAD_KIND_PROVIDER_KEY_UID => Ok(aad(uid, "api_key")),
        _ => Err(CryptoError::BadEnvelope("unknown provider_key.aad_kind")),
    }
}

fn cipher(master: &MasterKey) -> Result<Aes256Gcm, CryptoError> {
    Aes256Gcm::new_from_slice(master.as_bytes()).map_err(|_| CryptoError::Encrypt)
}

/// Encrypt `plaintext` under `master`, authenticated as `aad`.
///
/// Two calls with identical plaintext and AAD return different ciphertexts
/// because each draws a fresh nonce (AC-5).
pub fn seal(master: &MasterKey, aad: &str, plaintext: &[u8]) -> Result<String, CryptoError> {
    let cipher = cipher(master)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes);

    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Encrypt)?;

    let mut blob = Vec::with_capacity(MIN_SEALED_LEN + plaintext.len());
    blob.extend_from_slice(&nonce_bytes);
    blob.extend_from_slice(&ciphertext); // ciphertext ‖ tag16

    let mut out = String::from(ENVELOPE_PREFIX);
    out.push_str(&base64::engine::general_purpose::STANDARD.encode(blob));
    Ok(out)
}

/// Decrypt a value produced by [`seal`] with the same `aad`.
pub fn open(master: &MasterKey, aad: &str, sealed: &str) -> Result<Vec<u8>, CryptoError> {
    let body = sealed
        .strip_prefix(ENVELOPE_PREFIX)
        .ok_or(CryptoError::BadEnvelope("unsupported version prefix"))?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(body)
        .map_err(|_| CryptoError::BadEnvelope("payload is not base64"))?;
    if blob.len() < MIN_SEALED_LEN {
        return Err(CryptoError::BadEnvelope("payload is too short"));
    }
    let (nonce_bytes, ciphertext) = blob.split_at(NONCE_LEN);
    cipher(master)?
        .decrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError::Decrypt)
}

fn argon2() -> Result<Argon2<'static>, CryptoError> {
    let params = Params::new(ARGON2_M_COST, ARGON2_T_COST, ARGON2_P_COST, None)
        .map_err(|e| CryptoError::Hash(e.to_string()))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// Hash a secret (admin password, client-key secret) to an argon2id PHC string.
pub fn hash_secret(secret: &str) -> Result<String, CryptoError> {
    use argon2::password_hash::rand_core::OsRng;
    let salt = SaltString::generate(&mut OsRng);
    argon2()?
        .hash_password(secret.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| CryptoError::Hash(e.to_string()))
}

/// Verify a secret against an argon2id PHC string.
///
/// A malformed hash verifies as `false` instead of panicking: the proxy hits this
/// on the request path with whatever is in the database.
pub fn verify_secret(phc: &str, secret: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    let Ok(argon2) = argon2() else {
        return false;
    };
    argon2.verify_password(secret.as_bytes(), &parsed).is_ok()
}

/// `sha256(token)` as lowercase hex — what `admin_session.token_hash` stores.
pub fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Random URL-safe secret, 32 bytes rendered as base64url without padding (43
/// characters). Used for the session token and per-session CSRF secret
/// (`§6.3`): both are stored hashed/session-bound and never logged.
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `blake3(value)` as lowercase hex — `api_key_fingerprint` (`§6.1`).
pub fn blake3_hex(value: &str) -> String {
    blake3::hash(value.as_bytes()).to_hex().to_string()
}

/// `blake3(full_key)` — the client-key cache handle (`§6.2`). The digest, not the
/// key, is what the cache holds.
pub fn key_fingerprint(full_key: &str) -> [u8; 32] {
    *blake3::hash(full_key.as_bytes()).as_bytes()
}

#[derive(Debug, Clone, Copy)]
struct CacheEntry {
    verified: bool,
    /// `client_key.auth_version` at the moment the verdict was cached.
    /// `None` for callers that do not scope by a row (unit tests, tooling).
    auth_version: Option<i64>,
    inserted_at: Instant,
}

/// Bounded LRU + TTL cache of argon2 verification outcomes (`§6.2`).
///
/// The negative verdict is cached too: otherwise every request with a bogus key
/// would cost an argon2 run and become a CPU-exhaustion vector. Instant revoke
/// does **not** rely on this cache — the callers re-read `client_key` and compare
/// `auth_version` on every request, so a warm cache cannot keep a revoked key
/// alive. [`KeyVerifyCache::verify_cached_for_version`] enforces that rule even
/// if a caller forgets the comparison: a verdict cached under `auth_version` 3
/// is a miss for the same key after a rotate bumped it to 4.
#[derive(Debug)]
pub struct KeyVerifyCache {
    inner: Mutex<LruCache<[u8; 32], CacheEntry>>,
    ttl: Duration,
}

impl KeyVerifyCache {
    /// `capacity` entries, each valid for `ttl`. A zero `ttl` disables caching.
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        let capacity = NonZeroUsize::new(capacity.max(1)).expect("capacity clamped to >= 1");
        Self {
            inner: Mutex::new(LruCache::new(capacity)),
            ttl,
        }
    }

    /// Cache configured per `docs/spec.md §6.2`: 10k entries, 60 s TTL.
    pub fn spec_default() -> Self {
        Self::new(10_000, Duration::from_secs(60))
    }

    /// Cached verdict for `full_key`, or `None` on miss/expiry.
    pub fn get(&self, full_key: &str) -> Option<bool> {
        if self.ttl.is_zero() {
            return None;
        }
        let key = key_fingerprint(full_key);
        let mut cache = self.lock();
        match cache.get(&key) {
            Some(entry) if entry.inserted_at.elapsed() < self.ttl => Some(entry.verified),
            Some(_) => {
                cache.pop(&key);
                None
            }
            None => None,
        }
    }

    /// Record a verdict for `full_key`.
    pub fn put(&self, full_key: &str, verified: bool) {
        self.put_for_version(full_key, verified, None);
    }

    /// Record a verdict scoped to a `client_key.auth_version`.
    pub fn put_for_version(&self, full_key: &str, verified: bool, auth_version: Option<i64>) {
        if self.ttl.is_zero() {
            return;
        }
        let key = key_fingerprint(full_key);
        self.lock().put(
            key,
            CacheEntry {
                verified,
                auth_version,
                inserted_at: Instant::now(),
            },
        );
    }

    /// Verify `secret` against `phc`, consulting and filling the cache.
    pub fn verify_cached(&self, full_key: &str, phc: &str) -> bool {
        if let Some(verified) = self.get(full_key) {
            return verified;
        }
        let verified = verify_secret(phc, full_key);
        self.put(full_key, verified);
        verified
    }

    /// Verify `secret` against `phc`, reusing a cached verdict **only** while the
    /// row still carries the same `auth_version`.
    ///
    /// `cache_handle` is `blake3(full_key)`-equivalent text — callers pass the
    /// full `sk-lr-…` key so the cache can never be keyed by something weaker
    /// than what the client presented.
    ///
    /// This is the hot path of client-key authentication (`docs/spec.md §6.2`):
    /// rotate/revoke/edit bumps `auth_version` in the same transaction that
    /// changes the secret, so the next request misses the cache and pays one
    /// argon2 verification — which then fails — instead of trusting a stale
    /// "verified" verdict for up to the 60 s TTL.
    pub fn verify_cached_for_version(
        &self,
        cache_handle: &str,
        phc: &str,
        auth_version: i64,
        secret: &str,
    ) -> bool {
        let cached = if self.ttl.is_zero() {
            None
        } else {
            let key = key_fingerprint(cache_handle);
            let mut cache = self.lock();
            match cache.get(&key) {
                Some(entry)
                    if entry.inserted_at.elapsed() < self.ttl
                        && entry.auth_version == Some(auth_version) =>
                {
                    Some(entry.verified)
                }
                Some(_) => {
                    cache.pop(&key);
                    None
                }
                None => None,
            }
        };
        if let Some(verified) = cached {
            return verified;
        }
        let verified = verify_secret(phc, secret);
        self.put_for_version(cache_handle, verified, Some(auth_version));
        verified
    }

    /// Drop one entry (rotate/revoke path).
    pub fn invalidate(&self, full_key: &str) {
        self.lock().pop(&key_fingerprint(full_key));
    }

    /// Number of cached entries (tests/debug).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LruCache<[u8; 32], CacheEntry>> {
        // A poisoned mutex must not take the proxy down: the cache is an
        // optimisation, so recover the inner map and carry on.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// `n` cryptographically secure random bytes (`OsRng`).
pub fn random_bytes(buf: &mut [u8]) {
    fill_random(buf)
}

fn fill_random(buf: &mut [u8]) {
    use aes_gcm::aead::rand_core::RngCore;
    aes_gcm::aead::OsRng.fill_bytes(buf);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MasterKey;

    fn key(byte: u8) -> MasterKey {
        MasterKey::new([byte; 32])
    }

    #[test]
    fn seal_open_roundtrip() {
        let k = key(7);
        let bound = aad("0193f0a2-0000-7000-8000-000000000001", "api_key");
        let sealed = seal(&k, &bound, b"sk-upstream-secret-value").expect("seals");
        assert!(sealed.starts_with(ENVELOPE_PREFIX), "{sealed}");
        assert_eq!(
            open(&k, &bound, &sealed).expect("opens"),
            b"sk-upstream-secret-value"
        );
    }

    #[test]
    fn different_aad_fails_to_open() {
        let k = key(7);
        let sealed = seal(&k, &aad("uid-a", "api_key"), b"secret").expect("seals");

        // swapped provider uid
        assert_eq!(
            open(&k, &aad("uid-b", "api_key"), &sealed),
            Err(CryptoError::Decrypt)
        );
        // swapped field within the same provider
        assert_eq!(
            open(&k, &aad("uid-a", "extra_headers"), &sealed),
            Err(CryptoError::Decrypt)
        );
        // header AAD is namespaced and lowercased
        assert_eq!(
            open(&k, &aad_header("uid-a", "X-Api-Key"), &sealed),
            Err(CryptoError::Decrypt)
        );
    }

    #[test]
    fn same_plaintext_seals_to_different_ciphertext() {
        let k = key(9);
        let bound = aad("uid-a", "api_key");
        let a = seal(&k, &bound, b"same-plaintext").unwrap();
        let b = seal(&k, &bound, b"same-plaintext").unwrap();
        assert_ne!(a, b, "fresh random nonce per seal");
        assert_eq!(open(&k, &bound, &a).unwrap(), open(&k, &bound, &b).unwrap());
    }

    #[test]
    fn sealed_value_shape_is_nonce_ciphertext_tag() {
        let k = key(3);
        let plaintext = b"hello";
        let sealed = seal(&k, &aad("uid", "api_key"), plaintext).unwrap();
        let blob = base64::engine::general_purpose::STANDARD
            .decode(sealed.strip_prefix(ENVELOPE_PREFIX).unwrap())
            .unwrap();
        assert_eq!(blob.len(), NONCE_LEN + plaintext.len() + TAG_LEN);
    }

    #[test]
    fn tampered_or_malformed_envelopes_are_rejected() {
        let k = key(4);
        let bound = aad("uid", "api_key");
        let sealed = seal(&k, &bound, b"payload").unwrap();

        let mut blob = base64::engine::general_purpose::STANDARD
            .decode(sealed.strip_prefix(ENVELOPE_PREFIX).unwrap())
            .unwrap();
        let last = blob.len() - 1;
        blob[last] ^= 0x01;
        let tampered = format!(
            "{ENVELOPE_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(&blob)
        );
        assert_eq!(open(&k, &bound, &tampered), Err(CryptoError::Decrypt));

        // wrong master key
        assert_eq!(open(&key(5), &bound, &sealed), Err(CryptoError::Decrypt));

        // bad/missing version prefix, bad base64, truncated payload
        assert!(matches!(
            open(&k, &bound, "v2:abcd"),
            Err(CryptoError::BadEnvelope(_))
        ));
        assert!(matches!(
            open(&k, &bound, "v1:not base64!!"),
            Err(CryptoError::BadEnvelope(_))
        ));
        assert!(matches!(
            open(&k, &bound, "v1:AAAA"),
            Err(CryptoError::BadEnvelope(_))
        ));
    }

    #[test]
    fn empty_plaintext_roundtrips() {
        let k = key(1);
        let sealed = seal(&k, "uid|api_key", b"").unwrap();
        assert_eq!(open(&k, "uid|api_key", &sealed).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn aad_uses_provider_uid_and_field() {
        assert_eq!(aad("abc", "api_key"), "abc|api_key");
        assert_eq!(aad_header("abc", "X-Api-Key"), "abc|header:x-api-key");
    }

    #[test]
    fn aad_key_accepts_only_the_two_recorded_kinds() {
        assert_eq!(aad_key(AAD_KIND_PROVIDER_UID, "p1").unwrap(), "p1|api_key");
        assert_eq!(
            aad_key(AAD_KIND_PROVIDER_KEY_UID, "k1").unwrap(),
            "k1|api_key"
        );
        assert_eq!(
            aad_key("provider_uid_lowercase", "p1"),
            Err(CryptoError::BadEnvelope("unknown provider_key.aad_kind"))
        );
    }

    #[test]
    fn legacy_and_new_key_aad_do_not_interchange() {
        // A row copied out of `provider` keeps the **provider** uid as AAD; a key
        // created after 0003 is bound to its own **provider-key** uid. The two
        // kinds produce the same `<uid>|api_key` shape, so the binding comes from
        // the uids being different rows — which is exactly what makes recording
        // `aad_kind` next to the ciphertext load-bearing: a legacy row opened with
        // the provider-key uid fails authentication instead of decrypting.
        let k = key(11);
        let legacy = seal(
            &k,
            &aad_key(AAD_KIND_PROVIDER_UID, "provider-uid").unwrap(),
            b"legacy-secret",
        )
        .unwrap();
        let new = seal(
            &k,
            &aad_key(AAD_KIND_PROVIDER_KEY_UID, "key-uid").unwrap(),
            b"new-secret",
        )
        .unwrap();

        assert_eq!(
            open(
                &k,
                &aad_key(AAD_KIND_PROVIDER_UID, "provider-uid").unwrap(),
                &legacy
            )
            .unwrap(),
            b"legacy-secret"
        );
        assert_eq!(
            open(
                &k,
                &aad_key(AAD_KIND_PROVIDER_KEY_UID, "key-uid").unwrap(),
                &new
            )
            .unwrap(),
            b"new-secret"
        );
        // The kind only chooses *which* uid is fed in — it adds no domain
        // separation of its own, so the same uid under either kind is the same
        // AAD (documented in `aad_key`). What must never work is the **wrong
        // uid**, because that is the mistake `aad_kind` exists to prevent: a
        // legacy row opened with its provider-key uid, or a post-0003 row opened
        // with the provider uid.
        assert_eq!(
            aad_key(AAD_KIND_PROVIDER_UID, "x").unwrap(),
            aad_key(AAD_KIND_PROVIDER_KEY_UID, "x").unwrap()
        );
        assert_eq!(
            open(
                &k,
                &aad_key(AAD_KIND_PROVIDER_KEY_UID, "provider-uid").unwrap(),
                &legacy
            )
            .unwrap(),
            b"legacy-secret"
        );
        assert_eq!(
            open(
                &k,
                &aad_key(AAD_KIND_PROVIDER_UID, "not-the-provider-uid").unwrap(),
                &legacy
            ),
            Err(CryptoError::Decrypt)
        );
        assert_eq!(
            open(
                &k,
                &aad_key(AAD_KIND_PROVIDER_UID, "provider-uid").unwrap(),
                &new
            ),
            Err(CryptoError::Decrypt)
        );
    }

    #[test]
    fn argon2id_matches_the_chosen_parameters() {
        let phc = hash_secret("correct horse battery staple").unwrap();
        assert!(phc.starts_with("$argon2id$"), "{phc}");
        assert!(
            phc.contains("m=19456,t=2,p=1"),
            "params must match §6.2: {phc}"
        );
        assert!(verify_secret(&phc, "correct horse battery staple"));
        assert!(!verify_secret(&phc, "wrong"));
        assert!(!verify_secret(&phc, ""));
        assert!(!verify_secret("not-a-phc-string", "anything"));
    }

    #[test]
    fn argon2_is_salted_per_call() {
        let a = hash_secret("same").unwrap();
        let b = hash_secret("same").unwrap();
        assert_ne!(a, b);
        assert!(verify_secret(&a, "same") && verify_secret(&b, "same"));
    }

    #[test]
    fn random_tokens_are_url_safe_and_unique() {
        let a = random_token();
        let b = random_token();
        assert_eq!(a.len(), 43, "32 bytes base64url, no padding: {a}");
        assert_ne!(a, b);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn sha256_and_blake3_are_stable_and_distinct() {
        assert_eq!(sha256_hex("token"), sha256_hex("token"));
        assert_ne!(sha256_hex("token"), sha256_hex("other"));
        assert_eq!(sha256_hex("token").len(), 64);
        assert_eq!(blake3_hex("key"), blake3_hex("key"));
        assert_ne!(blake3_hex("key"), blake3_hex("other"));

        // known-answer test: sha256("abc")
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn verify_cache_hits_and_remembers_negative() {
        let cache = KeyVerifyCache::new(16, Duration::from_secs(60));
        let good = "sk-lr-ABCDEFGHIJKL_secret";
        let phc = hash_secret(good).unwrap();

        assert!(cache.verify_cached(good, &phc));
        assert_eq!(cache.get(good), Some(true));
        assert_eq!(cache.len(), 1);

        let bad = "sk-lr-ABCDEFGHIJKL_wrong";
        assert!(!cache.verify_cached(bad, &phc));
        assert_eq!(cache.get(bad), Some(false));
        assert_eq!(cache.len(), 2);

        cache.invalidate(bad);
        assert_eq!(cache.get(bad), None);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn verify_cache_verdict_is_scoped_to_auth_version() {
        let cache = KeyVerifyCache::new(16, Duration::from_secs(60));
        let full = "sk-lr-ABCDEFGHIJKL_secret";
        let phc = hash_secret(full).unwrap();

        // Warm the cache under auth_version 1: no argon2 run on the next call.
        assert!(cache.verify_cached_for_version(full, &phc, 1, full));
        assert!(cache.verify_cached_for_version(full, &phc, 1, full));

        // auth_version 2 (rotate/revoke) must not reuse the verdict: the same
        // key is still valid for phc, so the fresh verification also passes —
        // but a *rotated* secret would not.
        let rotated = hash_secret("sk-lr-ABCDEFGHIJKL_rotated");
        assert!(!cache.verify_cached_for_version(full, &rotated.unwrap(), 2, full));
        // …and the negative verdict for version 2 does not poison version 1.
        assert!(cache.verify_cached_for_version(full, &phc, 1, full));
    }

    #[test]
    fn verify_cache_respects_ttl() {
        let cache = KeyVerifyCache::new(8, Duration::from_millis(30));
        cache.put("k", true);
        assert_eq!(cache.get("k"), Some(true));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(cache.get("k"), None, "entry must expire");
        assert_eq!(cache.len(), 0, "expired entry is evicted on read");
    }

    #[test]
    fn verify_cache_is_bounded_lru() {
        let cache = KeyVerifyCache::new(2, Duration::from_secs(60));
        cache.put("a", true);
        cache.put("b", true);
        cache.put("c", true);
        assert_eq!(cache.len(), 2, "capacity enforced");
        assert_eq!(cache.get("a"), None, "least-recently-used evicted");
        assert_eq!(cache.get("c"), Some(true));
    }

    #[test]
    fn zero_ttl_disables_the_cache() {
        let cache = KeyVerifyCache::new(4, Duration::ZERO);
        cache.put("a", true);
        assert_eq!(cache.get("a"), None);
        assert!(cache.is_empty());
    }

    #[test]
    fn spec_default_sizing() {
        let cache = KeyVerifyCache::spec_default();
        assert!(cache.is_empty());
    }
}
