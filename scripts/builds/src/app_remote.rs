//! An app's build on another Mac. The build runs in that Mac's job worktree
//! of the checkout the build was asked from (remote.rs `pinned_name`):
//! `~/dev/<repo>-worktrees/remote-<name>` there, which a movable cargo run of
//! the checkout uses too, claimed for the build's job and released when the
//! build ends (`remote::claim_on`). The claim sends the commit to the host's
//! clone as a job ref (`refs/builds/jobs/<id>`, never to GitHub), checks it
//! out in the worktree over whatever an earlier job left there, and sets the
//! worktree up as a side worktree is here: the host's `builds setup` and the
//! repo's `scripts/hooks/post-checkout`, with the host's builds root
//! (`/Volumes/Builds` when the host has it, else `~/builds-root.noindex`), so
//! the build folders are under `<root>/<repo>/<name>`. An android build also
//! points each Gradle project at the host's Android SDK in a
//! `local.properties` (`ANDROID_SETUP`).
//!
//! Each step runs there through `builds remote step`, a process of this
//! Mac that `group_run::run_in_group_within` times and stops like a local step:
//! its output comes back as the step prints it, and a time limit or a stop
//! signal stops the step on the host.
//!
//! The repo's `results <app> <path>` lines in `.app-build` name the folders
//! of the worktree that agents read after a run of tests or screenshots; they
//! are copied back to `<root>/<repo>/<host>:<name>/<path>` on this Mac.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::awake::KeepAwake;
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Result};
use crate::group_run::{Keep, Within};
use crate::host::{Host, Ssh, clone_path, sh_quote};
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::remote::{Transport, job_id, release_script};
use boards::app_build::Platform;

/// How long after its last change a step's picture folder on a host counts
/// as left behind by a step that died: no step runs that long.
const CRASHED_MINUTES: u32 = 24 * 60;

/// The folder under the host's home where it keeps the board pictures it
/// was sent.
const HOST_PICTURES: &str = ".cache/builds-pictures";

/// Where a build reads its commits from on this Mac: the checkout it runs in
/// when that is a checkout of <repo>, else the clone `~/dev/<repo>`.
pub fn local_source(places: &Places, repo: &str) -> Result<PathBuf> {
    let here = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    if let Some(checkout) = Checkout::at(&here)?
        && checkout.repo() == repo
    {
        return Ok(checkout.top);
    }
    let clone = places.home.join(clone_path(repo));
    if !clone.join(".git").exists() {
        fail!(
            "{repo} has no clone at {} to read commits from",
            clone.display()
        );
    }
    Ok(clone)
}

/// `local_source`, after a fetch from origin there, so that it holds the
/// commits origin has now.
pub fn fetched_local_source(places: &Places, repo: &str) -> Result<PathBuf> {
    let source = local_source(places, repo)?;
    crate::app_config::run_git(&source, &["fetch", "-q", "origin"])?;
    Ok(source)
}

