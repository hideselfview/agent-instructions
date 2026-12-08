//! The `[patch]` settings a `builds cargo` run gives cargo, and the cargo
//! runs of the programs it starts before cargo.
//!
//! A run may take a dependency from another source than its manifests name
//! with `--config 'patch."<source>".<crate>.path="…"'`, and its Cargo.lock
//! then names the patched sources: coven's `tools/typed-lints/clippy.sh
//! --unused-pub --with <app>` updates the app's lock with coven's crates
//! from its own checkout, builds the app with the same patches, and puts the
//! app's lock back. Every build runs with `--locked` (cargo_run.rs), so a
//! cargo run against that lock without the patches fails, as it would rewrite
//! the lock. A program the run starts before cargo, such as the build of a
//! tool whose key hashes Cargo.lock (built_tools.rs), runs `builds cargo`
//! against the same lock, so the run gives it its patches in `VARIABLE`
//! (`cargo_place::of_run`), and a `builds cargo` in the same checkout adds
//! them to its own arguments. A `builds cargo` in another checkout or in a
//! folder that is none, such as a tool's build of sources it fetched, builds
//! against another lock and takes none.

use std::path::Path;

use crate::fail;
use crate::fail::Result;

/// The variable that gives a program a run starts before cargo the run's
/// checkout and its patches: the checkout's top folder on the first line,
/// then one `--config` value on each line.
pub const VARIABLE: &str = "BUILDS_CARGO_PATCHES";

/// The values of <args>' `--config` arguments, before any `--`, that set a
/// key under `patch.`, in their order.
pub fn of_args(args: &[String]) -> Vec<String> {
    let mut patches = Vec::new();
    let mut words = args.iter().take_while(|arg| *arg != "--");
    while let Some(word) = words.next() {
        let value = match word.strip_prefix("--config=") {
            Some(value) => value,
            None if word == "--config" => match words.next() {
                Some(value) => value.as_str(),
                None => break,
            },
            None => continue,
        };
        if value.trim_start().starts_with("patch.") {
            patches.push(value.to_string());
        }
    }
    patches
}

/// The variable that gives the programs a run in the checkout at <top>
/// starts before cargo the run's <patches>; None when the run has none.
/// Fails on a top folder or a patch with a line break, which the
/// variable's lines cannot carry.
pub fn variable(top: &Path, patches: &[String]) -> Result<Option<(&'static str, String)>> {
    if patches.is_empty() {
        return Ok(None);
    }
    let top = top.to_string_lossy();
    if let Some(line) = std::iter::once(top.as_ref())
        .chain(patches.iter().map(String::as_str))
        .find(|line| line.contains('\n'))
    {
        fail!(
            "{VARIABLE} gives each patch of a cargo run on a line of its own, and {line:?} has a line break"
        );
    }
    let mut value = top.into_owned();
    for patch in patches {
        value.push('\n');
        value.push_str(patch);
    }
    Ok(Some((VARIABLE, value)))
}

/// The patches that <value>, the variable a run gave, gives a run in the
/// checkout at <top>: none when it names another checkout.
pub fn inherited(value: &str, top: &Path) -> Vec<String> {
    let mut lines = value.lines();
    if lines.next() != Some(top.to_string_lossy().as_ref()) {
        return Vec::new();
    }
    lines.map(str::to_string).collect()
}

/// <args> with a `--config` argument for each of <patches>, before any
/// `--`.
pub fn with(args: &[String], patches: &[String]) -> Vec<String> {
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let mut joined = args[..end].to_vec();
    for patch in patches {
        joined.push("--config".to_string());
        joined.push(patch.clone());
    }
    joined.extend_from_slice(&args[end..]);
    joined
}

#[cfg(test)]
#[path = "cargo_patches_tests.rs"]
mod tests;
