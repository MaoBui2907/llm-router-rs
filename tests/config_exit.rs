//! AC-2: a missing or wrong-length `ROUTER_MASTER_KEY` terminates the process
//! with exit code 1 and stderr naming the variable (`docs/tasks.md` T1 AC-2).
//!
//! These run the **real binary**, not a library function: the AC is about
//! process exit, so only a process observation proves it.

use std::process::Command;

/// 32 bytes, base64 — a valid master key (spec §5).
const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_llm-router")
}

fn run_case(env: &[(&str, &str)]) -> (Option<i32>, String) {
    let output = Command::new(bin())
        .env_clear() // isolate from the developer's real environment
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .envs(env.iter().copied())
        .output()
        .expect("binary runs");

    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

#[test]
fn missing_master_key_exits_one_and_names_the_variable() {
    let dir = tempfile::TempDir::new().unwrap();
    let db = dir.path().join("router.db");

    let (code, stderr) = run_case(&[("ROUTER_DB_PATH", db.to_str().unwrap())]);

    assert_eq!(code, Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("ROUTER_MASTER_KEY"),
        "stderr must name the variable, got: {stderr}"
    );
}

#[test]
fn wrong_length_master_key_exits_one_and_names_the_variable() {
    let dir = tempfile::TempDir::new().unwrap();
    let db = dir.path().join("router.db");

    for key in ["0123456789abcdef0123456789abcde", "short"] {
        let (code, stderr) = run_case(&[
            ("ROUTER_MASTER_KEY", key),
            ("ROUTER_DB_PATH", db.to_str().unwrap()),
        ]);

        assert_eq!(code, Some(1), "key {key:?} must be rejected: {stderr}");
        assert!(
            stderr.contains("ROUTER_MASTER_KEY"),
            "stderr must name the variable, got: {stderr}"
        );
        // The value itself must never be echoed back.
        assert!(!stderr.contains(key), "stderr leaked the key: {stderr}");
    }
}

/// CTO review HYP-305: a bare 32-character string is neither base64-of-32-bytes
/// nor 64 hex chars, so it must be rejected at boot — never used as raw key.
#[test]
fn raw_32_character_text_exits_one_and_names_the_variable() {
    let dir = tempfile::TempDir::new().unwrap();
    let db = dir.path().join("router.db");

    for key in [
        "0123456789abcdef0123456789abcdef",
        "AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHH",
    ] {
        assert_eq!(key.len(), 32, "case is about length, not shape");
        let (code, stderr) = run_case(&[
            ("ROUTER_MASTER_KEY", key),
            ("ROUTER_DB_PATH", db.to_str().unwrap()),
        ]);
        assert_eq!(code, Some(1), "key {key:?} must be rejected: {stderr}");
        assert!(
            stderr.contains("ROUTER_MASTER_KEY"),
            "stderr must name the variable, got: {stderr}"
        );
    }
}

#[test]
fn missing_db_path_exits_one_and_names_the_variable() {
    let (code, stderr) = run_case(&[("ROUTER_MASTER_KEY", MASTER_KEY)]);

    assert_eq!(code, Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("ROUTER_DB_PATH"),
        "stderr must name the variable, got: {stderr}"
    );
}

#[test]
fn invalid_log_format_exits_one_and_names_the_variable() {
    let dir = tempfile::TempDir::new().unwrap();
    let db = dir.path().join("router.db");

    let (code, stderr) = run_case(&[
        ("ROUTER_MASTER_KEY", MASTER_KEY),
        ("ROUTER_DB_PATH", db.to_str().unwrap()),
        ("LOG_FORMAT", "yaml"),
    ]);

    assert_eq!(code, Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("LOG_FORMAT"),
        "stderr must name the variable, got: {stderr}"
    );
}
