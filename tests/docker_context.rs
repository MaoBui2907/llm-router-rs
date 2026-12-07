//! The build-time inputs of the container image must actually be shipped.
//!
//! The first attempt at T2 failed for a reason no unit test could see:
//! `Dockerfile` copied `src` and `migrations` but not `askama.toml`, so inside
//! the image askama fell back to `./templates` and `cargo build` died with
//! `template "models/list.html" not found in directories ["/build/templates"]`.
//! Building from `git archive` of the copied paths reproduces it exactly.
//!
//! Since HYP-402 no CI job runs `docker compose up` any more, so this test is
//! the *only* automated guard left for the copy list — the real image build (and
//! a manual `docker compose up` after deploy) is where a miss now surfaces.
//!
//! Docker is not available in every sandbox, so this test asserts the invariant
//! that failure violated instead: every path the compiler reads at build time is
//! on the Dockerfile's copy list, and `.dockerignore` does not exclude it.

use std::collections::BTreeSet;
use std::path::Path;

fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(manifest_dir().join(rel))
        .unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

/// The `COPY <src>… <dest>` sources of the **builder** stage.
fn dockerfile_copies() -> Vec<String> {
    let dockerfile = read("Dockerfile");
    let builder = dockerfile
        .split("FROM ")
        .nth(1)
        .expect("a builder stage")
        .split("FROM ")
        .next()
        .expect("the builder stage body");
    let mut out = Vec::new();
    for line in builder.lines() {
        let line = line.trim();
        // Optional flags such as `--from=` are irrelevant here.
        let Some(rest) = line.strip_prefix("COPY ") else {
            continue;
        };
        let parts: Vec<&str> = rest.split_whitespace().collect();
        // Last element is the destination; everything before it is a source.
        if parts.len() < 2 {
            continue;
        }
        for source in &parts[..parts.len() - 1] {
            if source.starts_with("--") {
                continue;
            }
            out.push(source.trim_start_matches("./").to_string());
        }
    }
    out
}

fn is_copied(path: &str) -> bool {
    let copies = dockerfile_copies();
    copies.iter().any(|copy| {
        let copy = copy.trim_end_matches('/');
        path == copy || path.starts_with(&format!("{copy}/"))
    })
}

#[test]
fn askama_config_ships_with_the_image() {
    // `askama.toml` is read by the askama derive at compile time. Without it the
    // template dirs are guessed wrong and every `#[template(path = …)]` fails.
    assert!(
        manifest_dir().join("askama.toml").exists(),
        "askama.toml must exist: it is what points askama at src/templates"
    );
    assert!(
        is_copied("askama.toml"),
        "Dockerfile must COPY askama.toml into the builder stage, otherwise the \
         image build fails with 'template \"models/list.html\" not found'. \
         Copies found: {:?}",
        dockerfile_copies()
    );

    // And the directory it names must ship too, or the config points at nothing.
    let askama = read("askama.toml");
    let dirs: BTreeSet<String> = askama
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("dirs"))
        .take_while(|line| !line.trim().ends_with(']') || line.trim_start().starts_with("dirs"))
        .flat_map(|line| {
            line.split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        !dirs.is_empty(),
        "askama.toml must declare at least one template dir"
    );
    for dir in &dirs {
        assert!(
            manifest_dir().join(dir).is_dir(),
            "askama.toml names {dir}, which must exist in the working tree"
        );
        assert!(
            is_copied(dir),
            "Dockerfile must COPY the template dir {dir} into the builder stage"
        );
    }
}

#[test]
fn every_compile_time_input_is_copied_into_the_builder() {
    // `sqlx::migrate!("./migrations")` embeds the SQL files at compile time.
    assert!(
        is_copied("migrations"),
        "Dockerfile must COPY migrations/ into the builder stage"
    );
    // Cargo.lock is what `--locked` checks against.
    assert!(
        is_copied("Cargo.lock"),
        "Dockerfile must COPY Cargo.lock so --locked can be enforced"
    );
    // The source tree itself.
    assert!(is_copied("src"), "Dockerfile must COPY src/");
}

#[test]
fn dockerignore_does_not_exclude_a_build_input() {
    let ignore = read(".dockerignore");
    let patterns: Vec<String> = ignore
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.trim_end_matches('/').to_string())
        .collect();

    // Each build input must survive `.dockerignore`; `**/*.md` in particular
    // must not swallow a template or a migration.
    for path in ["askama.toml", "src/templates", "src/static", "migrations"] {
        for pattern in &patterns {
            let excluded = if let Some(suffix) = pattern.strip_prefix("**/") {
                // `**/*.md` style: matches by extension/name at any depth.
                let file = path.rsplit('/').next().unwrap_or(path);
                suffix.strip_prefix("*.").is_some_and(|ext| {
                    std::path::Path::new(file)
                        .extension()
                        .is_some_and(|actual| actual == ext)
                }) || file == suffix
            } else {
                path == pattern || path.starts_with(&format!("{pattern}/")) || pattern == "*"
            };
            assert!(
                !excluded,
                ".dockerignore pattern '{pattern}' would drop the build input {path}"
            );
        }
    }
}
