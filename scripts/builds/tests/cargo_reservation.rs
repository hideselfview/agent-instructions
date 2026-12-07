//! A whole `builds cargo` run on this machine: every program it starts, before
//! cargo and as cargo, runs in the run's reservation, so the `builds cargo`
//! that such a program runs, as a tool's build does, compiles inside it.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

mod common;

/// Writes <body> as the shell script <path>, which each user can run.
fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn every_program_a_run_starts_gets_its_cores_and_may_run_builds_cargo() {
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!(
            "builds-test-cargo-reservation-{}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    let top = dir.join("demo");
    std::fs::create_dir_all(top.join("proofs")).unwrap();
    let git = Command::new("git").args(["init", "-q"]).arg(&top).status();
    assert!(git.unwrap().success());
    let seen = dir.join("seen");
    // Each program adds a line: its name, its cores, its reservation,
    // whether it was asked to measure its cargo, and what else it sees of
    // what the run was told: its host, the program before cargo and the Lean
    // runner.
    let says = |name: &str| {
        format!(
            "echo {name} \"$BUILDS_CORES\" \"$BUILDS_RESERVATION\" \"${{BUILDS_CARGO_MEASURE-no}}\" \"${{BUILDS_CARGO_HOST-no}},${{BUILDS_CARGO_BEFORE-no}},${{BUILDS_CARGO_LEAN-no}}\" >> '{}'\n",
            seen.display()
        )
    };
    std::fs::write(
        top.join(".build-dirs"),
        "target 1G\nprepare prepare.sh\ntool lints tool.sh built\n",
    )
    .unwrap();
    script(&top.join("prepare.sh"), &says("prepare"));
    script(
        &top.join("tool.sh"),
        &format!(
            "case \"$1\" in\nkey) echo tc1 src1 ;;\nbuild)\n{}\"$BUILDS\" cargo build || exit 1\nprintf '#!/bin/sh\\n' > \"$2/check\"\nchmod +x \"$2/check\"\n;;\nesac\n",
            says("tool")
        ),
    );
    script(&top.join("before.sh"), &says("before"));
    script(
        &dir.join("home/.elan/bin/lake"),
        &format!("{}touch runner\necho runner\n", says("lake")),
    );
    script(
        &dir.join("bin/cargo"),
        &format!(
            "case \"$1\" in\nbuild) {} ;;\ntest) {} ;;\nesac\n",
            says("tool-cargo").trim(),
            says("cargo").trim()
        ),
    );

    let mut command = common::builds(&dir);
    let builds = command.get_program().to_owned();
    let path = std::env::join_paths(
        std::iter::once(dir.join("bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = command
        .current_dir(&top)
        .env("PATH", path)
        .env("BUILDS", builds)
        .env("BUILDS_LISTS", dir.join("lists"))
        // What a run on another machine asks of the run it starts here.
        .env("BUILDS_CARGO_HOST", "local")
        .env("BUILDS_CARGO_MEASURE", "1")
        .env("BUILDS_CARGO_BEFORE", "before.sh")
        .env("BUILDS_CARGO_LEAN", "RUNNER=proofs:runner")
        .args(["cargo", "--cores", "2", "test"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let seen = std::fs::read_to_string(&seen).unwrap();
    let lines: Vec<Vec<&str>> = seen
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    let names: Vec<&str> = lines.iter().map(|words| words[0]).collect();
    // The tool's own `builds cargo` runs the checkout's prepare program too,
    // and neither the program before cargo nor the Lean runner of the run
    // that started the tool's build.
    assert_eq!(
        names,
        [
            "prepare",
            "tool",
            "prepare",
            "tool-cargo",
            "before",
            "lake",
            "cargo"
        ],
        "{seen}"
    );
    let reservation = lines[0].get(2).copied();
    for words in &lines {
        assert_eq!(words.get(1), Some(&"2"), "{seen}");
        assert_eq!(words.get(2).copied(), reservation, "{seen}");
        // What the run was told to do is for builds alone.
        assert_eq!(words.get(3), Some(&"no"), "{seen}");
        if words[0].ends_with("cargo") {
            assert_eq!(words.get(4), Some(&"no,no,no"), "{seen}");
        }
    }
    assert!(reservation.is_some(), "{seen}");
    std::fs::remove_dir_all(&dir).unwrap();
}
