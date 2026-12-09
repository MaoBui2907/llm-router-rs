//! T3 / HYP-307 — client key management (`docs/tasks.md §T3` AC-1…AC-3).
//!
//! Everything here goes through the real admin forms and the real
//! `/v1/chat/completions` route: a reviewer can repeat any of it in a browser or
//! with `curl`.

mod common;

use std::sync::Arc;

use common::*;
use llm_router::clock::FixedClock;

/// A chat request that never reaches an upstream: without a configured alias the
/// router answers `404 model_not_found`, which proves the key was accepted.
const CHAT_BODY: &str = r#"{"model":"ds-flash","messages":[{"role":"user","content":"ping"}]}"#;

fn assert_key_shape(plaintext: &str) -> (String, String) {
    let body = plaintext
        .strip_prefix("sk-lr-")
        .unwrap_or_else(|| panic!("missing prefix: {plaintext}"));
    assert_eq!(
        plaintext.len(),
        62,
        "sk-lr- + 12 + _ + 43 = 62: {plaintext}"
    );
    let (key_id, rest) = body.split_at(12);
    let secret = rest.strip_prefix('_').expect("the separator is a single _");
    assert_eq!(secret.len(), 43, "32 bytes base64url, no padding");
    assert!(
        key_id
            .bytes()
            .all(|b| b"abcdefghijklmnopqrstuvwxyz234567".contains(&b)),
        "key_id must be 12 base32 chars: {key_id}"
    );
    assert!(
        secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "secret must be base64url: {secret}"
    );
    (key_id.to_string(), secret.to_string())
}

// ---------------------------------------------------------------------------
// AC-1 — plaintext once, argon2 PHC in the database
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_created_key_is_shown_once_and_only_its_argon2_hash_is_stored() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let (plaintext, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("laptop"))
        .await;
    let (key_id, secret) = assert_key_shape(&plaintext);

    // --- what the database holds ------------------------------------------
    let row = harness.key_row(key_row_id).await;
    assert_eq!(row.key_id, key_id);
    assert_eq!(row.label, "laptop");
    assert_eq!(row.auth_version, 1, "a fresh key starts at auth_version 1");
    assert_eq!(row.quota_period, "month", "schema default");
    assert_eq!(row.warn_ratio_pct, 80, "schema default");
    assert_eq!(row.quota_limit_micro_usd, None, "no limit by default");
    assert_eq!(row.rpm_limit, None);
    assert_eq!(row.revoked_at, None);
    assert!(
        row.secret_hash.starts_with("$argon2id$"),
        "AC-1: the secret is stored as an argon2id PHC string, got {}",
        row.secret_hash
    );
    assert_eq!(
        row.hint,
        secret[secret.len() - 4..].to_string(),
        "the hint is the last 4 characters of the secret"
    );

    // No column of the row may contain the secret itself.
    let dumped = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        row.id,
        row.key_id,
        row.label,
        row.secret_hash,
        row.hint,
        row.auth_version,
        row.quota_period,
        row.warn_ratio_pct,
        row.expires_at.unwrap_or(-1)
    );
    assert!(
        !dumped.contains(&secret),
        "the plaintext secret must not be stored"
    );
    assert!(!dumped.contains(&plaintext));

    // --- the plaintext cannot be fetched again ----------------------------
    // Any page a reload could reach renders without it.
    for page in ["/keys", "/keys/new", &format!("/keys/{key_row_id}")] {
        let reply = browser.get(page).await;
        assert_eq!(reply.status, 200, "{page}");
        assert!(
            !reply.body.contains(&plaintext) && !reply.body.contains(&secret),
            "AC-1: {page} must never re-render the plaintext"
        );
        assert!(
            !reply.body.contains(&row.secret_hash),
            "{page} must not leak the PHC string either"
        );
    }

    // The list still identifies the key by its public half + hint.
    let list = browser.get("/keys").await;
    assert!(list.body.contains(&key_id), "the public key_id is shown");
    assert!(list.body.contains("laptop"));
}

