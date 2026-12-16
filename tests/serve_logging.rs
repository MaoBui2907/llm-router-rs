//! T4 / HYP-308 — the prompt never reaches the process logs or `usage_log`
//! (`docs/tasks.md §T4` AC-7), proven against the **real binary** with
//! `LOG_FORMAT=json`.
//!
//! The in-process test in `tests/proxy.rs` asserts on the database row and on the
//! capture buffer the harness owns. That buffer is not the same thing as the
//! process' own JSON log stream: only this test sees what an operator reading
//! `docker logs` would see, at `RUST_LOG=info`, for every line the request
//! produced.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use llm_router::{client_key, config::MasterKey, crypto};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
const MARKER: &str = "HYP-308-STDOUT-MARKER-9a7c2f";
const UPSTREAM_KEY: &str = "sk-upstream-FIXTURE-log-1a2b";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_llm-router")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds an ephemeral port");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

/// Seed one provider + alias + client key straight into the database, before the
/// router starts. Returns the plaintext client key.
async fn seed(db_path: &std::path::Path, base_url: &str) -> String {
    let pool = llm_router::db::open_and_migrate(db_path)
        .await
        .expect("schema");
    let master = MasterKey::parse(MASTER_KEY).expect("valid master key");
    let uid = uuid::Uuid::now_v7().to_string();
    let key_uid = uuid::Uuid::now_v7().to_string();
    // After `0003` a new key is sealed against its own `provider_key.uid`.
    let sealed = crypto::seal(
        &master,
        &crypto::aad(&key_uid, "api_key"),
        UPSTREAM_KEY.as_bytes(),
    )
    .expect("seals the upstream key");
    let fingerprint = crypto::blake3_hex(UPSTREAM_KEY);

    sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, \
             api_key_last4, api_key_fingerprint, extra_headers_json, auth_kind, enabled, \
             created_at, updated_at) \
         VALUES (?1,'mock','mock',?2,'','','','{}','bearer',1,1,1)",
    )
    .bind(&uid)
    .bind(base_url)
    .execute(&pool)
    .await
    .expect("provider row");

    let provider_id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE uid = ?1")
        .bind(&uid)
        .fetch_one(&pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
             api_key_fingerprint, aad_kind, priority, enabled, created_at, updated_at) \
         VALUES (?1,?2,'default',?3,'1a2b',?4,'provider_key_uid',0,1,1,1)",
    )
    .bind(&key_uid)
    .bind(provider_id)
    .bind(&sealed)
    .bind(&fingerprint)
    .execute(&pool)
    .await
    .expect("provider_key row");

    sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
             price_cached_in_micro_per_mtok, price_out_micro_per_mtok, enabled, created_at, updated_at) \
         VALUES ('ds-flash',?1,'mock-model',200000,50000,800000,1,1,1)",
    )
    .bind(provider_id)
    .execute(&pool)
    .await
    .expect("alias row");

    // Since `0003` the routable mapping lives in `model_alias_target`: an alias
    // without a live target has nothing to serve (`docs/routing.md §3`), so the
    // seed has to write the same two rows the admin form writes.
    let alias_id: i64 = sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = 'ds-flash'")
        .fetch_one(&pool)
        .await
        .expect("alias id");
    sqlx::query(
        "INSERT INTO model_alias_target (model_alias_id, provider_id, upstream_model, \
             price_in_micro_per_mtok, price_cached_in_micro_per_mtok, price_out_micro_per_mtok, \
             enabled, created_at, updated_at) \
         VALUES (?1,?2,'mock-model',200000,50000,800000,1,1,1)",
    )
    .bind(alias_id)
    .bind(provider_id)
    .execute(&pool)
    .await
    .expect("target row");

    let generated = client_key::generate().expect("generates a client key");
    sqlx::query(
        "INSERT INTO client_key (key_id, label, secret_hash, hint, auth_version, quota_period, \
             warn_ratio_pct, created_at, updated_at) \
         VALUES (?1,'laptop',?2,?3,1,'month',80,1,1)",
    )
    .bind(&generated.key_id)
    .bind(&generated.secret_hash)
    .bind(&generated.hint)
    .execute(&pool)
    .await
    .expect("client key row");

    pool.close().await;
    generated.full
}

struct Server {
    child: Child,
    base: String,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start(db_path: &std::path::Path, dir: tempfile::TempDir) -> Self {
        let port = free_port();
        let child = Command::new(bin())
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("ROUTER_MASTER_KEY", MASTER_KEY)
            .env("ROUTER_DB_PATH", db_path)
            .env("ROUTER_BIND", format!("127.0.0.1:{port}"))
            .env("ROUTER_ALLOW_INSECURE_UPSTREAM", "1")
            // The operator's real setting: every info line, JSON, as `docker logs`
            // would show it.
            .env("LOG_FORMAT", "json")
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns the router binary");

        let server = Self {
            child,
            base: format!("http://127.0.0.1:{port}"),
            _dir: dir,
        };
        server.wait_until_ready().await;
        server
    }

