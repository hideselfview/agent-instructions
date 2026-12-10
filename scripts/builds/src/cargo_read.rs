//! `builds cargo` for the subcommands that only read the workspace, such as
//! `builds cargo tree` and `builds cargo metadata`.
//!
//! A read builds nothing, so it runs cargo on this Mac in the working
//! directory with `--locked`. cargo resolves the workspace for a read as for
//! a build, and without `--locked` it rewrites a Cargo.lock that disagrees
//! with the manifests; with it, the read fails at the cause and the checkout
//! keeps the commit's lock.

use std::path::Path;

use crate::cargo::locked_flag;
use crate::fail::Result;

/// cargo's subcommands that read the workspace and its lock and write
/// nothing.
pub const SUBCOMMANDS: [&str; 5] = [
    "tree",
    "metadata",
    "locate-project",
    "pkgid",
    "verify-project",
];

/// Runs `cargo <args>`, a read, on this Mac in <dir>, with `--locked`
/// (`locked_flag`), and exits with cargo's status.
pub fn run(dir: &Path, args: &[String]) -> Result<()> {
    let locked: Vec<String> = std::iter::once(args[0].clone())
        .chain(locked_flag(args).map(str::to_string))
        .chain(args[1..].iter().cloned())
        .collect();
    crate::cargo::run_as_given(dir, &locked)
}