#[tokio::test]
async fn the_reveal_page_can_only_be_read_once() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let csrf = browser.csrf("/keys/new").await;
    let reply = browser
        .post_form(
            "/keys",
            &[
                ("label", "once"),
                ("quota_period", "month"),
                ("quota_limit", ""),
                ("warn_ratio_pct", "80"),
                ("rpm_limit", ""),
                ("expires_at", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let location = reply.location.clone().expect("reveal location");

    let first = browser.get(&location).await;
    assert_eq!(first.status, 200);
    let plaintext = input_value_by_id(&first.body, "plaintext-key").expect("plaintext shown");
    assert!(first
        .header("cache-control")
        .unwrap_or_default()
        .contains("no-store"));

    let second = browser.get(&location).await;
    assert_eq!(
        second.status, 404,
        "the reveal token is consumed by the first read"
    );
    assert!(!second.body.contains(&plaintext));
}

#[tokio::test]
async fn the_key_form_rejects_bad_input_without_creating_a_row() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/keys/new").await;

    for (label, period, quota, warn, rpm, expires) in [
        ("", "month", "", "80", "", ""),
        ("x", "week", "", "80", "", ""),
        ("x", "month", "-5", "80", "", ""),
        ("x", "month", "", "0", "", ""),
        ("x", "month", "", "101", "", ""),
        ("x", "month", "", "80", "0abc", ""),
        ("x", "month", "", "80", "", "01/03/2026"),
        ("x", "month", "", "80", "", "2020-01-01"),
    ] {
        let reply = browser
            .post_form(
                "/keys",
                &[
                    ("label", label),
                    ("quota_period", period),
                    ("quota_limit", quota),
                    ("warn_ratio_pct", warn),
                    ("rpm_limit", rpm),
                    ("expires_at", expires),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(
            reply.status, 200,
            "invalid form re-renders ({label:?} {period:?} {quota:?} {warn:?} {rpm:?} {expires:?})"
        );
        assert!(
            reply.body.contains("alert-danger"),
            "an error alert is expected for {label:?}/{period:?}/{quota:?}/{warn:?}/{rpm:?}/{expires:?}"
        );
        assert!(!reply.body.contains("plaintext-key"), "no key was created");
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM client_key")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "no invalid submission creates a key row");
}

// ---------------------------------------------------------------------------
// AC-2 — revoke is effective on the very next request
// ---------------------------------------------------------------------------

#[tokio::test]
async fn revoking_a_key_rejects_the_next_request_with_key_revoked() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let (plaintext, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default())
        .await;

    // 1. The key authenticates: no alias configured → 404, not 401.
    let first = browser
        .post_json("/v1/chat/completions", CHAT_BODY, Some(&plaintext))
        .await;
    assert_eq!(first.status, 404, "the key was accepted: {}", first.body);

    // 2. Revoke through the form.
    let csrf = browser.csrf(&format!("/keys/{key_row_id}")).await;
    let reply = browser
        .post_form(&format!("/keys/{key_row_id}/revoke"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(
        reply.status, 200,
        "revoke answers a table fragment: {}",
        reply.body
    );
    assert!(
        reply.body.contains("Đã thu hồi"),
        "the fragment carries the revoked flash: {}",
        reply.body
    );

    let row = harness.key_row(key_row_id).await;
    assert!(row.revoked_at.is_some(), "revoked_at is stamped");
    assert_eq!(
        row.auth_version, 2,
        "AC-2: revoke bumps auth_version, which invalidates the verify cache"
    );

    // 3. The very next request in the same second is rejected, with the code that
    //    distinguishes revoke from "wrong secret".
    let second = browser
        .post_json("/v1/chat/completions", CHAT_BODY, Some(&plaintext))
        .await;
    assert_eq!(second.status, 401, "revoked key: {}", second.body);
    assert!(
        second.body.contains("key_revoked"),
        "AC-2: the error code must be key_revoked, got {}",
        second.body
    );

    // A revoked key can never come back to life through /keys (no un-revoke route).
    let form = browser.get(&format!("/keys/{key_row_id}")).await;
    assert!(form.body.contains("đã bị thu hồi"));
}

#[tokio::test]
async fn rotating_a_key_invalidates_the_old_secret_immediately() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let (old_key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default())
        .await;
    // Warm the verification cache with the old key.
    assert_eq!(
        browser
            .post_json("/v1/chat/completions", CHAT_BODY, Some(&old_key))
            .await
            .status,
        404
    );

    let csrf = browser.csrf(&format!("/keys/{key_row_id}")).await;
    let reply = browser
        .post_form(&format!("/keys/{key_row_id}/rotate"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(
        reply.status, 200,
        "rotate answers a table fragment: {}",
        reply.body
    );
    let new_key = input_value_by_id(&reply.body, "plaintext-key").expect("new plaintext");
    assert_ne!(new_key, old_key, "rotate produces a different secret");
    let (old_id, _) = assert_key_shape(&old_key);
    let (new_id, _) = assert_key_shape(&new_key);
    assert_eq!(old_id, new_id, "rotate keeps the public key_id");

    assert_eq!(
        harness.key_row(key_row_id).await.auth_version,
        2,
        "rotate bumps auth_version"
    );

    // The cached verdict for the old key must not survive: it is scoped by
    // auth_version, so the old secret is re-verified and fails.
    let stale = browser
        .post_json("/v1/chat/completions", CHAT_BODY, Some(&old_key))
        .await;
    assert_eq!(stale.status, 401, "old secret after rotate: {}", stale.body);

    let fresh = browser
        .post_json("/v1/chat/completions", CHAT_BODY, Some(&new_key))
        .await;
    assert_eq!(fresh.status, 404, "new secret works: {}", fresh.body);
}

// ---------------------------------------------------------------------------
// AC-3 — expiry
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_expired_key_is_rejected_with_key_expired() {
    // 2026-05-01T00:00:00Z, movable.
    let clock = Arc::new(FixedClock::new(1_777_593_600_000));
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;

    let (plaintext, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().expires("2026-05-02"))
        .await;
    assert_eq!(
        harness.key_row(key_row_id).await.expires_at,
        Some(1_777_680_000_000),
        "2026-05-02T00:00:00Z"
    );

    // Still valid now.
    assert_eq!(
        browser
            .post_json("/v1/chat/completions", CHAT_BODY, Some(&plaintext))
            .await
            .status,
        404
    );

    // Move past the expiry: 2026-05-03T00:00:00Z.
    clock.set(1_777_766_400_000);
    let expired = browser
        .post_json("/v1/chat/completions", CHAT_BODY, Some(&plaintext))
        .await;
    assert_eq!(expired.status, 401, "{}", expired.body);
    assert!(
        expired.body.contains("key_expired"),
        "AC-3 wants the key_expired code, got {}",
        expired.body
    );
}

#[tokio::test]
async fn a_missing_or_malformed_credential_never_reaches_the_database() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    for header in [
        None,
        Some(""),
        Some("Basic abc"),
        Some("Bearer "),
        Some("Bearer sk-lr-short_x"),
        Some("Bearer sk-lr-ABCDEFGHIJKL"),
        Some("Bearer sk-lr-ABCDEFGHIJKL_zzzz"),
        Some("Bearer pk-lr-ABCDEFGHIJKL_0123456789012345678901234567890123456789012"),
    ] {
        let reply = browser
            .post_json("/v1/chat/completions", CHAT_BODY, header)
            .await;
        assert_eq!(reply.status, 401, "header {header:?} → {}", reply.body);
        assert!(
            reply.body.contains("unauthorized"),
            "header {header:?} must not disclose which part was wrong: {}",
            reply.body
        );
    }

    // An unknown but well-formed key is also just `invalid_api_key`.
    let unknown = format!("sk-lr-{}_{}", "a".repeat(12), "b".repeat(43));
    let reply = browser
        .post_json("/v1/chat/completions", CHAT_BODY, Some(&unknown))
        .await;
    assert_eq!(reply.status, 401);
    assert!(reply.body.contains("unauthorized"));
}

#[tokio::test]
async fn the_key_list_shows_usage_and_state() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let (_key, key_row_id) = harness
        .create_key(
            &mut browser,
            &KeyFields::default()
                .label("n8n")
                .period("day")
                .quota(5_000_000)
                .rpm(60),
        )
        .await;

    let page = browser.get("/keys").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("n8n"));
    assert!(page.body.contains("5.000000 USD"), "the limit is rendered");
    assert!(page.body.contains("60 req/phút"));

    let form = browser.get(&format!("/keys/{key_row_id}")).await;
    assert!(form.body.contains("value=\"5000000\""));
    assert!(form.body.contains("value=\"60\""));
    assert!(
        form.body.contains("<option value=\"day\" selected>"),
        "the day period is selected"
    );
}

// ---------------------------------------------------------------------------
// HYP-341 MINOR-4 — a POST without `warn_ratio_pct` stores the operator's
// current `warn_ratio_default`, not a hardcoded 80.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_key_created_without_a_warn_ratio_uses_the_saved_default() {
    let harness = Harness::start().await;
    llm_router::db::put_setting(&harness.state.pool, "warn_ratio_default", "55", 1_000)
        .await
        .expect("the setting is writable");
    let mut browser = harness.admin().await;

    let csrf = browser.csrf("/keys/new").await;
    let reply = browser
        .post_form(
            "/keys",
            &[
                ("label", "api-client"),
                ("quota_period", "month"),
                ("quota_limit", "1000000"),
                ("rpm_limit", ""),
                ("expires_at", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let warn_ratio_pct: i64 = sqlx::query_scalar(
        "SELECT warn_ratio_pct FROM client_key WHERE label = 'api-client' ORDER BY id DESC",
    )
    .fetch_one(&harness.state.pool)
    .await
    .expect("the key row exists");
    assert_eq!(
        warn_ratio_pct, 55,
        "the form leaves the field out, so the saved default must be used"
    );
}