    async fn wait_until_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(response) = reqwest::get(format!("{}/readyz", self.base)).await {
                if response.status().is_success() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("router did not become ready within 20s");
    }

    /// SIGTERM, wait for exit, and return `(exit_code, stdout, stderr)`.
    fn terminate(mut self) -> (Option<i32>, String, String) {
        let pid = self.child.id().to_string();
        let status = Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .expect("`kill` is available on unix");
        assert!(status.success(), "SIGTERM delivery failed for pid {pid}");

        let deadline = Instant::now() + Duration::from_secs(15);
        let code = loop {
            match self.child.try_wait().expect("waits on the child") {
                Some(status) => break status.code(),
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    panic!("router did not exit within 15s of SIGTERM");
                }
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        };

        let mut stdout = String::new();
        for line in BufReader::new(self.child.stdout.take().unwrap()).lines() {
            stdout.push_str(&line.unwrap_or_default());
            stdout.push('\n');
        }
        let mut stderr = String::new();
        for line in BufReader::new(self.child.stderr.take().unwrap()).lines() {
            stderr.push_str(&line.unwrap_or_default());
            stderr.push('\n');
        }
        (code, stdout, stderr)
    }
}

fn chat_body() -> String {
    serde_json::json!({
        "model": "ds-flash",
        "messages": [
            { "role": "system", "content": format!("bạn là trợ lý; bí mật: {MARKER}") },
            { "role": "user", "content": MARKER },
        ],
    })
    .to_string()
}

#[tokio::test]
async fn the_json_log_stream_never_contains_the_prompt() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            serde_json::json!({
                "id": "chatcmpl-1",
                "object": "chat.completion",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "pong" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 },
            })
            .to_string(),
            "application/json",
        ))
        .mount(&server)
        .await;

    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    let key = seed(&db_path, &format!("{}/v1", server.uri())).await;

    let router = Server::start(&db_path, dir).await;

    let reply = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", router.base))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(chat_body())
        .send()
        .await
        .expect("the proxy answers");
    assert_eq!(reply.status().as_u16(), 200);
    let request_id = reply
        .headers()
        .get("x-request-id")
        .expect("x-request-id")
        .to_str()
        .unwrap()
        .to_string();

    // Wait for the batched writer to commit, from a *second* connection (the
    // router owns the file; SQLite in WAL mode allows this read).
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("reads the database while the router runs");
    let deadline = Instant::now() + Duration::from_secs(10);
    let request_ids: Vec<String> = loop {
        let rows: Vec<String> = sqlx::query_scalar("SELECT request_id FROM usage_log")
            .fetch_all(&pool)
            .await
            .unwrap_or_default();
        if !rows.is_empty() || Instant::now() >= deadline {
            break rows;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    pool.close().await;
    assert_eq!(
        request_ids,
        vec![request_id.clone()],
        "the request was logged exactly once with its own x-request-id"
    );

    let (code, stdout, stderr) = router.terminate();
    assert_eq!(code, Some(0), "SIGTERM exits 0 (usage writer drained)");

    assert!(
        !stdout.contains(MARKER),
        "AC-7: the prompt leaked into stdout:\n{stdout}"
    );
    assert!(
        !stderr.contains(MARKER),
        "AC-7: the prompt leaked into stderr:\n{stderr}"
    );
    assert!(
        !stdout.contains(&key) && !stderr.contains(&key),
        "the client key was logged"
    );

    // The log is useful: one structured line per proxied request, keyed by the
    // same request id the client was given — and it says nothing about the body.
    let line = stdout
        .lines()
        .find(|line| line.contains("proxied request"))
        .unwrap_or_else(|| panic!("no \"proxied request\" line in:\n{stdout}"));
    let record: serde_json::Value = serde_json::from_str(line).expect("the line is JSON");
    // `tracing` puts the event fields in a `fields` object; `target` names the module.
    let fields = record["fields"]
        .as_object()
        .unwrap_or_else(|| panic!("no fields object in: {line}"));
    let field = |name: &str| -> Option<&serde_json::Value> { fields.get(name) };
    assert_eq!(
        field("request_id").and_then(|v| v.as_str()),
        Some(request_id.as_str()),
        "the line is keyed by the client's x-request-id: {line}"
    );
    assert_eq!(field("alias").and_then(|v| v.as_str()), Some("ds-flash"));
    assert_eq!(
        field("upstream_model").and_then(|v| v.as_str()),
        Some("mock-model")
    );
    assert_eq!(field("status").and_then(|v| v.as_u64()), Some(200));
    assert_eq!(field("cost_micro_usd").and_then(|v| v.as_i64()), Some(10));
    assert_eq!(field("total_tokens").and_then(|v| v.as_i64()), Some(20));
    assert!(
        record.get("messages").is_none() && !line.contains("messages"),
        "the log line carries no request body: {line}"
    );
}

// ---------------------------------------------------------------------------
// HYP-485 — internal wait-time instrumentation (HYP-480a)
// ---------------------------------------------------------------------------

/// The eight timing fields HYP-485 emits, in the units the brief fixes
/// (integer microseconds, `tx_busy_retries` is a count).
const TIMING_FIELDS: [&str; 8] = [
    "db_acquire_us",
    "tx_begin_immediate_us",
    "tx_busy_retries",
    "quota_reserve_us",
    "quota_settle_us",
    "key_select_us",
    "select_client_key_us",
    "select_targets_us",
];

/// Fields that must be strictly positive for a request that really hit the
/// database. `tx_busy_retries` is excluded: 0 retries is the healthy case.
const POSITIVE_TIMING_FIELDS: [&str; 7] = [
    "db_acquire_us",
    "tx_begin_immediate_us",
    "quota_reserve_us",
    "quota_settle_us",
    "key_select_us",
    "select_client_key_us",
    "select_targets_us",
];

/// Find the JSON log line carrying `event` and return its `fields` object.
fn fields_of<'a>(stdout: &'a str, event: &str) -> &'a serde_json::Map<String, serde_json::Value> {
    let line = stdout
        .lines()
        .rfind(|line| line.contains(event))
        .unwrap_or_else(|| panic!("no \"{event}\" line in:\n{stdout}"));
    let record: serde_json::Value = serde_json::from_str(line).expect("the line is JSON");
    // `tracing` puts the event fields in a `fields` object.
    record["fields"]
        .as_object()
        .unwrap_or_else(|| panic!("no fields object in: {line}"))
        .clone()
}

