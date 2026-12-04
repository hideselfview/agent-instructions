//! The one way builds' integration tests start the builds under test
//! (`builds`), with the stand-in system that builds runs the OS's programs
//! from (`system`).

use std::path::{Path, PathBuf};
use std::process::Command;

/// The variables a test's builds keeps from the test's own environment: the
/// programs on PATH, the temporary folder, which Chrome reads from its own
/// variable (tests/no-machine-temp.sh), and the Rust toolchain that
/// `builds cargo` runs. Every other variable, such as a caller's session or
/// agent, or a CARGO_* setting of the test run, never reaches it.
const KEPT: [&str; 6] = [
    "PATH",
    "TMPDIR",
    "MAC_CHROMIUM_TMPDIR",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "CARGO_HOME",
];

/// The builds under test, run for the test whose folder is <dir> (`command`).
pub fn builds(dir: &Path) -> Command {
    command(env!("CARGO_BIN_EXE_builds"), dir)
}

/// <program> run for the test whose folder is <dir>, in the environment of
/// every builds that the test runs: cleared but `KEPT`, with its home, build
/// volume and stand-in for the machine's temporary folders, folders `home`,
/// `volume` and `temp` in <dir> that this makes, and the stand-in system
/// `system` names. A test sets the variables it needs beyond these on the
/// command.
pub fn command(program: &str, dir: &Path) -> Command {
    for folder in ["home", "volume", "temp"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    stamp_state(dir);
    let mut command = Command::new(program);
    command.env_clear();
    for name in KEPT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("HOME", dir.join("home"))
        .env("BUILDS_ROOT", dir.join("volume"))
        .env("BUILDS_TEMP", dir.join("temp"))
        .env("BUILDS_SYSTEM", system(dir));
    command
}

/// Stamps the state in the home of the test whose folder is <dir> with the
/// format of the builds under test, as an install does, so that the commands
/// that read the state find it in their program's format.
fn stamp_state(dir: &Path) {
    let source = include_str!("../../src/install_gate.rs");
    let format = source
        .split("pub const FORMAT: u32 = ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .expect("install_gate.rs declares FORMAT");
    // The install folder is beside the lists folder: under the home, or
    // beside the `lists` folder that a test names in BUILDS_LISTS.
    for install in [
        dir.join("home/Library/Application Support/builds/install"),
        dir.join("install"),
    ] {
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("format"), format!("{format}\n")).unwrap();
    }
}

/// The stand-in system of the test whose folder is <dir>, `<dir>/system`:
/// builds runs each program of its table from there, refuses one the folder
/// lacks, and writes each power assertion it takes and releases to the file
/// `power` there, a line each. Unless the test wrote its own, its `lsof` says
/// that no process holds a file open or listens on a port.
pub fn system(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let folder = dir.join("system");
    let lsof = folder.join("lsof");
    if !lsof.exists() {
        std::fs::create_dir_all(&folder).unwrap();
        let writing = folder.join("lsof.writing");
        std::fs::write(&writing, "#!/bin/sh\ncase \"$*\" in *-i*) exit 1;; esac\n").unwrap();
        std::fs::set_permissions(&writing, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&writing, &lsof).unwrap();
    }
    folder
}

/// <config>, a test repo's `.app-build`, with the `cores` line that each of
/// its `step`, `test` and `shots` lines needs, booking 1 core. Only the app
/// build tests use it, and each test binary compiles this module whole.
#[allow(dead_code)]
pub fn with_cores(config: &str) -> String {
    let mut cores = String::new();
    for line in config.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            ["step", _, name, ..] => cores += &format!("cores step {name} 1\n"),
            [kind @ ("test" | "shots"), lane, ..] => cores += &format!("cores {kind} {lane} 1\n"),
            _ => {}
        }
    }
    format!("{config}{cores}")
}
