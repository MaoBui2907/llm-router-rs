//! Admin login against the **real binary** (`docs/tasks.md` T2, `docs/api.md §2`).
//!
//! The other admin tests drive the router in-process, which is fine for
//! contracts. This one boots the actual `llm-router` executable on a real port so
//! the deployment path is covered too: bootstrap from the environment, then a
//! browser-style login through the form.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
const ADMIN_EMAIL: &str = "owner@example.test";
const ADMIN_PASSWORD: &str = "correct-horse-battery-staple";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_llm-router")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds ephemeral port");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

struct Server {
    child: Child,
    base: String,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start(seed: bool) -> Self {
        let dir = tempfile::TempDir::new().unwrap();
        let port = free_port();
        let mut command = Command::new(bin());
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("ROUTER_MASTER_KEY", MASTER_KEY)
            .env("ROUTER_DB_PATH", dir.path().join("router.db"))
            .env("ROUTER_BIND", format!("127.0.0.1:{port}"))
            .env("LOG_FORMAT", "json")
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if seed {
            command
                .env("ROUTER_BOOTSTRAP_ADMIN_EMAIL", ADMIN_EMAIL)
                .env("ROUTER_BOOTSTRAP_ADMIN_PASSWORD", ADMIN_PASSWORD);
        }

        let child = command.spawn().expect("spawns the router binary");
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

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("builds a client")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn csrf_from_html(html: &str) -> String {
    let marker = "name=\"_csrf\"";
    let Some(start) = html.find(marker) else {
        return String::new();
    };
    let rest = &html[start + marker.len()..];
    let Some(value_start) = rest.find("value=\"") else {
        return String::new();
    };
    let rest = &rest[value_start + "value=\"".len()..];
    match rest.find('"') {
        Some(end) => rest[..end].to_string(),
        None => String::new(),
    }
}

#[tokio::test]
async fn bootstrap_owner_can_log_in_on_the_real_binary() {
    let server = Server::start(true).await;
    let client = Server::client();

    // Unauthenticated dashboard access redirects.
    let response = client
        .get(format!("{}/", server.base))
        .send()
        .await
        .expect("GET /");
    assert_eq!(response.status().as_u16(), 302);

    let response = client
        .get(format!("{}/login", server.base))
        .send()
        .await
        .expect("GET /login");
    assert_eq!(response.status().as_u16(), 200);
    let csrf_cookie = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .find_map(|v| {
            let raw = v.to_str().ok()?;
            raw.split(';')
                .next()
                .filter(|pair| pair.starts_with("router_csrf="))
                .map(str::to_string)
        })
        .expect("login page sets a CSRF cookie");
    let html = response.text().await.unwrap();
    let csrf = csrf_from_html(&html);
    assert_eq!(csrf, csrf_cookie.trim_start_matches("router_csrf="));
    assert!(!html.contains(ADMIN_PASSWORD), "no password in the page");

    let response = client
        .post(format!("{}/login", server.base))
        .header(reqwest::header::COOKIE, &csrf_cookie)
        .form(&[
            ("email", ADMIN_EMAIL),
            ("password", ADMIN_PASSWORD),
            ("_csrf", csrf.as_str()),
        ])
        .send()
        .await
        .expect("POST /login");
    assert_eq!(response.status().as_u16(), 302, "login redirects");
    let session = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .find_map(|v| {
            let raw = v.to_str().ok()?;
            raw.split(';')
                .next()
                .filter(|pair| pair.starts_with("router_session="))
                .map(str::to_string)
        })
        .expect("login sets the session cookie");
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert_eq!(location, "/");

    let dashboard = client
        .get(format!("{}/", server.base))
        .header(reqwest::header::COOKIE, &session)
        .send()
        .await
        .expect("GET / with the session");
    assert_eq!(dashboard.status().as_u16(), 200);
    let html = dashboard.text().await.unwrap();
    assert!(html.contains("Tổng quan"), "dashboard renders");
    assert!(html.contains(ADMIN_EMAIL));
    // The bootstrap password hash is never echoed, and neither is the master key.
    assert!(!html.contains("$argon2id$"));
    assert!(!html.contains(MASTER_KEY));
}

#[tokio::test]
async fn a_short_bootstrap_password_refuses_to_start() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut child = Command::new(bin())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("ROUTER_MASTER_KEY", MASTER_KEY)
        .env("ROUTER_DB_PATH", dir.path().join("router.db"))
        .env("ROUTER_BIND", "127.0.0.1:0")
        .env("ROUTER_BOOTSTRAP_ADMIN_EMAIL", ADMIN_EMAIL)
        .env("ROUTER_BOOTSTRAP_ADMIN_PASSWORD", "short")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawns the router binary");

    let status = wait_with_timeout(&mut child, Duration::from_secs(20));
    let code = status.expect("the process must exit on its own").code();
    assert_eq!(code, Some(1), "a weak owner password must exit 1");

    let stderr = read_child_output(&mut child);
    assert!(
        stderr.contains("ROUTER_BOOTSTRAP_ADMIN_PASSWORD"),
        "stderr must name the variable: {stderr}"
    );
    assert!(
        !stderr.contains("short"),
        "stderr must not echo the value: {stderr}"
    );
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("waits on child") {
            Some(status) => return Some(status),
            None if Instant::now() >= deadline => return None,
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Everything the child wrote. `tracing_subscriber` writes to stdout, startup
/// failures to stderr, so an assertion about "what an operator sees in the
/// container log" must read both.
fn read_child_output(child: &mut Child) -> String {
    let mut out = String::new();
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Both values in the environment must never reach the log: an operator pastes
/// container logs into tickets.
#[tokio::test]
async fn the_bootstrap_password_is_not_logged() {
    let dir = tempfile::TempDir::new().unwrap();
    let port = free_port();
    let mut child = Command::new(bin())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("ROUTER_MASTER_KEY", MASTER_KEY)
        .env("ROUTER_DB_PATH", dir.path().join("router.db"))
        .env("ROUTER_BIND", format!("127.0.0.1:{port}"))
        .env("LOG_FORMAT", "json")
        .env("RUST_LOG", "info")
        .env("ROUTER_BOOTSTRAP_ADMIN_EMAIL", ADMIN_EMAIL)
        .env("ROUTER_BOOTSTRAP_ADMIN_PASSWORD", ADMIN_PASSWORD)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawns the router binary");

    // Wait for readiness, then stop it and read everything it wrote.
    let base = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(response) = reqwest::get(format!("{base}/readyz")).await {
            if response.status().is_success() {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "router did not become ready");

    let pid = child.id().to_string();
    let _ = Command::new("kill").args(["-TERM", &pid]).status();
    let _ = wait_with_timeout(&mut child, Duration::from_secs(15));

    let log = read_child_output(&mut child);
    assert!(
        log.contains("created the bootstrap owner"),
        "the bootstrap must be logged (without secrets): {log}"
    );
    assert!(!log.contains(ADMIN_PASSWORD), "password in the log: {log}");
    assert!(!log.contains(MASTER_KEY), "master key in the log: {log}");
}