/// <command> as one line for `sh`, each word quoted.
pub fn shell_line(command: &[String]) -> String {
    command
        .iter()
        .map(|word| sh_quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// <command>, run under <system>'s `caffeinate -d -u` for an app that opens
/// windows, which holds a display assertion on the host for as long as the
/// command runs, so the host's display neither sleeps nor locks during a
/// step that opens windows (host_display.rs). Another app's <command> stays
/// as it is.
pub fn keeping_display_on(
    system: &crate::system::System,
    lane: Lane,
    command: &[String],
) -> Result<Vec<String>> {
    if !crate::app_platform::of(lane).opens_windows() {
        return Ok(command.to_vec());
    }
    let caffeinate = system.path(crate::system::Program::Caffeinate)?;
    Ok([caffeinate.to_string_lossy().into_owned()]
        .into_iter()
        .chain(["-d", "-u"].map(str::to_string))
        .chain(command.iter().cloned())
        .collect())
}

/// The job worktree on a host that one app's build claimed, and the commands
/// that switch and read it. While a `RemoteApp` exists, this Mac stays awake
/// (awake.rs): its steps and copies run over ssh, and a sleep here ends their
/// connections. Its claim is released when it drops.
#[derive(Debug)]
pub struct RemoteApp {
    /// The connection that holds the worktree's build guard on the host
    /// (host_guard.rs), declared first so it drops first.
    guard: Option<crate::held_connection::HeldConnection>,
    /// The connection that keeps the host awake for the whole build, between
    /// steps as well as during them (awake.rs `keep_host_awake`).
    _host_awake: crate::held_connection::HeldConnection,
    places: Places,
    ssh: Ssh,
    pub host: Host,
    repo: String,
    lane: Lane,
    /// The worktree's folder on the host.
    worktree: String,
    /// The id of the job whose claim holds the worktree.
    id: String,
    /// Whether the host keeps simulator devices (host.rs
    /// `keeps_simulators`), read once when the build claims the worktree, so
    /// every step of the build runs where its first look placed it.
    keeps_simulators: bool,
    _awake: KeepAwake,
}

/// The files on a host that one step leaves for the build that runs it, in the
/// worktree's job folder (`remote::run_script` makes it for the step).
#[derive(Debug)]
pub struct StepFiles {
    /// The rows of the `builds cargo` runs the step starts, one line each
    /// (cargo_run_return.rs).
    cargo_runs: String,
}

impl StepFiles {
    /// The files of a step that runs in <worktree>, named for no other step.
    fn in_job_folder(worktree: &str) -> StepFiles {
        let id = job_id();
        StepFiles {
            cargo_runs: format!("{worktree}.job/step-cargo-runs-{id}"),
        }
    }

    /// The variable that has the step's `builds cargo` runs write their rows
    /// to the step's file, as a `NAME=value` word of `env`.
    pub fn cargo_runs_variable(&self) -> (&'static str, String) {
        (
            crate::cargo_run_return::FILE_VARIABLE,
            self.cargo_runs.clone(),
        )
    }
}

impl RemoteApp {
    /// Claims, on <host>, the job worktree of the checkout <source> for
    /// <lane>'s build of <repo> at <sha> (`remote::claim_on`), and sets an
    /// android build's worktree up for Gradle (`ANDROID_SETUP`). The inner
    /// error says what the host refused.
    pub fn claim(
        places: &Places,
        ssh: &Ssh,
        (repo, lane): (&str, Lane),
        host: &Host,
        (source, sha): (&Path, &str),
    ) -> Result<std::result::Result<Self, String>> {
        let awake = KeepAwake::for_host(
            &ssh.system().power(),
            host,
            &format!("the {} app build of {repo}", lane.word()),
        )?;
        let host_awake = crate::awake::keep_host_awake(
            ssh,
            host,
            &format!("the {} app build of {repo}", lane.word()),
        )?;
        let claimed = match crate::remote::claim_on(
            places,
            ssh,
            host,
            source,
            (repo, sha),
            (crate::setup::Prepare::Yes, false),
        )? {
            Ok(claimed) => claimed,
            Err(said) => return Ok(Err(said)),
        };
        let mut remote = RemoteApp {
            guard: None,
            _host_awake: host_awake,
            places: places.clone(),
            ssh: ssh.clone(),
            host: host.clone(),
            repo: repo.to_string(),
            lane,
            worktree: claimed.worktree,
            id: claimed.id,
            keeps_simulators: crate::host::keeps_simulators(places, &host.name)?,
            _awake: awake,
        };
        if lane.platform() == Platform::Android
            && let Err(said) = remote.transport().ask(
                &format!("cd {} && {ANDROID_SETUP}", sh_quote(&remote.worktree)),
                "pointing Gradle at the host's Android SDK",
            )?
        {
            return Ok(Err(said));
        }
        // The worktree and its build root exist now: from here no prune on
        // the host empties it.
        remote.guard = Some(crate::host_guard::start(ssh, host, &remote.worktree)?);
        Ok(Ok(remote))
    }

    fn transport(&self) -> Transport<'_> {
        Transport {
            places: &self.places,
            ssh: &self.ssh,
            host: &self.host,
        }
    }

    fn capture(&self, script: &str, what: &str) -> Result<String> {
        self.transport().capture(script, what)
    }

    fn unpack(&self, script: &str, into: &Path, what: &str) -> Result<()> {
        crate::remote::unpack(self.transport().command(script)?, into, what)
    }

    /// The tree as the build names it: `<host>:<worktree's folder name>`.
    pub fn tree(&self) -> String {
        crate::app_job::tree_name(
            &self.host,
            &crate::checkout::file_name(Path::new(&self.worktree)),
        )
    }

    /// The folder's name on the host.
    pub fn name(&self) -> String {
        crate::checkout::file_name(Path::new(&self.worktree))
    }

    /// The folder on this Mac where the build's record of what it built and
    /// the results copied back are.
    pub fn local_folder(&self) -> PathBuf {
        self.places.checkout_root(&self.repo, self.tree())
    }

    /// Installs <toolchain> on the worktree's host when it lacks it, before
    /// the build's steps run cargo there.
    pub fn ensure_toolchain(&self, toolchain: &crate::rust_toolchain::Toolchain) -> Result<()> {
        match crate::rust_toolchain::ensure_on(&self.transport(), toolchain)? {
            crate::rust_toolchain::OnHost::Ready => Ok(()),
            crate::rust_toolchain::OnHost::Unreachable(said) => fail!("{said}"),
        }
    }

    /// The worktree's folder on the host.
    pub fn locate(&self) -> String {
        self.worktree.clone()
    }

    /// The commit the worktree is on.
    pub fn head(&mut self) -> Result<String> {
        let said = self.capture(
            &format!("git -C {} rev-parse HEAD", sh_quote(&self.worktree)),
            "reading the worktree's commit",
        )?;
        Ok(said.trim().to_string())
    }

    /// Sends <sha> from <source> to the host's clone and checks it out in
    /// the worktree, over whatever the build's steps left there.
    pub fn switch_to(&mut self, source: &Path, sha: &str) -> Result<()> {
        let id = self.send(source, sha)?;
        let switched = self.git(None, &["checkout", "-q", "--detach", "--force", sha]);
        let cleaned = switched.and_then(|_| self.git(None, &["clean", "-q", "-f", "-d"]));
        let dropped = self.unsend(&id);
        crate::fail::with_cleanup(cleaned, dropped).map(|_| ())
    }

    /// Runs git with <args> in the worktree on the host, with the index file
    /// <index> when given, and returns what it printed; a failure names the
    /// host and what git said.
    pub fn git(&mut self, index: Option<&str>, args: &[&str]) -> Result<String> {
        let index = index
            .map(|index| format!("GIT_INDEX_FILE={} ", sh_quote(index)))
            .unwrap_or_default();
        let quoted: Vec<String> = args.iter().map(|arg| sh_quote(arg)).collect();
        self.run_in(
            &format!("{index}git {}", quoted.join(" ")),
            &format!("git {}", args.join(" ")),
        )
    }

    /// Runs <script> with `sh` in the worktree's folder on the host and
    /// returns what it printed; a failure names the host and <what>.
    pub fn run_in(&self, script: &str, what: &str) -> Result<String> {
        self.capture(
            &format!("cd {} && {script}", sh_quote(&self.worktree)),
            what,
        )
    }

    /// The host's builds root, which keeps the data of its simulator devices
    /// (simulator.rs).
    pub fn builds_root(&self) -> crate::simulator::BuildsRoot {
        crate::simulator::BuildsRoot::of(&self.places, &self.host)
    }

    /// Runs <script> with `sh` on the host, in no worktree, and returns what
    /// it printed; a failure names the host and <what>.
    pub fn on_host(&self, script: &str, what: &str) -> Result<String> {
        self.capture(script, what)
    }

    /// Sends <sha> from <source> to the host's clone as the ref of a new job,
    /// so that git there can read it, and returns the job's id; `unsend`
    /// deletes the ref.
    fn send(&self, source: &Path, sha: &str) -> Result<String> {
        let id = job_id();
        self.transport().send(source, &self.repo, sha, &id)?;
        Ok(id)
    }

    /// Deletes the ref that `send` made for job <id>.
    fn unsend(&self, id: &str) -> Result<()> {
        self.capture(
            &release_script(&self.repo, None, id),
            "removing the job's ref",
        )
        .map(|_| ())
    }

    /// <command> for a step that opens windows, as `keeping_display_on`
    /// makes it for this checkout's lane.
    pub fn keeping_display_on(&self, command: &[String]) -> Result<Vec<String>> {
        keeping_display_on(self.ssh.system(), self.lane, command)
    }

    /// Runs <command> in the worktree on the host, through
    /// the local `builds remote step` process that relays stops to the host.
    pub fn run_step(
        &mut self,
        command: &[String],
        name: &str,
        limit: Option<std::time::Duration>,
        keep: Keep<'_>,
    ) -> Result<Within> {
        let exe = crate::this_program()?;
        let mut start = Command::new(exe);
        start
            .args(["remote", "step", &self.host.name, &self.worktree, "--"])
            .args(command);
        crate::group_run::run_in_group_keeping(start, name, limit, keep)
    }

    /// What samples the processes of the step with <reservation> on the host,
    /// for a run that stops the step as hung (`group_run::Overrun`): it runs
    /// `builds programs sample` there and says where the reports are, or why
    /// there are none.
    pub fn sampler(
        &mut self,
        pinned: &crate::programs::Pinned,
        reservation: &str,
    ) -> Result<impl Fn() -> String + Send + Sync + use<>> {
        let there = self.programs_on_host(pinned)?;
        let worktree = self.locate();
        let (ssh, host) = (self.ssh().clone(), self.host.clone());
        // The host's shell sets its builds root, which holds the reports.
        let script = format!(
            "{}{}",
            crate::remote::builds_root_lines(&self.places, &self.host),
            shell_line(&crate::programs::sample_words(
                &there,
                reservation,
                &worktree,
            ))
        );
        Ok(move || {
            let said = crate::programs::sample_said(crate::host::output_at(
                &ssh,
                &host,
                &script,
                "sampling the hung step",
            ));
            format!("on host {}, {said}", host.name)
        })
    }

    /// <command>, run under the build's builds <pinned> on the host:
    /// `<folder>/builds programs hold -- <command>`, where <folder> is the
    /// host's folder of its version (programs.rs). The function copies the
    /// builds of this Mac's folder of the version when the host's folder
    /// lacks it.
    pub fn with_programs(
        &mut self,
        pinned: &crate::programs::Pinned,
        command: &[String],
    ) -> Result<Vec<String>> {
        let there = self.programs_on_host(pinned)?;
        Ok(crate::programs::held_by(&there, command))
    }

    /// `with_programs`, with the files the step leaves on the host
    /// (`take_results`).
    pub fn with_programs_and_files(
        &mut self,
        pinned: &crate::programs::Pinned,
        command: &[String],
    ) -> Result<(Vec<String>, StepFiles)> {
        let there = self.programs_on_host(pinned)?;
        let files = StepFiles::in_job_folder(&self.worktree);
        Ok((crate::programs::held_by(&there, command), files))
    }

    /// The rows of the `builds cargo` runs of the step that wrote <files>,
    /// which the function records in the database at <database> (None for a
    /// repo in no project) as runs on the worktree's host
    /// (cargo_run_return.rs). The files are deleted.
    pub fn take_results(&mut self, files: &StepFiles, database: Option<&Path>) -> Result<()> {
        let runs = sh_quote(&files.cargo_runs);
        let said = self.capture(
            &format!("if [ -f {runs} ]; then cat {runs}; fi; rm -f {runs}"),
            "reading the step's cargo runs",
        )?;
        let rows = crate::cargo_run_return::parse(&said)?;
        if let Some(database) = database {
            crate::cargo_run_return::record(database, &self.host.name, rows)?;
        }
        Ok(())
    }

    /// Starts Chrome on the host, as `builds shots chrome` from the host's
    /// folder of the build's builds <pinned> (`programs_on_host`), and returns
    /// what it printed. It needs no checkout, so it runs outside one and
    /// outside `builds programs hold`, which refuses a directory that is in
    /// none.
    pub fn start_chrome(&mut self, pinned: &crate::programs::Pinned) -> Result<String> {
        let there = self.programs_on_host(pinned)?;
        self.on_host(
            &shell_line(&[
                format!("{there}/builds"),
                "shots".to_string(),
                "chrome".to_string(),
            ]),
            "starting Chrome",
        )
    }

    /// The host's folder of the build's builds <pinned>, where the function
    /// copies this Mac's folder of the version when the host lacks it.
    fn programs_on_host(&mut self, pinned: &crate::programs::Pinned) -> Result<String> {
        let (version, local) = (pinned.version(), pinned.dir());
        let said = self.capture(
            &format!(
                r#"dir="$HOME/{folder}/{version}"
mkdir -p "$dir"
if [ -x "$dir/builds" ]; then echo "present=$dir"; else echo "absent=$dir"; fi"#,
                folder = crate::programs::FOLDER,
            ),
            "finding this builds' programs",
        )?;
        let (present, there) = match said.lines().find_map(|line| {
            line.strip_prefix("present=")
                .map(|dir| (true, dir))
                .or_else(|| line.strip_prefix("absent=").map(|dir| (false, dir)))
        }) {
            Some((present, dir)) => (present, dir.to_string()),
            None => fail!(
                "host {} did not say where this builds' programs are: {said}",
                self.host.name
            ),
        };
        if !present {
            let mut cat = Command::new("cat");
            cat.arg(local.join("builds"));
            let into = format!("{there}/builds");
            let staged = format!("{there}/.builds.{}", crate::text::staged_suffix());
            crate::remote::pipe(
                cat,
                self.transport().command(&format!(
                    "cat > {staged} && chmod 755 {staged} && mv -f {staged} {into}",
                    staged = sh_quote(&staged),
                    into = sh_quote(&into),
                ))?,
                &format!(
                    "{} to host {}",
                    local.join("builds").display(),
                    self.host.name
                ),
            )?;
        }
        Ok(there)
    }

    /// Copies what a shots run reads of the run it compares with to a new
    /// temporary folder on the host, and returns the folder's path there;
    /// `remove_temporary` deletes it. <findings> is that run's findings.json
    /// in its report folder: the file goes, and the report's shot pictures
    /// with their element lists, which the run judges its picture
    /// differences against.
    pub fn put_before(&mut self, findings: &Path) -> Result<String> {
        let (Some(report), Some(file)) = (findings.parent(), findings.file_name()) else {
            fail!("{} names no file of a report", findings.display());
        };
        let mut names = vec![file.to_string_lossy().into_owned()];
        let pictures = report.join("img");
        let listed = || format!("listing {}", pictures.display());
        // A run whose every capture failed has no pictures.
        if pictures.is_dir() {
            for entry in std::fs::read_dir(&pictures).context(listed)? {
                let name = entry.context(listed)?.file_name();
                let name = name.to_string_lossy();
                if name.ends_with(".shot.png") || name.ends_with(".shot.json") {
                    names.push(format!("img/{name}"));
                }
            }
        }
        let made = self.capture(
            "mktemp -d \"${TMPDIR:-/tmp}/builds-before.XXXXXX\"",
            "making a temporary folder",
        )?;
        let there = made.trim().to_string();
        let list = ListFile::of(&self.places, names.into_iter())?;
        let mut tar = Command::new("tar");
        tar.arg("-cf")
            .arg("-")
            .arg("-C")
            .arg(report)
            .arg("-T")
            .arg(list.path());
        crate::remote::pipe(
            tar,
            self.transport()
                .command(&format!("tar -xf - -C {}", sh_quote(&there)))?,
            &format!("{} to host {}", report.display(), self.host.name),
        )?;
        Ok(there)
    }

    /// Where the host keeps the board pictures it has been sent: one folder
    /// for each repo, which every step on the host shares. A picture's name
    /// is the hash of its board, so a file in it never changes.
    fn host_boards(&self) -> String {
        format!(
            "$HOME/{HOST_PICTURES}/{}/{}",
            self.repo,
            crate::shots_cache::BOARD_PICTURES
        )
    }

    /// Where the host keeps one folder for each step that uses its board
    /// pictures, for as long as the step runs.
    fn host_steps(&self) -> String {
        format!("$HOME/{HOST_PICTURES}/{}/steps", self.repo)
    }

    /// Makes a temporary picture folder on the host for one step and returns
    /// its path there. The folder's `boards` is a link to the host's shared
    /// board folder, which first gets the pictures of <local> it lacks, and
    /// loses the ones <local> no longer holds. The folder also gets the
    /// folder <tree> of <local> (the cached shots of the lane's app tree)
    /// when <local> has it. Board pictures, which are most of the bytes, so
    /// go over the first time a host needs them only.
    pub fn put_pictures(&mut self, local: &Path, tree: &str) -> Result<String> {
        let started = std::time::Instant::now();
        let boards = self.host_boards();
        let steps = self.host_steps();
        let said = self.capture(
            &format!(
                r#"mkdir -p "{steps}" || exit 1
there=$(mktemp -d "{steps}/step.XXXXXX") || exit 1
boards="{boards}"
mkdir -p "$boards" || exit 1
ln -s "$boards" "$there/boards" || exit 1
echo "there=$there"
ls -1A "$boards" > "$there/.listed" || exit 1
sed 's/^/have=/' "$there/.listed""#
            ),
            "making a temporary folder and listing its pictures",
        )?;
        let mut there = None;
        let mut have = std::collections::BTreeSet::new();
        for line in said.lines() {
            if let Some(path) = line.strip_prefix("there=") {
                there = Some(path.to_string());
            } else if let Some(name) = line.strip_prefix("have=") {
                have.insert(name.to_string());
            }
        }
        let Some(there) = there else {
            fail!(
                "host {} did not say where its temporary folder is: {said}",
                self.host.name
            );
        };
        let ours = picture_names(&local.join(crate::shots_cache::BOARD_PICTURES))?;
        let missing: Vec<&String> = ours.difference(&have).collect();
        let sent = missing.len();
        self.send_boards(local, &boards, &missing)?;
        // Hidden files are pictures a step is still writing. A picture this
        // Mac lacks may be one another running step uses or has made and not
        // yet brought back, so the cleanup runs only when no other step has a
        // folder on the host.
        let gone: Vec<&String> = have
            .iter()
            .filter(|name| !ours.contains(*name) && !name.starts_with('.'))
            .collect();
        self.delete_boards(&boards, &steps, &there, &gone)?;
        let names: Vec<&String> = ours.iter().collect();
        self.send_names(&names, &boards, &format!("{there}/.sent"))?;
        if local.join(tree).is_dir() {
            let mut tar = Command::new("tar");
            tar.arg("-cf").arg("-").arg("-C").arg(local).arg(tree);
            crate::remote::pipe(
                tar,
                self.transport()
                    .command(&format!("tar -xf - -C {}", sh_quote(&there)))?,
                &format!("{}/{tree} to host {}", local.display(), self.host.name),
            )?;
        }
        note(format!(
            "sent {sent} of {} board pictures to host {} in {}s",
            ours.len(),
            self.host.name,
            started.elapsed().as_secs()
        ));
        Ok(there)
    }

    /// Copies the board pictures <names> of <local> to the host's board
    /// folder <boards>: into a folder of their own first, so that a step on
    /// the host never finds half a picture, with the element lists before the
    /// pictures that need them.
    fn send_boards(&mut self, local: &Path, boards: &str, names: &[&String]) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let list = ListFile::of(
            &self.places,
            names
                .iter()
                .map(|name| format!("{}/{name}", crate::shots_cache::BOARD_PICTURES)),
        )?;
        let mut tar = Command::new("tar");
        tar.arg("-cf")
            .arg("-")
            .arg("-C")
            .arg(local)
            .arg("-T")
            .arg(list.path());
        let script = format!(
            r#"base=$(dirname "{boards}")
stage=$(mktemp -d "$base/.incoming.XXXXXX") || exit 1
tar -xf - -C "$stage" || {{ rm -rf "$stage"; exit 1; }}
cd "$stage/{folder}" || exit 1
find . -type f -name '*.json' -exec mv -n {{}} "{boards}/" \; || exit 1
find . -type f ! -name '*.json' -exec mv -n {{}} "{boards}/" \; || exit 1
cd / && rm -rf "$stage""#,
            folder = crate::shots_cache::BOARD_PICTURES
        );
        crate::remote::pipe(
            tar,
            self.transport().command(&script)?,
            &format!("board pictures to host {}", self.host.name),
        )
    }

    /// Deletes the board pictures <names> from the host's board folder
    /// <boards> when no step but this one, whose folder is <there>, has a
    /// folder in <steps> that changed within `CRASHED_MINUTES`: a step that
    /// runs now keeps its pictures. A folder older than that is a step that
    /// died without removing it, which no step waits for.
    fn delete_boards(
        &mut self,
        boards: &str,
        steps: &str,
        there: &str,
        names: &[&String],
    ) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let host = self.host.name.clone();
        let there = sh_quote(there);
        self.send_list(
            names,
            &format!(
                r#"cd "{boards}" || exit 1
for folder in "{steps}"/*; do
  if [ -d "$folder" ] && [ "$folder" != {there} ] && [ -n "$(find "$folder" -maxdepth 0 -mmin -{CRASHED_MINUTES})" ]; then exit 0; fi
done
while IFS= read -r name; do
  rm -f -- "$name" || exit 1
done"#
            ),
            &format!("the list of board pictures to delete on host {host}"),
        )
    }

    /// Writes <names>, one a line, to the file <there> on the host and fails
    /// when one of them is missing from the host's board folder <boards>.
    fn send_names(&mut self, names: &[&String], boards: &str, there: &str) -> Result<()> {
        let host = self.host.name.clone();
        let there = sh_quote(there);
        self.send_list(
            names,
            &format!(
                r#"cat > {there} || exit 1
if [ -s {there} ]; then
  cd "{boards}" || exit 1
  xargs -n 500 ls -d -- < {there} > /dev/null || exit 1
fi"#
            ),
            &format!("the list of board pictures sent to host {host}"),
        )
    }

    /// Sends <names>, one a line, to the standard input of <script> on the
    /// host.
    fn send_list(&mut self, names: &[&String], script: &str, what: &str) -> Result<()> {
        let list = ListFile::of(&self.places, names.iter().map(|name| name.to_string()))?;
        let mut cat = Command::new("cat");
        cat.arg(list.path());
        crate::remote::pipe(cat, self.transport().command(script)?, what)
    }

    /// Copies what a step made in the picture folder <there> on the host into
    /// the new folder <into> here: the shots and marks of the folder, and the
    /// board pictures the host's board folder holds beyond the ones
    /// `put_pictures` found there, which go to `<into>/boards`.
    pub fn fetch_pictures(&mut self, there: &str, into: &Path) -> Result<()> {
        let started = std::time::Instant::now();
        std::fs::create_dir_all(into).context(|| format!("creating {}", into.display()))?;
        let host = &self.host.name;
        self.unpack(
            &format!(
                "cd {} && tar -cf - --exclude=./boards --exclude=./.sent --exclude=./.new --exclude=./.sent.sorted --exclude=./.listed --exclude=./.have .",
                sh_quote(there)
            ),
            into,
            &format!("{there} from host {host}"),
        )?;
        let boards = into.join(crate::shots_cache::BOARD_PICTURES);
        std::fs::create_dir_all(&boards).context(|| format!("creating {}", boards.display()))?;
        let made = self.capture(
            &format!(
                r#"there={there}
cd "$there" || exit 1
LC_ALL=C sort .sent > .sent.sorted || exit 1
ls -1 boards/ > .listed || exit 1
LC_ALL=C sort .listed > .have || exit 1
LC_ALL=C comm -13 .sent.sorted .have > .new || exit 1
cat .new"#,
                there = sh_quote(there)
            ),
            "listing the board pictures the step made",
        )?;
        // An empty list gives tar nothing to archive, which some tars refuse.
        if !made.trim().is_empty() {
            self.unpack(
                &format!(
                    "cd {boards} && tar -cf - -T {new}",
                    boards = sh_quote(&format!("{there}/boards")),
                    new = sh_quote(&format!("{there}/.new"))
                ),
                &boards,
                &format!("the new board pictures from host {host}"),
            )?;
        }
        note(format!(
            "brought back the pictures of the step from host {host} in {}s",
            started.elapsed().as_secs()
        ));
        Ok(())
    }

    /// Deletes the temporary folder <there> that `put_before` or
    /// `put_pictures` made on the host.
    pub fn remove_temporary(&mut self, there: &str) -> Result<()> {
        self.capture(
            &format!("rm -rf {}", sh_quote(there)),
            &format!("deleting {there}"),
        )
        .map(|_| ())
    }

    /// Copies the shots report in <dir> (a folder of the worktree on the
    /// host: its `index.html`, the files that page shows and its findings as
    /// records, when it has them) into the new folder <into> here.
    pub fn fetch_report(&mut self, dir: &str, into: &Path) -> Result<()> {
        let html = self.capture(
            &format!("cat {}", sh_quote(&format!("{dir}/index.html"))),
            "reading the shots report",
        )?;
        std::fs::create_dir_all(into).context(|| format!("creating {}", into.display()))?;
        let files = crate::shot_findings::report_files(&html);
        self.unpack(
            &crate::shot_findings::report_copy_script(dir, &files),
            into,
            &format!("the shots report from host {}", self.host.name),
        )
    }

    /// Whether the worktree's host keeps simulator devices, as its record
    /// said when the build claimed the worktree.
    pub fn keeps_simulators(&self) -> bool {
        self.keeps_simulators
    }

    /// How builds reaches the hosts, with the programs that act on this Mac
    /// (system.rs).
    pub fn ssh(&self) -> &Ssh {
        &self.ssh
    }

    /// The name of the job worktree of this Mac's clone that is the
    /// worktree's copy here (app_build.rs `DeviceCopy`): `<host>-<name>`,
    /// whose name starts with the job worktrees' `remote-` as the name on the
    /// host does.
    pub fn copy_name(&self) -> String {
        format!("{}-{}", self.name(), self.host.name)
    }

    /// The repo the worktree is of.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// Makes each of <paths> (folders of the worktree) in the folder <into>
    /// on this Mac the same as on the host, with rsync over the host's ssh
    /// connection: rsync sends only the files that differ, and deletes the
    /// files the host's folder lacks. Fails, naming the host and the folder,
    /// when the build has not made one of them.
    pub fn copy_folders(&mut self, paths: &[String], into: &Path) -> Result<()> {
        let worktree = self.locate();
        let Some(target) = self.host.target.clone() else {
            fail!("{worktree} is a worktree on this Mac, which has its folders");
        };
        let ssh = self.ssh.git_command()?;
        for path in paths {
            let local = into.join(path);
            std::fs::create_dir_all(&local).context(|| format!("creating {}", local.display()))?;
            let started = std::time::Instant::now();
            let output = Command::new("rsync")
                .args(["-a", "--delete", "-e", &ssh])
                .arg(format!("{target}:{worktree}/{path}/"))
                .arg(format!("{}/", local.display()))
                .stdin(std::process::Stdio::null())
                .output()
                .context(|| "running rsync".to_string())?;
            if !output.status.success() {
                fail!(
                    "copying {path} of {worktree} from host {} failed ({}): {}",
                    self.host.name,
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            note(format!(
                "copied what changed in {path} from host {} in {}s",
                self.host.name,
                started.elapsed().as_secs()
            ));
        }
        Ok(())
    }

    /// The paths of the worktree that the output pattern <output> of a
    /// stored step names (step_store.rs `matches`), read on the host.
    pub fn output_matches(&self, output: &str) -> Result<Vec<String>> {
        let worktree = self.worktree.clone();
        let transport = self.transport();
        crate::step_store::matches_by(
            output,
            &mut |folder| {
                let listed = transport.capture(
                    &format!(
                        "cd {} && if [ -d {folder} ]; then ls -A -- {folder}; fi",
                        sh_quote(&worktree),
                        folder = sh_quote(if folder.is_empty() { "." } else { folder })
                    ),
                    "listing a stored step's outputs",
                )?;
                Ok(listed.lines().map(str::to_string).collect())
            },
            &mut |path| {
                let said = transport.capture(
                    &format!(
                        "cd {} && if [ -e {path} ] || [ -L {path} ]; then echo yes; fi",
                        sh_quote(&worktree),
                        path = sh_quote(path)
                    ),
                    "finding a stored step's output",
                )?;
                Ok(said.trim() == "yes")
            },
        )
    }

    /// The bytes of what the output patterns <outputs> match in the
    /// worktree; None when they match nothing.
    pub fn outputs_bytes(&self, outputs: &[String]) -> Result<Option<u64>> {
        let mut paths = Vec::new();
        for output in outputs {
            paths.extend(self.output_matches(output)?);
        }
        if paths.is_empty() {
            return Ok(None);
        }
        let said = self.run_in(
            &format!("du -sk -- {}", shell_line(&paths)),
            "measuring a stored step's outputs",
        )?;
        let mut kib = 0;
        for line in said.lines() {
            let Some(size) = line
                .split_whitespace()
                .next()
                .and_then(|word| word.parse::<u64>().ok())
            else {
                fail!(
                    "du on host {} printed {line:?}, which names no size in KiB",
                    self.host.name
                );
            };
            kib += size;
        }
        Ok(Some(kib * 1024))
    }

    /// Unpacks what the output patterns <outputs> of a stored step
    /// (step_store.rs `matches`) name in the worktree, which the step ran in,
    /// into the empty folder <into> on this Mac, under their paths in the
    /// worktree, as `outputs_tar_script` carries them; step_store.rs
    /// `receive` puts them in place from there.
    pub fn bring_outputs(&mut self, outputs: &[String], into: &Path) -> Result<()> {
        let mut paths = Vec::new();
        for output in outputs {
            let there = self.output_matches(output)?;
            if there.is_empty() && !output.contains('*') {
                fail!(
                    "step's output {output} is not in {} on host {}",
                    self.locate(),
                    self.host.name
                );
            }
            paths.extend(there);
        }
        if paths.is_empty() {
            return Ok(());
        }
        crate::remote::unpack(
            self.transport()
                .command(&outputs_tar_script(&self.locate(), &paths))?,
            into,
            &format!("the outputs of a step from host {}", self.host.name),
        )
    }

    /// Sends the outputs of the stored step whose wrapped command is
    /// <wrapped> (step_store.rs `Stored::wrap`), which it wrote in the
    /// checkout <from> on this Mac, to the worktree, as `outputs_tar_script`
    /// carries them, to `builds __stored-step` with `--receive` in the
    /// worktree on the host, which puts them in place, writing only the files
    /// whose bytes differ, and keeps them in the host's store
    /// (step_store.rs `receive`).
    pub fn send_outputs(&mut self, wrapped: &[String], from: &Path) -> Result<()> {
        let Some((_, stored, _)) = crate::step_store::Stored::unwrap(wrapped) else {
            fail!("{} is no stored step's command", wrapped.join(" "));
        };
        let mut here = Vec::new();
        for output in &stored.outputs {
            let found = crate::step_store::matches(from, output)?;
            if found.is_empty() && !output.contains('*') {
                fail!("step's output {output} is not in {}", from.display());
            }
            here.extend(found);
        }
        let mut tar = Command::new("sh");
        tar.arg("-c").arg(if here.is_empty() {
            // An empty archive: the outputs' patterns match nothing, so the
            // host deletes their matches there.
            "tar -cf - -T /dev/null".to_string()
        } else {
            outputs_tar_script(&from.to_string_lossy(), &here)
        });
        let receive = self.transport().command(&format!(
            "{}cd {} && {}",
            crate::remote::builds_root_lines(&self.places, &self.host),
            sh_quote(&self.locate()),
            shell_line(&crate::step_store::Stored::receiving(wrapped))
        ))?;
        crate::remote::pipe(
            tar,
            receive,
            &format!("the outputs of a step to host {}", self.host.name),
        )
    }

    /// Copies each of <paths> (folders of the worktree) from the host to
    /// `local_folder()/<path>`, replacing what is there; a path the build
    /// has not made is left out.
    pub fn pull(&mut self, paths: &[String]) -> Result<()> {
        self.pull_with(paths, "-chf")
    }

    /// `pull` for a built app: symbolic links stay links, since a bundle's
    /// frameworks hold some and a copy of what they point at breaks its
    /// signature.
    pub fn pull_bundle(&mut self, path: &str) -> Result<()> {
        self.pull_with(&[path.to_string()], "-cf")
    }

    fn pull_with(&mut self, paths: &[String], tar_flags: &str) -> Result<()> {
        let worktree = self.locate();
        let into = self.local_folder();
        let host = self.host.name.clone();
        replace_folders(&worktree, paths, &into, tar_flags, &mut |script, path| {
            self.unpack(script, &into, &format!("{path} from host {host}"))
        })
    }
}

/// The `sh` script that writes to its stdout a tar of each of <paths>
/// (outputs of a stored step, relative to the checkout <top>) as the store
/// keeps it (step_store.rs `run_capped`): a path that is itself a link goes as
/// the file or folder it names, and a link inside an output folder goes as a
/// link. A link at an output's path names a path of its own Mac, such as a
/// worktree's link to its main checkout's copy of a file, which the other Mac
/// lacks or holds another file at. tar has no flag that follows only the
/// links it is named, so the script copies each such output's target, with
/// `cp -RH`, under its path in a temporary folder, which it deletes when it
/// ends, and tars it from there. An output whose link names nothing fails
/// the copy, and cp's error names the output. Each name goes as `./<path>`,
/// so that tar reads none as an option.
fn outputs_tar_script(top: &str, paths: &[String]) -> String {
    let names = paths
        .iter()
        .map(|path| sh_quote(&format!("./{path}")))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "cd {top} && stage=$(mktemp -d \"${{TMPDIR:-/tmp}}/builds-outputs.XXXXXX\") && trap 'rm -rf \"$stage\"' EXIT && set -- && \
         for p in {names}; do if [ -L \"$p\" ]; then \
         mkdir -p \"$stage/${{p%/*}}\" && cp -RH \"$p\" \"$stage/$p\" || exit 1; \
         else set -- \"$@\" \"$p\"; fi; done && set -- \"$@\" -C \"$stage\" && \
         for p in {names}; do if [ -L \"$p\" ]; then set -- \"$@\" \"$p\"; fi; done && \
         tar -cf - \"$@\"",
        top = sh_quote(top)
    )
}

/// Replaces each of <paths> (folders of the checkout <worktree>) in the
/// folder <into> on this Mac with the checkout's: <unpack> runs the script it
/// is given where the checkout is and unpacks the tar the script prints (with
/// <tar_flags>) into <into>. A path the checkout has not made is left out,
/// and its old copy in <into> is gone.
pub fn replace_folders(
    worktree: &str,
    paths: &[String],
    into: &Path,
    tar_flags: &str,
    unpack: &mut dyn FnMut(&str, &str) -> Result<()>,
) -> Result<()> {
    std::fs::create_dir_all(into).context(|| format!("creating {}", into.display()))?;
    for path in paths {
        let target = into.join(path);
        if target.is_dir() {
            std::fs::remove_dir_all(&target)
                .context(|| format!("removing {}", target.display()))?;
        }
        let script = format!(
            "cd {} && if [ -e {path} ]; then tar {tar_flags} - {path}; fi",
            sh_quote(worktree),
            path = sh_quote(path)
        );
        unpack(&script, path)?;
    }
    Ok(())
}

/// The names of the files that are not hidden in the folder <folder>, none
/// when it does not exist.
fn picture_names(folder: &Path) -> Result<std::collections::BTreeSet<String>> {
    let mut names = std::collections::BTreeSet::new();
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(names),
        Err(error) => fail!("listing {}: {error}", folder.display()),
    };
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", folder.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && entry.path().is_file() {
            names.insert(name);
        }
    }
    Ok(names)
}

/// A temporary file of lines in builds' scratch folder, deleted when it
/// drops.
struct ListFile(PathBuf);

impl ListFile {
    fn of(places: &Places, lines: impl Iterator<Item = String>) -> Result<ListFile> {
        let folder = places.root.join(".lists");
        std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
        let path = folder.join(crate::text::staged_suffix());
        let mut text = String::new();
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
        std::fs::write(&path, text).context(|| format!("writing {}", path.display()))?;
        Ok(ListFile(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ListFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0) {
            note(format!("could not delete {}: {error}", self.0.display()));
        }
    }
}

/// The script that points each Gradle project of the worktree it runs in
/// (a folder with a `gradlew`, at the top or one folder down) at the host's
/// Android SDK, in a `local.properties` that the project lacks.
const ANDROID_SETUP: &str = r#"sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
if [ ! -d "$sdk" ]; then echo "no Android SDK at $sdk" >&2; exit 1; fi
for gradlew in gradlew */gradlew; do
  [ -f "$gradlew" ] || continue
  dir=$(dirname "$gradlew")
  if [ ! -e "$dir/local.properties" ]; then
    echo "sdk.dir=$sdk" > "$dir/local.properties" || exit 1
  fi
done"#;

impl Drop for RemoteApp {
    /// Lets the worktree's build guard go, then releases the claim.
    fn drop(&mut self) {
        self.guard = None;
        if let Err(error) = self.capture(
            &release_script(&self.repo, Some(&self.worktree), &self.id),
            "releasing the worktree",
        ) {
            note(error.text());
        }
    }
}

#[cfg(test)]
#[path = "app_remote_tests.rs"]
mod tests;
