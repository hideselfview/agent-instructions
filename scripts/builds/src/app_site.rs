//! The tree one app's build runs in (app_build.rs). On this Mac it is the
//! worktree the build was asked from, when that worktree is a side worktree
//! of the repo on the commit with nothing changed: the steps build into its
//! own build folders on /Volumes/Builds, and builds never switches it or
//! changes its files. Otherwise, and for the runs of the merge base that the
//! shots compare with, it is this Mac's job worktree of that checkout
//! (remote.rs `claim_here`): `~/dev/<repo>-worktrees/remote-<name>`, which
//! builds checks the commit out in. On another Mac it is that Mac's job
//! worktree of the checkout, whose git runs there over ssh (app_remote.rs).

use std::path::{Path, PathBuf};

use crate::app_config::{run_git, switch_to};
use crate::app_remote::{RemoteApp, fetched_local_source};
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::Result;
use crate::host::{Ssh, output_of};
use crate::lane::Lane;
use crate::places::Places;
use crate::roots::Changed;
use crate::side_git::{UNCOMMITTED_STATUS, paths_in_status};
use crate::system::System;

/// A tree on this Mac that an app's build runs in.
pub struct LocalTree {
    pub top: PathBuf,
    /// The file Xcode reads its settings from for builds in the tree
    /// (xcode_cache.rs).
    pub settings: PathBuf,
    /// The programs that act on this Mac (system.rs).
    pub system: System,
    /// The claim on a job worktree, which builds switches; None for the
    /// worktree the build was asked from, which it never switches.
    claim: Option<LocalClaim>,
}

/// The claim on this Mac's job worktree, released when it drops.
struct LocalClaim {
    places: Places,
    ssh: Ssh,
    repo: String,
    id: String,
    top: String,
}

impl Drop for LocalClaim {
    fn drop(&mut self) {
        if let Err(error) =
            crate::remote::release_here(&self.places, &self.ssh, &self.repo, &self.top, &self.id)
        {
            crate::output::note(error.text());
        }
    }
}

/// The tree an app's build runs in, on this Mac or on another.
pub enum Site {
    Local(LocalTree),
    Remote(RemoteApp),
}

