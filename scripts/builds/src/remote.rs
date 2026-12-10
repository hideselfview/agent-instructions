//! Running a script on a host over ssh: the transport (`Transport`), the
//! lines that set a script's build root (`root_script`), and the job
//! worktrees that `builds remote run` claimed there (`JOB_WORKTREE_PREFIX`),
//! which checkout.rs still tells from the other worktrees (`Checkout::is_job`). `builds remote run` itself is gone:
//! Bazel's actions run on NativeLink's workers.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::fail::{Context, Fail, Result};
use crate::host::{self, Host, REMOTE_ROOT, Ssh, VOLUME, sh_quote};
use crate::places::Places;

/// The prefix of the name of every worktree a job runs in (`pinned_name`).
pub const JOB_WORKTREE_PREFIX: &str = "remote-";

/// The file in a worktree's claim folder (`<worktree>.job`) where the run
/// script records the command that runs there: `<group> <run>`, the id of
/// the command's process group and the run's id (`job_id`). The script
/// removes it once the command has ended and nothing is left in its group,
/// and each host's scan (host_scan.rs) reads it to list the commands that
/// jobs run there.
pub const RUN_FILE: &str = "run";

/// Where a job's commands run: this Mac, or a host over ssh.
pub struct Transport<'a> {
    pub places: &'a Places,
    pub ssh: &'a Ssh,
    pub host: &'a Host,
}

impl Transport<'_> {
    /// A command that runs <script> with `sh` on the host.
    pub fn command(&self, script: &str) -> Result<Command> {
        let mut command = host::command_at(self.ssh, self.host, script, host::Terminal::None)?;
        if self.host.target.is_none() {
            command.env("HOME", &self.places.home);
            // The claim script's git commands name their own worktrees; a
            // GIT_DIR from the hook this runs in would send them to the
            // hook's repository instead.
            crate::checkout::without_git_variables(&mut command)?;
        }
        Ok(command)
    }

    /// Runs <script> to its end and returns its stdout; a failure names the
    /// host and what the script printed.
    pub fn capture(&self, script: &str, what: &str) -> Result<String> {
        self.capture_command(self.command(script)?, what)
    }

    /// Captures a prepared command, after the caller has configured its launch.
    pub fn capture_command(&self, command: Command, what: &str) -> Result<String> {
        self.ask_command(command, what)?.map_err(Fail::Message)
    }

    /// Runs <script> to its end. The outer error is this Mac's (the command
    /// would not start); the inner one is the host's: the script failed
    /// there, and the text names the host and what the script printed.
    pub fn ask(&self, script: &str, what: &str) -> Result<std::result::Result<String, String>> {
        self.ask_command(self.command(script)?, what)
    }

    fn ask_command(
        &self,
        mut command: Command,
        what: &str,
    ) -> Result<std::result::Result<String, String>> {
        let output = command
            .stdin(Stdio::null())
            .output()
            .context(|| format!("running {what} on host {}", self.host.name))?;
        if !output.status.success() {
            return Ok(Err(format!(
                "{what} failed on host {} ({}): {}",
                self.host.name,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(Ok(String::from_utf8_lossy(&output.stdout).into_owned()))
    }
}

/// The lines that set what every command builds runs on a host needs, so the
/// host's shell needs no setup: the builds root, and a PATH holding cargo,
/// `builds` itself (`~/.local/bin`), Homebrew and the tools there. A Mac with
/// a build volume uses it as its root, as this Mac does; a Mac without one
/// keeps the root in its home, in a folder Spotlight skips.
/// `BUILDS_VOLUME` stands in for `/Volumes/Builds` so tests can name
/// a volume that is there or is not. On this Mac builds already runs with its
/// root and PATH.
pub fn root_script(host: &Host) -> String {
    match host.target {
        Some(_) => format!(
            r#"if [ -d "${{BUILDS_VOLUME:-{VOLUME}}}" ]; then BUILDS_ROOT="${{BUILDS_VOLUME:-{VOLUME}}}"; else BUILDS_ROOT="$HOME/{REMOTE_ROOT}"; fi
export BUILDS_ROOT
PATH="$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export PATH
"#
        ),
        None => String::new(),
    }
}

/// The lines that set `BUILDS_ROOT` to <host>'s builds root: the root
/// `root_script` picks there, or <places>' root on this Mac.
pub fn builds_root_lines(places: &Places, host: &Host) -> String {
    match host.target {
        Some(_) => root_script(host),
        None => local_root_lines(&places.root),
    }
}

/// The line that sets `BUILDS_ROOT` to <root>, this Mac's builds root.
pub fn local_root_lines(root: &Path) -> String {
    format!("BUILDS_ROOT={}\n", sh_quote(&root.display().to_string()))
}

/// A name for one job's ref on a host, unique among the jobs of all processes.
pub fn job_id() -> String {
    format!("{}-{}", std::process::id(), crate::job_claim::now_nanos())
}