/// AC-1: the `proxied request` line carries all eight timing fields, as numbers,
/// and the DB work was actually measured (not a constant 0/None).
fn assert_timing_fields(stdout: &str, event: &str, client_key: &str) {
    let fields = fields_of(stdout, event);
    for name in TIMING_FIELDS {
        let value = fields
            .get(name)
            .unwrap_or_else(|| panic!("missing timing field `{name}` in {event}: {fields:?}"));
        assert!(
            value.is_u64(),
            "`{name}` must be an integer number of microseconds, got {value}"
        );
    }
    for name in POSITIVE_TIMING_FIELDS {
        let value = fields[name].as_u64().unwrap();
        assert!(
            value > 0,
            "`{name}` must be measured (> 0) for a real DB-backed request, got {value}"
        );
    }
    assert!(
        !stdout.contains(client_key),
        "the client key leaked into the logs"
    );
}

#[tokio::test]
async fn the_request_log_carries_internal_wait_timings() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            serde_json::json!({
                "id": "chatcmpl-1",
                "object": "chat.completion",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "pong" } }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 },
            })
            .to_string(),
            "application/json",
        ))
        .mount(&server)
        .await;

    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    let key = seed(&db_path, &format!("{}/v1", server.uri())).await;

    let router = Server::start(&db_path, dir).await;

    let reply = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", router.base))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(chat_body())
        .send()
        .await
        .expect("the proxy answers");
    assert_eq!(reply.status().as_u16(), 200);
    let _ = reply.text().await;

    // Give the handler time to emit its `proxied request` line before SIGTERM.
    let deadline = Instant::now() + Duration::from_secs(10);
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("reads the database while the router runs");
    loop {
        let rows: Vec<String> = sqlx::query_scalar("SELECT request_id FROM usage_log")
            .fetch_all(&pool)
            .await
            .unwrap_or_default();
        if !rows.is_empty() || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pool.close().await;

    let (code, stdout, stderr) = router.terminate();
    assert_eq!(code, Some(0), "SIGTERM exits 0");
    assert_timing_fields(&stdout, "proxied request", &key);
    assert!(!stderr.contains(&key), "the client key leaked into stderr");
}

#[tokio::test]
async fn the_stream_log_carries_internal_wait_timings() {
    let server = MockServer::start().await;
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],",
        "\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"total_tokens\":20}}\n\n",
        "data: [DONE]\n\n"
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
        .mount(&server)
        .await;

    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    let key = seed(&db_path, &format!("{}/v1", server.uri())).await;

    let router = Server::start(&db_path, dir).await;

    let reply = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", router.base))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(
            serde_json::json!({
                "model": "ds-flash",
                "stream": true,
                "messages": [{ "role": "user", "content": "hello" }],
            })
            .to_string(),
        )
        .send()
        .await
        .expect("the proxy answers");
    assert_eq!(reply.status().as_u16(), 200);
    let body = reply.text().await.expect("reads the SSE body");
    assert!(body.contains("data: [DONE]"), "verbatim SSE body: {body}");

    // The finaliser logs `proxied stream` and then records the usage row; wait
    // for the row so the log line is guaranteed to exist before SIGTERM.
    let deadline = Instant::now() + Duration::from_secs(10);
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("reads the database while the router runs");
    loop {
        let rows: Vec<String> = sqlx::query_scalar("SELECT request_id FROM usage_log")
            .fetch_all(&pool)
            .await
            .unwrap_or_default();
        if !rows.is_empty() || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pool.close().await;

    let (code, stdout, stderr) = router.terminate();
    assert_eq!(code, Some(0), "SIGTERM exits 0 (usage writer drained)");
    assert_timing_fields(&stdout, "proxied stream", &key);
    assert!(!stderr.contains(&key), "the client key leaked into stderr");
}
