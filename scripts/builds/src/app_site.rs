//! Where one of a repo's app checkouts is: a worktree on this Mac, or a
//! checkout on a host (app_remote.rs), whose git runs there over ssh. A build
//! runs its steps in it (app_build.rs) and a reset puts it on origin's main
//! (app_reset.rs).

use std::path::PathBuf;

use crate::app_config::{app_checkout_top, checkout_git, resolve_checkout, switch_to};
use crate::app_lock_guard::CheckoutLock;
use crate::app_remote::{RemoteApp, fetched_local_source};
use crate::fail::{Fail, Result};
use crate::host::{Ssh, output_of};
use crate::lane::Lane;
use crate::places::Places;
use crate::roots::Changed;
use crate::side_git::{UNCOMMITTED_STATUS, paths_in_status};
use crate::system::System;

/// One of a repo's app checkouts, on this Mac or on a host.
pub enum Site<'a> {
    /// The checkout's folder here, the file Xcode reads its settings from
    /// for builds in it (xcode_cache.rs), and the programs that act on this
    /// Mac (system.rs).
    Local(PathBuf, PathBuf, CheckoutLock<'a>, System),
    Remote(Box<RemoteApp<'a>>),
}

impl<'a> Site<'a> {
    /// The checkout <entry> of <repo>'s <lane>, which the caller checks a
    /// commit out in: a checkout on this Mac adds its build root to
    /// <changed>.
    pub fn of(
        places: &Places,
        ssh: &Ssh,
        repo: &str,
        lane: Lane,
        entry: &str,
        checkout: CheckoutLock<'a>,
        changed: &Changed,
    ) -> Result<Self> {
        Ok(
            match RemoteApp::find(places, ssh, repo, lane, entry, checkout)? {
                Some(remote) => Site::Remote(Box::new(remote)),
                None => {
                    changed.add(places.checkout_root(repo, entry));
                    let top = app_checkout_top(places, repo, entry)?;
                    let settings = crate::xcode_cache::settings_for(places, ssh.system(), &top)?;
                    Site::Local(top, settings, checkout, ssh.system().clone())
                }
            },
        )
    }

    /// The folder on this Mac that holds the checkout's commits, after a
    /// fetch from origin: the checkout itself here, or `local_source` for a
    /// checkout on a host, whose clone gets commits only from this Mac.
    pub fn fetched_source(&self, places: &Places, repo: &str) -> Result<PathBuf> {
        match self {
            Site::Local(top, _, checkout, _) => {
                checkout_git(top, None, &["fetch", "-q", "origin"], *checkout)?;
                Ok(top.clone())
            }
            Site::Remote(_) => fetched_local_source(places, repo),
        }
    }

    /// What <script> printed, run with `sh` on the checkout's host (in no
    /// checkout); a failure says <what> and what the script wrote to stderr.
    fn print_of(&self, script: &str, what: &str) -> Result<String> {
        match self {
            Site::Local(.., system) => output_of(system.sh(script), what).map_err(Fail::Message),
            Site::Remote(remote) => remote.on_host(script, what),
        }
    }

    /// The environment <lane>'s shots are drawn in (app_platform.rs), read
    /// now from the host that takes them, or why that host cannot build the
    /// lane: the checkout's host, or this Mac for a lane in the simulator of
    /// a checkout on a host that keeps no simulator devices, whose steps in
    /// the simulator run here (app_build.rs `DeviceCopy`).
    pub fn environment(&self, lane: Lane) -> Result<crate::app_platform::Reading> {
        let platform = crate::app_platform::of(lane);
        match self {
            Site::Remote(remote) if platform.uses_simulator() && !remote.keeps_simulators()? => {
                let system = remote.ssh().system();
                platform.environment(&mut |script, what| {
                    output_of(system.sh(script), what).map_err(Fail::Message)
                })
            }
            _ => platform.environment(&mut |script, what| self.print_of(script, what)),
        }
    }

    /// Starts Chrome on the checkout's host with the build's programs
    /// (`builds shots chrome`, host_chrome.rs) and says how it came out.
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

    /// The commit the checkout is on.
    pub fn head(&mut self) -> Result<String> {
        match self {
            Site::Local(top, _, checkout, _) => resolve_checkout(top, "HEAD", *checkout),
            Site::Remote(remote) => remote.head(),
        }
    }

    /// The checkout's folder, as a message shows it.
    pub fn shown(&mut self) -> Result<String> {
        Ok(match self {
            Site::Local(top, ..) => top.display().to_string(),
            Site::Remote(remote) => format!("{} on host {}", remote.locate()?, remote.host.name),
        })
    }

    /// What `git <args>` printed in the checkout, run with the index file
    /// <index> when given.
    pub fn git(&mut self, index: Option<&str>, args: &[&str]) -> Result<String> {
        match self {
            Site::Local(top, _, checkout, _) => checkout_git(top, index, args, *checkout),
            Site::Remote(remote) => remote.git(index, args),
        }
    }

    /// The paths `git status` names in the checkout: changed, staged and
    /// untracked files alike.
    pub fn changes(&mut self) -> Result<Vec<String>> {
        Ok(paths_in_status(&self.git(None, &UNCOMMITTED_STATUS)?)
            .into_iter()
            .collect())
    }

    /// Detaches the checkout at <commit> over its local changes. On this Mac
    /// the switch holds out against every signal but SIGKILL (`switch_to`).
    pub fn force_to(&mut self, commit: &str) -> Result<()> {
        match self {
            Site::Local(top, _, checkout, _) => switch_to(top, commit, true, *checkout),
            Site::Remote(remote) => remote
                .git(None, &["checkout", "-q", "--detach", "--force", commit])
                .map(|_| ()),
        }
    }

    /// Puts the checkout back on its commit: the commit's files over every
    /// change, and no file that git neither tracks nor ignores.
    pub fn put_back(&mut self) -> Result<()> {
        self.force_to("HEAD")?;
        self.git(None, &["clean", "-q", "-f", "-d"]).map(|_| ())
    }
}
