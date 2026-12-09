//! The cargo setting that has each process a `builds cargo` run starts from
//! the code it built take a core token (token.rs), and each test program
//! that `cargo test` runs a token for each of its threads (test_threads.rs).
//!
//! cargo and cargo-nextest run every test, benchmark and `cargo run` binary
//! through the target runner when one is set, and run no build script or
//! procedural macro through it: those run on the host as part of a compile,
//! and the compiler's own token covers them. A `--config` argument names the
//! runner as `builds token --`, so a repo changes nothing, and `cfg(all())`
//! names every target without naming the host's triple. cargo refuses a
//! second runner for the same target, so the setting is made on macOS only:
//! bae's Linux runner (a `cfg(target_os = "linux")` table in its
//! .cargo/config.toml) stays the only one there, and only Macs have a token
//! pool.

/// The `--config` words that give <subcommand>'s test processes a token,
/// none for a subcommand that runs no program of the repo's. `cargo test`
/// runs each test program once, with its tests on many threads, so its
/// runner takes a token for each thread (`builds token --test-threads`);
/// nextest runs each test in a process of its own, which takes one.
pub fn config(subcommand: &[String], builds: &std::path::Path) -> Vec<String> {
    if !cfg!(target_os = "macos") || !runs_programs(subcommand) {
        return Vec::new();
    }
    // JSON strings are valid TOML strings.
    let quoted = |text: &str| serde_json::Value::from(text).to_string();
    let threads = if matches!(subcommand, [one] if one == "test") {
        format!(" {},", quoted(crate::test_threads::FLAG))
    } else {
        String::new()
    };
    vec![
        "--config".to_string(),
        format!(
            "target.'cfg(all())'.runner=[{}, \"token\",{threads} \"--\"]",
            quoted(&builds.to_string_lossy())
        ),
    ]
}

/// Whether the subcommand runs binaries it built: tests, benchmarks, `run`,
/// and nextest's run and list (which lists tests by running each binary).
fn runs_programs(subcommand: &[String]) -> bool {
    match subcommand {
        [one] => matches!(one.as_str(), "test" | "bench" | "run"),
        [first, second] => first == "nextest" && matches!(second.as_str(), "run" | "list"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn only_a_subcommand_that_runs_the_repos_programs_gets_the_runner() {
        let builds = std::path::Path::new("/opt/builds");
        if cfg!(target_os = "macos") {
            assert_eq!(
                config(&words(&["test"]), builds),
                [
                    "--config",
                    r#"target.'cfg(all())'.runner=["/opt/builds", "token", "--test-threads", "--"]"#
                ]
            );
        }
        for run in [
            &["bench"][..],
            &["run"],
            &["nextest", "run"],
            &["nextest", "list"],
        ] {
            let config = config(&words(run), builds);
            if cfg!(target_os = "macos") {
                assert_eq!(
                    config,
                    [
                        "--config",
                        r#"target.'cfg(all())'.runner=["/opt/builds", "token", "--"]"#
                    ],
                    "{run:?}"
                );
            } else {
                assert!(config.is_empty());
            }
        }
        for other in [
            &["build"][..],
            &["check"],
            &["clippy"],
            &["doc"],
            &["install"],
            &["nextest", "archive"],
        ] {
            assert!(config(&words(other), builds).is_empty(), "{other:?}");
        }
    }

    #[test]
    fn a_path_with_a_quote_stays_one_toml_string() {
        if cfg!(target_os = "macos") {
            let config = config(&words(&["run"]), std::path::Path::new("/a\"b/builds"));
            assert!(config[1].contains(r#"["/a\"b/builds", "token", "--"]"#));
        }
    }
}