/// Why the worktree the build was asked from cannot be the tree of a build
/// of <sha>, or None when it can: it is a side worktree of <repo> on <sha>
/// with no change git sees. The person's main checkout is never one.
pub fn why_not_own(checkout: &Checkout, repo: &str, sha: &str) -> Result<Option<String>> {
    if checkout.repo() != repo {
        return Ok(Some(format!("it is a checkout of {}", checkout.repo())));
    }
    if checkout.is_main() {
        return Ok(Some(
            "it is the main checkout, where no agent builds".to_string(),
        ));
    }
    let head = run_git(&checkout.top, &["rev-parse", "HEAD"])?;
    if head.trim() != sha {
        return Ok(Some(format!("it is on {}, not on {sha}", head.trim())));
    }
    let changed = paths_in_status(&run_git(&checkout.top, &UNCOMMITTED_STATUS)?);
    if !changed.is_empty() {
        return Ok(Some(format!(
            "it has changes that no commit holds: {}",
            changed.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(None)
}

impl Site {
    /// The worktree <checkout> the build was asked from, which `why_not_own`
    /// let through; its build root goes in <changed>.
    pub fn own(places: &Places, ssh: &Ssh, checkout: &Checkout, changed: &Changed) -> Result<Self> {
        changed.add(checkout.build_root(places));
        let settings = crate::xcode_cache::settings_for(places, ssh.system(), &checkout.top)?;
        Ok(Site::Local(LocalTree {
            top: checkout.top.clone(),
            settings,
            system: ssh.system().clone(),
            claim: None,
        }))
    }

    /// This Mac's job worktree of the checkout <source> of <repo>, claimed
    /// with <sha> checked out and prepared (remote.rs `claim_here`); its build
    /// root goes in <changed>.
    pub fn job_here(
        places: &Places,
        ssh: &Ssh,
        (repo, source): (&str, &Path),
        sha: &str,
        changed: &Changed,
    ) -> Result<Self> {
        let pinned = crate::remote::pinned_name(source)?;
        let (top, id) = crate::remote::claim_here(
            places,
            ssh,
            (repo, &pinned),
            sha,
            crate::setup::Prepare::Yes,
        )?;
        // Made before the settings, so that a failure releases the claim.
        let claim = LocalClaim {
            places: places.clone(),
            ssh: ssh.clone(),
            repo: repo.to_string(),
            id,
            top: top.clone(),
        };
        let top = PathBuf::from(top);
        changed.add(places.checkout_root(repo, crate::checkout::file_name(&top)));
        let settings = crate::xcode_cache::settings_for(places, ssh.system(), &top)?;
        Ok(Site::Local(LocalTree {
            top,
            settings,
            system: ssh.system().clone(),
            claim: Some(claim),
        }))
    }

    /// The tree's folder name on its Mac.
    pub fn name(&self) -> String {
        match self {
            Site::Local(tree) => crate::checkout::file_name(&tree.top),
            Site::Remote(remote) => remote.name(),
        }
    }

    /// Whether builds switches the tree to the commits it builds: a job
    /// worktree, not the worktree the build was asked from.
    pub fn switches(&self) -> bool {
        match self {
            Site::Local(tree) => tree.claim.is_some(),
            Site::Remote(_) => true,
        }
    }

    /// The folder on this Mac that holds the repo's commits, after a fetch
    /// from origin: the tree itself here, or `local_source` for a tree on a
    /// host, whose clone gets commits only from this Mac.
    pub fn fetched_source(&self, places: &Places, repo: &str) -> Result<PathBuf> {
        match self {
            Site::Local(tree) => {
                run_git(&tree.top, &["fetch", "-q", "origin"])?;
                Ok(tree.top.clone())
            }
            Site::Remote(_) => fetched_local_source(places, repo),
        }
    }

    /// What <script> printed, run with `sh` on the tree's host (in no
    /// tree); a failure says <what> and what the script wrote to stderr.
    fn print_of(&self, script: &str, what: &str) -> Result<String> {
        match self {
            Site::Local(tree) => crate::host::output_here(&tree.system, script, what),
            Site::Remote(remote) => remote.on_host(script, what),
        }
    }

    /// The environment <lane>'s shots are drawn in (app_platform.rs), read
    /// now from the host that takes them, or why that host cannot build the
    /// app: the tree's host, or this Mac for an app in the simulator of a
    /// tree on a host that keeps no simulator devices, whose steps in the
    /// simulator run here (app_build.rs `DeviceCopy`).
    pub fn environment(&self, lane: Lane) -> Result<crate::app_platform::Reading> {
        let platform = crate::app_platform::of(lane);
        match self {
            Site::Remote(remote) if platform.uses_simulator() && !remote.keeps_simulators() => {
                let system = remote.ssh().system();
                platform
                    .environment(&mut |script, what| crate::host::output_here(system, script, what))
            }
            _ => platform.environment(&mut |script, what| self.print_of(script, what)),
        }
    }

    /// Starts Chrome on the tree's host with the build's programs (`builds
    /// shots chrome`, host_chrome.rs) and says how it came out.
    pub fn chrome_start(
        &mut self,
        programs: &crate::programs::Pinned,
    ) -> std::result::Result<crate::host_chrome::Start, String> {
        const WHAT: &str = "starting Chrome";
        let said = match self {
            Site::Local(..) => {
                let mut command =
                    std::process::Command::new(crate::this_program().map_err(|e| e.text())?);
                command.args(["shots", "chrome"]);
                output_of(command, WHAT)?
            }
            Site::Remote(remote) => remote.start_chrome(programs).map_err(|e| e.text())?,
        };
        crate::host_chrome::parse(&said)
    }

    /// The commit the tree is on.
    pub fn head(&mut self) -> Result<String> {
        Ok(self.git(None, &["rev-parse", "HEAD"])?.trim().to_string())
    }

    /// The tree's folder, as a message shows it.
    pub fn shown(&self) -> String {
        match self {
            Site::Local(tree) => tree.top.display().to_string(),
            Site::Remote(remote) => format!("{} on host {}", remote.locate(), remote.host.name),
        }
    }

    /// What `git <args>` printed in the tree, run with the index file
    /// <index> when given.
    pub fn git(&mut self, index: Option<&str>, args: &[&str]) -> Result<String> {
        match self {
            Site::Local(tree) => crate::app_config::git_in(&tree.top, index, args),
            Site::Remote(remote) => remote.git(index, args),
        }
    }

    /// The paths `git status` names in the tree: changed, staged and
    /// untracked files alike.
    pub fn changes(&mut self) -> Result<Vec<String>> {
        Ok(paths_in_status(&self.git(None, &UNCOMMITTED_STATUS)?)
            .into_iter()
            .collect())
    }

    /// Puts a job worktree back on its commit: the commit's files over every
    /// change, and no file that git neither tracks nor ignores. The worktree
    /// the build was asked from is never put back: its changes may be its
    /// agent's.
    pub fn put_back(&mut self) -> Result<()> {
        match self {
            Site::Local(LocalTree {
                claim: None, top, ..
            }) => fail!(
                "builds never puts back {}, the worktree the build was asked from",
                top.display()
            ),
            Site::Local(tree) => switch_to(&tree.top, "HEAD"),
            Site::Remote(remote) => {
                remote.git(None, &["checkout", "-q", "--detach", "--force", "HEAD"])?;
                remote.git(None, &["clean", "-q", "-f", "-d"]).map(|_| ())
            }
        }
    }
}
