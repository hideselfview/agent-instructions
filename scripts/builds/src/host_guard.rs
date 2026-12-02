//! A build's hold on its app checkout's build guard on a host. A prune, the
//! floor and a relief leave the build files of a checkout alone while a
//! process holds the guard of its build root shared (`units::hold_guard`). A
//! build in an app checkout on a host runs its steps through separate ssh
//! commands, so between them nothing holds the guard there: the build keeps
//! one ssh connection to the host that runs `builds __hold-guard <folder>`,
//! which holds the guard of the checkout in <folder> until the connection
//! ends, however it ends.
//!
//! The connection starts once the build has made the checkout on the host
//! and switched it to the build's commit (`RemoteApp::switch_to`): a new
//! checkout has no folder, no git checkout and no build root before.

use std::path::Path;

use crate::awake::{HELD, HostHold};
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Result};
use crate::host::{Host, Ssh, sh_quote};
use crate::places::Places;

/// The command line word that makes builds hold a checkout's guard.
pub const COMMAND: &str = "__hold-guard";

/// Connects to <host> and has it hold the build guard of its checkout in the
/// folder <worktree> until the returned connection is dropped.
pub fn start(ssh: &Ssh, host: &Host, worktree: &str) -> Result<HostHold> {
    let script = format!(
        "exec \"$HOME/.local/bin/builds\" {COMMAND} {}",
        sh_quote(worktree)
    );
    HostHold::open(
        ssh,
        host,
        &script,
        "holds the build guard of the checkout on host {}",
    )
}

/// `builds __hold-guard <folder>`: takes the guard of the build root of the
/// checkout in <worktree> shared, writes `HELD` and a newline to <out>, and
/// holds the guard until <input> ends. Fails when the checkout has no build
/// root here, since the build's files would then be open to a prune.
pub fn hold(
    places: &Places,
    worktree: &Path,
    input: &mut dyn std::io::Read,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    let checkout = Checkout::find(&worktree.to_string_lossy())?;
    let Some(_guard) = crate::units::hold_guard(places, Some(&checkout))? else {
        fail!(
            "{} has no build root at {}, so there is no guard to hold",
            worktree.display(),
            checkout.build_root(places).display()
        );
    };
    writeln!(out, "{HELD}")
        .and_then(|()| out.flush())
        .context(|| "Builds could not say that it holds the checkout's guard".into())?;
    std::io::copy(input, &mut std::io::sink()).context(|| {
        "Builds could not read the connection that holds the checkout's guard".into()
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "host_guard_tests.rs"]
mod tests;
