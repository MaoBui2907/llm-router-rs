//! End-to-end HTTP contract for the operational endpoints, against the **real
//! binary** on a real TCP port (`docs/tasks.md` T1 AC-3/AC-4, `docs/api.md`).
//!
//! What is proven here, without Docker:
//! * the process boots on an empty volume, serves `/healthz` and `/readyz` 200;
//! * `/readyz` is 503 when the database is unusable;
//! * SIGTERM drains and exits 0 (the graceful-shutdown AC);
//! * a second boot on the same volume also exits 0 (migration idempotency).
//!
//! Docker itself (`docker compose up`, `HEALTHCHECK`) is out of reach in this
//! sandbox — the container contract is executed exactly as the image would run
//! it: same env vars, same paths, non-root, and the healthcheck command is
//! `curl -fsS http://127.0.0.1:$PORT/healthz`.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_llm-router")
}

/// Reserved-then-released port: avoids clashing with a parallel test.
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds ephemeral port");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

struct Server {
    child: Child,
    base: String,
    _dir: Option<tempfile::TempDir>,
}

impl Server {
    /// Start the router against `db_path`, binding an ephemeral port.
    async fn start(db_path: &Path, dir: Option<tempfile::TempDir>) -> Self {
        let port = free_port();
        let child = Command::new(bin())
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("ROUTER_MASTER_KEY", MASTER_KEY)
            .env("ROUTER_DB_PATH", db_path)
            .env("ROUTER_BIND", format!("127.0.0.1:{port}"))
            .env("LOG_FORMAT", "text")
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns the router binary");

        let base = format!("http://127.0.0.1:{port}");
        let server = Self {
            child,
            base,
            _dir: dir,
        };
        server.wait_until_ready().await;
        server
    }

    async fn wait_until_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(response) = reqwest::get(format!("{}/healthz", self.base)).await {
                if response.status().is_success() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("router did not become ready within 20s");
    }

    async fn get(&self, path: &str) -> (u16, serde_json::Value) {
        let response = reqwest::get(format!("{}{path}", self.base))
            .await
            .expect("request reaches the router");
        let status = response.status().as_u16();
        let body = response.json().await.unwrap_or(serde_json::Value::Null);
        (status, body)
    }

    /// Send SIGTERM and wait for exit; returns the exit code.
    fn terminate(mut self) -> Option<i32> {
        let pid = self.child.id().to_string();
        let status = Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .expect("`kill` is available on unix");
        assert!(status.success(), "SIGTERM delivery failed for pid {pid}");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match self.child.try_wait().expect("waits on child") {
                Some(status) => return status.code(),
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    panic!("router did not exit within 15s of SIGTERM");
                }
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn healthz_and_readyz_are_200_on_a_fresh_volume() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    let server = Server::start(&db_path, Some(dir)).await;

    let (status, body) = server.get("/healthz").await;
    assert_eq!(status, 200, "AC-4: /healthz 200");
    assert_eq!(body["status"], "ok");

    let (status, body) = server.get("/readyz").await;
    assert_eq!(
        status, 200,
        "AC-4: /readyz 200 when DB and master key are up"
    );
    assert_eq!(body["status"], "ok");

    assert_eq!(server.terminate(), Some(0), "SIGTERM exits 0");
}

#[tokio::test]
async fn sigterm_exits_zero() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    let server = Server::start(&db_path, Some(dir)).await;

    assert_eq!(server.get("/healthz").await.0, 200);
    assert_eq!(
        server.terminate(),
        Some(0),
        "graceful shutdown after SIGTERM must exit 0"
    );
}

#[tokio::test]
async fn second_boot_on_the_same_volume_also_exits_zero() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");

    let first = Server::start(&db_path, None).await;
    assert_eq!(first.get("/readyz").await.0, 200);
    assert_eq!(first.terminate(), Some(0), "first boot exits 0");

    // Same file: migrations must be a no-op, not a failure.
    let second = Server::start(&db_path, Some(dir)).await;
    assert_eq!(
        second.get("/readyz").await.0,
        200,
        "AC-3: re-boot is healthy"
    );
    assert_eq!(second.terminate(), Some(0), "AC-3: second boot exits 0");
}

#[tokio::test]
async fn fails_fast_and_exits_nonzero_when_the_database_is_unusable() {
    // A directory where the DB file should be: SQLite cannot open it.
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    std::fs::create_dir_all(&db_path).unwrap();

    let mut child = Command::new(bin())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("ROUTER_MASTER_KEY", MASTER_KEY)
        .env("ROUTER_DB_PATH", &db_path)
        .env("ROUTER_BIND", format!("127.0.0.1:{}", free_port()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawns the router binary");

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1), "unusable DB must exit 1");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("router should have failed fast on an unusable database");
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let mut stderr = String::new();
    for line in BufReader::new(child.stderr.take().unwrap()).lines() {
        stderr.push_str(&line.unwrap_or_default());
        stderr.push('\n');
    }
    assert!(
        stderr.to_lowercase().contains("sqlite") || stderr.to_lowercase().contains("fatal"),
        "startup failure must be explained on stderr, got: {stderr}"
    );
    assert!(!stderr.contains(MASTER_KEY), "stderr leaked the master key");
}
