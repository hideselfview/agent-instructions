//! `builds cargo`: cargo's update of Cargo.lock (cargo_update.rs) and the
//! subcommands that only read the workspace (cargo_read.rs), each run as
//! given on this Mac. builds builds and tests through Bazel (bazel.rs), so
//! every other subcommand fails, naming `builds bazel`.

use std::path::Path;

use crate::checkout::Checkout;
use crate::fail::{Context, Fail, Result};
use crate::places::Places;

/// `builds cargo <args>`: an update or a read, after the toolchain that the
/// working folder's checkout pins is in place; any other subcommand fails.
pub fn cmd_cargo(system: &crate::system::System, args: &[String]) -> Result<()> {
    let read = |word: &str| crate::cargo_read::SUBCOMMANDS.contains(&word);
    match args.first().map(String::as_str) {
        Some("update") => {}
        Some(word) if read(word) => {}
        _ => return Err(crate::bazel::no_longer_builds("cargo", "")),
    }
    let dir = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    if let Some(checkout) = Checkout::at_keeping_env(&dir)? {
        crate::rust_toolchain::ensure_in(&Places::from_env()?, system, &checkout.top, &dir)?;
    }
    match args[0].as_str() {
        "update" => crate::cargo_update::run(&dir, args),
        _ => crate::cargo_read::run(&dir, args),
    }
}

/// `--locked`, which has cargo fail on a Cargo.lock that disagrees with the
/// manifests instead of rewriting it, unless cargo's own arguments in <args>
/// (those before any `--`) hold it already, or `--frozen`, which implies it.
/// Every read (cargo_read.rs) runs locked, so none changes the commit it
/// runs on: a commit whose lock is stale fails at the cause, and the checkout
/// keeps the commit's lock.
pub fn locked_flag(args: &[String]) -> Option<&'static str> {
    let mut cargos = args.iter().take_while(|arg| *arg != "--");
    if cargos.any(|arg| arg == "--locked" || arg == "--frozen") {
        None
    } else {
        Some("--locked")
    }
}

/// Runs `cargo <args>` as given on this Mac in <dir>, for a subcommand that
/// builds nothing, and exits with cargo's status.
pub fn run_as_given(dir: &Path, args: &[String]) -> Result<()> {
    let status = std::process::Command::new("cargo")
        .args(args)
        .current_dir(dir)
        .status()
        .context(|| "running cargo".to_string())?;
    match crate::fail::exit_code(status) {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}
