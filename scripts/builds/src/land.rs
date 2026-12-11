//! `builds land WORKTREE [--done N]... [--part N]... SHA...`: puts
//! the commits on origin/main from the worktree whose branch holds them (a
//! fast-forward when they sit on origin/main, else a cherry-pick). When origin
//! refuses the push, land fetches again and repeats the whole step.
//!
//! WORKTREE is the side worktree the branch's agent worked in, once the agent
//! is done there. Before it fetches anything, land refuses the worktree while
//! it has uncommitted changes, untracked files included: they are the agent's
//! work in progress, and the checkouts land makes would carry them into the
//! result or stop on them. Land also refuses a commit that is not on the
//! worktree's HEAD, since land puts a branch on origin/main only from the
//! worktree that has the branch checked out. In a repo of a project, land
//! refuses an unclaimed worktree: each record after the push names who landed.
//! Land reads that name from the worktree's claim before it starts and passes
//! it to every record as `--by`, so the records after `builds item landed`
//! still have the name after that command releases the claim.
//!
//! Land resolves each commit argument with git to the one commit's full id
//! before it changes anything, and uses the full ids in every command and
//! record after: the store records only full ids, so a landing given
//! abbreviations would otherwise push and then fail to record.
//!
//! Land detaches HEAD at origin/main and builds the result there. After a
//! refusal, land checks out the branch again. After the push, land leaves the
//! worktree detached at the landed commit when its branch has nothing left to
//! land, which `builds new` and `prune` treat as free once the claim is gone;
//! when commits on the branch still wait to land, land checks the branch out
//! again. Once land writes every record, a landing that leaves nothing to land
//! and names no `--part` releases the worktree (`builds release`) when `builds
//! item landed` has not released it already. A `--part` leaves its item running
//! there, so that landing keeps the claim.
//!
//! One landing at a time runs in a worktree: two landings in one worktree would
//! each change the HEAD the other builds on, and once one pushed the other's
//! commits and recorded them as its own. So each landing waits until no other
//! landing runs in the worktree (an exclusive flock on `land.lock` in the
//! worktree's git dir, held through the push and the records), and prints which
//! landing it waits for. Landings in different worktrees run at the same time:
//! when origin/main moves after a landing fetched it, origin refuses that
//! landing's push, and the landing fetches again and tries again.
//!
//! A repo that belongs to a project of the lists (`builds lists project-of`)
//! names the work items a landing finishes (`--done N`) or advances (`--part
//! N`). Land checks them before it fetches or cherry-picks anything, and
//! records them after the push. `builds item check-landing` refuses an item
//! that runs in another worktree of the repo, since landing it here would
//! check out other commits in the worktree that item's agent works in, and
//! refuses `--done N` while N's branch in a worktree of another repo holds
//! commits origin/main lacks. Land also refuses `--done N` while the branch
//! holds a commit the landing does not put on origin/main; `--part N` lands
//! the earlier commits. A board edit is a change of its branch like any other,
//! and lands only once a passing app build of the branch ran the shots of each
//! board it edits (shots_landing.rs). A repo in no project takes none of these
//! flags and lands as before.
//!
//! A cherry-picked result is a tree no hook has seen, so before it is pushed
//! land checks it. In a Bazel repo (a repo whose top holds MODULE.bazel) the
//! check is `bazel test --config=check --keep_going` over the Rust targets
//! that depend on a file the result changes against origin/main and the tests
//! tagged `check` that depend on one (bazel_checks.rs): it lints the former and
//! runs the latter, since two commits that each pass can break each other. A
//! repo with no MODULE.bazel declares no check. On a failure land prints what
//! failed, pushes nothing, and checks the branch out again (exit 1, no retry).
//! A fast-forward runs the check too: a branch rebased after its hook ran is a
//! tree no hook has seen.
//!
//! Before the checks of the lists, land refuses a landing that undoes work
//! another landing put on origin/main after the landing's branch began, unless
//! a message of its commits names that work (land_undo.rs). A rebase whose
//! conflict took the branch's old side makes such a landing, and its result
//! cherry-picks and passes the checks like any other.
//!
//! In a repo of a project, the commits must have been reviewed against the
//! rules before they land. `builds review` never sends a reviewer the same
//! diff twice: a review shows the changes since the last review, and nothing
//! else. Land runs `builds review check-landing` after the lists' checks and
//! before it fetches anything. check-landing finds the change's review by the
//! worktree's repo and the change's key, the branch land started on, which
//! land reads before it starts and passes as `--landing`. check-landing refuses the branch while it has
//! changed since the last review on a path a group covers, so a rebase that
//! keeps every line the branch adds and removes keeps the review.
//! check-landing also refuses the branch while a confirmed finding is open, a
//! group that builds asked to review a diff has not answered over it, or a
//! finding is not settled. Commits whose paths no group covers need
//! no review. After the push, `builds review landed` records the landing
//! beside the items. When commits of the branch still
//! wait to land, land passes `--more-to-land` to it and the review's landing
//! stays open for them; otherwise `builds review landed` records the landing
//! as landed and starts the audit of a sampled one, which never fails the
//! landing.
//!
//! In a repo of a project, land checks the board-edit rule (shots_landing.rs)
//! after the lists' checks and before it fetches anything, and a board edit
//! with no covering build ends the landing at once with the refusal. Land runs
//! no app build and takes no turn among landings: landings that change the
//! apps pick onto origin/main, check and push like any other, and a refused
//! push fetches again. CI checks `main` as a whole.
//!
//! A landing holds a use of the stores (install_gate.rs) from before it takes
//! the worktree's lock until it has written the record of its run
//! (land_run.rs), so a `builds install` that moves a store to another schema
//! waits for the landing, and every record the landing writes, in this program
//! and in the `builds` commands it runs, meets the schema it started with.
//! When an install ran after this program started and before it took the use,
//! land runs the installed builds in its place.
//!
//! After the record of its run, land ends its use of the stores and releases
//! the worktree's lock, then fast-forwards the repo's main checkout to
//! origin/main (`git merge --ff-only`), so the person and the agents who read
//! code there see what landed (main_checkout.rs). In agent-instructions the
//! checkout's post-merge hook then runs install.sh, which installs the landed
//! builds and links the landed rules and skills; that install may move the
//! stores, so it comes after every record, and it would wait forever for a
//! use the landing still held. Land finds the main checkout when it opens the
//! landing, so the fast-forward does not depend on the worktree's folder
//! afterwards. A clean main checkout on another branch goes back to main
//! first. A main checkout with the person's own commits or edits in the way
//! stays as it is, and land puts a your-step question on the project's stack
//! (main_checkout.rs). The landing still succeeds: the commits stay on
//! origin/main and the records stay written.
//!
//! The store's checks and records run as `builds` commands of this same
//! program, so their output is held back and shown only when one fails.

use crate::clock::Moment;
use std::cell::{Cell, RefCell};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cleanup::Room;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::land_run::{LandRun, Step, StepKind};
use crate::lists::Id;
use crate::merged_command::merged;
use crate::output::Report;
use crate::text::shell_word;
use boards::git;

/// What a refusal of `builds land` says of its use.
fn usage() -> String {
    format!(
        "{} (run it in the worktree whose branch holds the commits, with nothing uncommitted there, and in a repo of a project with a claim on it; with no sha, land takes every commit of the branch that origin/main lacks, oldest first, and says which)",
        crate::command::Command::Land.usage_text()
    )
}

/// Checks the result checked out at a folder, for the landing's project:
/// Ok(Err) holds what land prints when the check fails.
pub type ResultCheck =
    fn(Room, &Path, Option<&str>, &mut Report) -> Result<std::result::Result<(), String>>;

/// What a landing runs on: this Mac's places, whose stores it reads and
/// writes, and the check of its result.
#[derive(Clone, Copy)]
pub struct Machine<'a> {
    pub places: &'a crate::places::Places,
    pub check: ResultCheck,
    /// What the check's Bazel run checks the volume's room with.
    pub room: Room<'a>,
}

/// How many times a refused push is tried again from a fresh fetch.
const ATTEMPTS: usize = 5;

pub fn cmd_land(tool: &crate::tool::Tool, args: &crate::args::Args) -> Result<()> {
    let stores = hold_stores()?;
    crate::land_stop::install().context(|| "installing the handlers of the stop signals".into())?;
    let mut stdout = crate::output::answer_handle().lock();
    land_recorded(
        Machine {
            places: &tool.places,
            check: crate::bazel_checks::check_result,
            room: tool.room(),
        },
        &tool.program,
        args,
        &mut Report::to(&mut stdout),
        stores,
    )
}

/// Takes the use of the stores that the landing holds until it has written
/// the record of its run (install_gate.rs), so an install that moves a store
/// to another schema waits for the landing. When an install ran after this
/// program started, this program writes a store of another schema, so it runs
/// the installed builds in its place.
fn hold_stores() -> Result<Option<crate::install_gate::Holding<'static>>> {
    match crate::install_gate::hold_current()? {
        crate::install_gate::Hold::Holds(stores) => Ok(stores),
        crate::install_gate::Hold::InstallRan => Err(crate::install_gate::run_installed(
            "builds install ran before this landing began, so the landing runs the installed builds program in its place",
        )),
    }
}

/// Lands <args> with <program> answering the `builds` commands the landing
/// runs, writes the record of the run to its project's store in <machine>'s places,
/// ends <stores>, the landing's use of the stores, and then fast-forwards the
/// repo's main checkout when the landing pushed. In agent-instructions the
/// main checkout's post-merge hook installs the landed builds, which may move
/// the store to another schema, so every record comes before it, and the use
/// ends first because install waits for every use.
fn land_recorded(
    machine: Machine,
    program: &Path,
    args: &crate::args::Args,
    out: &mut Report,
    stores: Option<crate::install_gate::Holding<'_>>,
) -> Result<()> {
    let Ended {
        result,
        run,
        pushed_to,
    } = land_profiled(machine, program, args, out);
    if let Some(run) = &run {
        record_run(machine.places, run);
    }
    drop(stores);
    if let Some(pushed) = &pushed_to {
        forward_main_checkout(machine.places, pushed, out);
    }
    result
}

/// Writes <run> to its project's store; a failure is said and changes
/// nothing about the landing's result.
fn record_run(places: &crate::places::Places, run: &LandRun) {
    let written = crate::land_run::record(
        &places.lists.join(&run.project).join(crate::db::DATABASE),
        run,
    );
    if let Err(error) = written {
        crate::output::note(format!("this landing was not recorded: {}", error.text()));
    }
}

/// Ends the landing with <message> on <out> and exit status 1.
fn refuse(out: &mut Report, message: impl AsRef<str>) -> Fail {
    out.pass_through(message.as_ref());
    Fail::Exit(1)
}

/// Whether the git command succeeded, saying nothing.
fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// What the git command printed, without trailing newlines, or nothing when it failed.
fn git_text(dir: &Path, args: &[&str]) -> Option<String> {
    let output = git(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .trim_end_matches('\n')
            .to_string()
    })
}

/// What a landing writes into a turn file once it holds the lock: its process
/// id, the branch it started on once it has read it, and what it lands
/// (`record_pid` and `record_branch` read the first two back).
pub fn turn_record(pid: u32, branch: Option<&str>, what: &str) -> String {
    match branch {
        Some(branch) => format!("process {pid} on branch {branch} landing {what}"),
        None => format!("process {pid} landing {what}"),
    }
}

/// The branch that the turn file's text <record> names: None before the
/// landing has read where it started, and for a landing that started on a
/// detached HEAD.
pub fn record_branch(record: &str) -> Option<&str> {
    let mut words = record.strip_prefix("process ")?.split(' ').skip(1);
    match (words.next(), words.next(), words.next()) {
        (Some("on"), Some("branch"), branch) => branch,
        _ => None,
    }
}

/// The process id that the turn file's text <record> names.
pub fn record_pid(record: &str) -> Option<i32> {
    record
        .strip_prefix("process ")?
        .split(' ')
        .next()?
        .parse()
        .ok()
}

/// What the landing that holds the turn file <path> wrote there: empty when
/// it has written nothing yet.
pub fn read_holder(file: &mut std::fs::File, path: &Path) -> Result<String> {
    let mut holder = String::new();
    file.read_to_string(&mut holder)
        .context(|| format!("reading {}", path.display()))?;
    Ok(holder.trim().to_string())
}

/// Waits for, then holds, the exclusive lock in the file <path>, which a
/// landing holds for its turn. While another landing holds it, says on <out>
/// that this one waits for <whose> turn and which landing holds it: the
/// holder writes <me> into the file once it has the lock.
fn take_turn(path: &Path, whose: &str, me: &str, out: &mut Report) -> Result<std::fs::File> {
    let mut file = crate::flock::open_creating(path)?;
    if !crate::flock::try_lock(&file, libc::LOCK_EX, path)? {
        let holder = read_holder(&mut file, path)?;
        out.say(format!(
            "waiting for {whose} to finish first: {}",
            if holder.is_empty() {
                "another landing holds it"
            } else {
                &holder
            }
        ));
        crate::flock::lock(&file, libc::LOCK_EX, path)?;
        out.say(format!("{whose} finished, so this landing has its turn"));
    }
    write_turn(&mut file, path, me)?;
    Ok(file)
}

/// Replaces what the turn file <file> at <path> says with <record>.
fn write_turn(file: &mut std::fs::File, path: &Path, record: &str) -> Result<()> {
    file.set_len(0)
        .and_then(|()| file.seek(SeekFrom::Start(0)))
        .and_then(|_| file.write_all(record.as_bytes()))
        .context(|| format!("writing {}", path.display()))
}

/// The words of <args>, as a shell reads them.
fn shell_words(args: &[String]) -> String {
    args.iter()
        .map(|arg| shell_word(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Waits for, then holds, the exclusive lock of one landing in a worktree
/// (`land.lock` in its git dir), as `take_turn` does. Returns the file and
/// its path.
fn lock_worktree(
    worktree: &Path,
    args: &[String],
    out: &mut Report,
) -> Result<(std::fs::File, PathBuf)> {
    let git_dir = git_text(worktree, &["rev-parse", "--absolute-git-dir"])
        .ok_or_else(|| Fail::Message(format!("{} is not a git worktree", worktree.display())))?;
    let path = PathBuf::from(git_dir).join(WORKTREE_TURN_FILE);
    let file = take_turn(
        &path,
        &format!("the landing in {}", worktree.display()),
        &turn_record(std::process::id(), None, &shell_words(args)),
        out,
    )?;
    Ok((file, path))
}

/// The file in a worktree's git folder whose lock a landing in the worktree
/// holds (`lock_worktree`).
pub const WORKTREE_TURN_FILE: &str = "land.lock";

/// What a landing was asked for, from the arguments after the worktree.
struct Request {
    /// `--done N` and `--part N`, as given.
    items: Vec<String>,
    /// `--project P`: the project the caller says the worktree is in. Land
    /// reads the project from the worktree's claim and repo, uses P when two
    /// projects hold the repo and the claim names none, and refuses a P that
    /// differs.
    project: Option<String>,
    shas: Vec<String>,
}

impl Request {
    /// Does the landing advance an item without finishing it?
    fn has_part(&self) -> bool {
        self.items.iter().any(|word| word == "--part")
    }
}

/// Where the worktree's HEAD was when the landing began: on its branch, or
/// detached at a commit. Land checks it out again after a refusal, and after a
/// landing that leaves commits there to land later.
#[derive(Clone)]
enum Start {
    Branch(String),
    Detached(String),
}

impl Start {
    fn read(dir: &Path) -> Result<Start> {
        if let Some(branch) = git_text(dir, &["symbolic-ref", "-q", "--short", "HEAD"]) {
            return Ok(Start::Branch(branch));
        }
        match git_text(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]) {
            Some(sha) => Ok(Start::Detached(sha)),
            None => fail!("{} has no commit checked out", dir.display()),
        }
    }

    /// The rev git knows it by.
    fn rev(&self) -> &str {
        match self {
            Start::Branch(name) | Start::Detached(name) => name,
        }
    }

    /// What the landing calls it.
    fn name(&self) -> String {
        match self {
            Start::Branch(branch) => format!("branch {branch}"),
            Start::Detached(sha) => format!("detached HEAD {}", &sha[..sha.len().min(12)]),
        }
    }

    /// Checks it out in <dir> again; says whether git did.
    fn check_out(&self, dir: &Path) -> bool {
        match self {
            Start::Branch(branch) => git_ok(dir, &["checkout", "-q", branch, "--"]),
            Start::Detached(sha) => git_ok(dir, &["checkout", "-q", "--detach", sha]),
        }
    }
}

/// Refuses a worktree with uncommitted changes, untracked files included:
/// they are its agent's work in progress, and the checkouts land makes would
/// carry them into the result or stop on them.
fn require_clean(dir: &Path, out: &mut Report) -> Result<()> {
    let Some(status) = git_text(dir, &["status", "--porcelain"]) else {
        return Err(refuse(
            out,
            format!("refusing: git status failed in {}", dir.display()),
        ));
    };
    if status.is_empty() {
        return Ok(());
    }
    Err(refuse(
        out,
        format!(
            "refusing: {} has uncommitted changes, so its agent is not done there; land fetched and pushed nothing. Commit or remove them first:\n{status}",
            dir.display()
        ),
    ))
}

/// Resolves each of <shas> to the full id of the one commit it names, so that
/// everything after (the push, the records) uses full ids whatever the caller
/// typed. Refuses an argument that names no commit or more than one (an
/// ambiguous abbreviation), and a commit that is not on the worktree's HEAD:
/// land puts a branch on origin/main only from the worktree that has the
/// branch checked out.
fn resolve_on_head(
    dir: &Path,
    start: &Start,
    shas: &[String],
    out: &mut Report,
) -> Result<Vec<String>> {
    let mut full = Vec::new();
    for sha in shas {
        let commit = format!("{sha}^{{commit}}");
        let Some(id) = git_text(dir, &["rev-parse", "--verify", "--quiet", &commit]) else {
            return Err(refuse(
                out,
                format!(
                    "refusing: {sha} does not name exactly one commit in {}",
                    dir.display()
                ),
            ));
        };
        if !git_ok(dir, &["merge-base", "--is-ancestor", &id, "HEAD"]) {
            return Err(refuse(
                out,
                format!(
                    "refusing: {sha} is not on {} in {}; run builds land in the worktree that has the commit's branch checked out",
                    start.name(),
                    dir.display()
                ),
            ));
        }
        full.push(id);
    }
    Ok(full)
}

/// The commits of the worktree's branch that origin/main lacks, newest first.
/// Refuses when git cannot say.
fn waiting_commits(
    dir: &Path,
    start: &Start,
    out: &mut Report,
) -> Result<Vec<crate::side_git::Commit>> {
    crate::side_git::waiting_to_land(dir, start.rev()).map_err(|error| {
        refuse(
            out,
            format!(
                "refusing: reading what waits to land on {} failed: {error}",
                start.name()
            ),
        )
    })
}

/// The commits of the worktree's branch that origin/main lacks, oldest first,
/// for a landing that names none; says which it took. Refuses a branch that
/// holds none.
fn branch_commits(dir: &Path, start: &Start, out: &mut Report) -> Result<Vec<String>> {
    let mut waiting = waiting_commits(dir, start, out)?;
    if waiting.is_empty() {
        return Err(refuse(
            out,
            format!(
                "refusing: {} holds no commit that origin/main lacks, so there is nothing to land",
                start.name()
            ),
        ));
    }
    waiting.reverse();
    out.say(format!(
        "no commit named: landing the {} commit(s) of {} that origin/main lacks, oldest first: {}",
        waiting.len(),
        start.name(),
        crate::unlanded::commit_words(&waiting)
    ));
    Ok(waiting.into_iter().map(|c| c.full).collect())
}

/// The request of <args>, the landing's arguments.
fn parse(args: &crate::args::Args) -> Result<Request> {
    let items = args
        .given_flags()
        .filter(|(flag, _)| ["--done", "--part"].contains(flag))
        .flat_map(|(flag, values)| std::iter::once(flag.to_string()).chain(values.iter().cloned()))
        .collect();
    Ok(Request {
        items,
        project: args.value("project")?.map(str::to_string),
        shas: args.positional()[1..].to_vec(),
    })
}

/// The project a landing's records go to, who they name as having landed,
/// and the key of the change under review.
#[derive(Clone)]
struct Recording {
    project: String,
    /// The name on the worktree's claim, which land reads before it starts.
    by: String,
    /// The key `builds review` names the branch's change by, which land
    /// reads before it starts: after the push the worktree may be detached.
    key: String,
}

struct Landing<'a> {
    /// This Mac's places and the check of the landing's result.
    machine: Machine<'a>,
    program: &'a Path,
    workdir: PathBuf,
    /// The repo's main checkout, read when the landing opened: the worktree's
    /// folder may be gone once the landing ends.
    main: PathBuf,
    request: Request,
    start: Start,
    /// What the store records the landing under; None when the repo is in no
    /// project, which records nothing.
    recording: Option<Recording>,
    /// The steps taken so far, in order (`Landing::timing`).
    steps: RefCell<Vec<Step>>,
    /// Did the push succeed?
    pushed: Cell<bool>,
}

/// A step that is running: it joins the landing's steps when it is dropped,
/// whichever way the code around it ends.
struct Timing<'a> {
    steps: &'a RefCell<Vec<Step>>,
    kind: StepKind,
    started_at: i64,
    began: Moment,
}

impl Drop for Timing<'_> {
    fn drop(&mut self) {
        self.steps.borrow_mut().push(Step {
            kind: self.kind,
            started_at: self.started_at,
            ms: self.began.elapsed().as_millis() as u64,
        });
    }
}

impl Landing<'_> {
    /// Times a step of the landing until the returned value is dropped.
    fn timing(&self, kind: StepKind) -> Timing<'_> {
        Timing {
            steps: &self.steps,
            kind,
            started_at: crate::clock::now(),
            began: Moment::now(),
        }
    }

    /// Runs `builds <args>` (this program), merged output.
    fn builds(&self, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(self.program);
        command.args(args);
        merged(command)
    }

    /// The `builds` command line for <verb> with the landing's worktree, items, <shas>
    /// and <project>, which a repo in two projects cannot tell from the worktree.
    fn with_items(
        &self,
        head: &[&str],
        with_items: bool,
        shas: &[String],
        project: &str,
    ) -> Vec<String> {
        let mut line: Vec<String> = head.iter().map(|s| s.to_string()).collect();
        line.push(self.workdir.display().to_string());
        if with_items {
            line.extend(self.request.items.iter().cloned());
        }
        line.extend(shas.iter().cloned());
        line.push("--project".to_string());
        line.push(project.to_string());
        line
    }

    fn run_line(&self, line: &[String]) -> (bool, String) {
        let args: Vec<&str> = line.iter().map(String::as_str).collect();
        self.builds(&args)
    }

    /// Refuses `--done N` while the branch holds commits that this landing
    /// does not put on origin/main: the item stays open for them, which
    /// `--part N` does. A landing without `--done` has nothing to check.
    fn check_done_leaves_nothing(&self, out: &mut Report) -> Result<()> {
        if !self.request.items.iter().any(|word| word == "--done") {
            return Ok(());
        }
        let waiting = waiting_commits(&self.workdir, &self.start, out)?;
        let left: Vec<_> = waiting
            .into_iter()
            .filter(|commit| !self.request.shas.contains(&commit.full))
            .collect();
        if left.is_empty() {
            return Ok(());
        }
        out.say("LANDING REFUSED, land fetched and pushed nothing:");
        Err(refuse(
            out,
            format!(
                "refusing --done: this landing leaves {} commit(s) of {} unlanded ({}), so the item must stay open for them. Land these commits with --part N, and pass --done N with the landing of the last one",
                left.len(),
                self.start.name(),
                crate::unlanded::commit_words(&left)
            ),
        ))
    }

    /// The checks of the lists that run before anything is fetched or picked.
    fn check_lists(&self, out: &mut Report) -> Result<()> {
        let request = &self.request;
        let workdir = self.workdir.display();
        let Some(Recording { project, key, .. }) = &self.recording else {
            if !request.items.is_empty() {
                return Err(refuse(
                    out,
                    format!(
                        "refusing: {workdir} is in no project of the lists, so --done and --part don't apply"
                    ),
                ));
            }
            return Ok(());
        };
        if request.items.is_empty() {
            return Err(refuse(
                out,
                format!(
                    "refusing: {workdir} is in the project {project}; name the work item this lands with --done N or --part N"
                ),
            ));
        }
        let (ok, said) = self.run_line(&self.with_items(
            &["item", "check-landing"],
            true,
            &request.shas,
            project,
        ));
        if !ok {
            out.say("LANDING REFUSED, land fetched and pushed nothing:");
            return Err(refuse(out, said));
        }
        self.check_done_leaves_nothing(out)?;
        let (ok, said) = self.run_line(&self.review_line("check-landing", project, key));
        if !ok {
            out.say("LANDING REFUSED, land fetched and pushed nothing:");
            return Err(refuse(out, said));
        }
        if said.starts_with(crate::review::marked_mechanical::TAKEN) {
            out.pass_through(said.trim_end());
        }
        Ok(())
    }

    /// In a repo of a project, checks that a passing app build of the branch
    /// ran the shots of each board the landing's commits edit (shots_landing.rs),
    /// before anything is fetched, and prints the lines it says of dropped
    /// shots prefixes and of pairs the base never rendered. A board edit with
    /// no covering build ends the landing with the refusal.
    fn check_board_edits(&self, out: &mut Report) -> Result<()> {
        if self.recording.is_none() {
            return Ok(());
        }
        let branch = self.request.shas.last().expect("a landing names a commit");
        let checked = crate::shots_landing::landing(
            self.machine.places,
            &self.workdir,
            branch,
            self.start.rev(),
            &self.request.shas,
        );
        match checked {
            Ok(Ok(lines)) => {
                if !lines.is_empty() {
                    out.pass_through(lines.join("\n"));
                }
                Ok(())
            }
            Ok(Err(said)) => Err(refuse(
                out,
                format!("BOARD SHOTS NOT RUN on the branch, nothing fetched or pushed:\n{said}"),
            )),
            Err(error) => Err(refuse(
                out,
                format!(
                    "BOARD SHOTS NOT RUN on the branch, nothing fetched or pushed: land could not read the shots takes: {}",
                    error.text()
                ),
            )),
        }
    }

    /// `builds review <verb>` for the landing's worktree and commits, as
    /// given, and the change's key, which finds its review.
    fn review_line(&self, verb: &str, project: &str, key: &str) -> Vec<String> {
        let mut line = vec![
            "review".to_string(),
            verb.to_string(),
            self.workdir.display().to_string(),
            "--project".to_string(),
            project.to_string(),
            "--landing".to_string(),
            key.to_string(),
        ];
        line.extend(self.request.shas.iter().cloned());
        line
    }

    /// Records what landed, as `builds item landed` with the commits now on
    /// origin/main,
    /// and `builds review landed` with the commits as given and, when commits
    /// of the branch still wait to land (<waiting>), `--more-to-land`. Each is idempotent, so a failure prints
    /// the rerun. Says whether every record was written.
    fn record(&self, on_main: &[String], waiting: bool, out: &mut Report) -> bool {
        let Some(Recording { project, by, key }) = &self.recording else {
            return true;
        };
        let mut all_written = true;
        let mut lines: Vec<Vec<String>> = Vec::new();
        if !self.request.items.is_empty() {
            lines.push(self.with_items(&["item", "landed"], true, on_main, project));
        }
        let mut review = self.review_line("landed", project, key);
        if waiting {
            review.push("--more-to-land".to_string());
        }
        lines.push(review);
        for mut line in lines {
            line.push("--by".to_string());
            line.push(by.clone());
            let (ok, said) = self.run_line(&line);
            if !ok {
                all_written = false;
                out.say(format!("LANDED, NOT RECORDED: {said}"));
                let words: Vec<String> = line.iter().map(|word| shell_word(word)).collect();
                out.say(format!("rerun: builds {}", words.join(" ")));
            }
        }
        all_written
    }

    /// Checks out the branch or commit the worktree had when the landing
    /// began, after a refusal, and prints what went wrong when git fails.
    fn go_back(&self, out: &mut Report) {
        let mut reset = git(&self.workdir);
        reset.args(["reset", "-q", "--hard"]);
        let (reset, said) = merged(reset);
        if !reset {
            // A checkout after a failed reset would carry the refused
            // landing's files onto the branch as uncommitted changes.
            out.say(format!("could not reset {} to drop the refused landing's files, so it stays on the refused result; reset it and check out {} by hand:\n{said}",
                self.workdir.display(),
                self.start.name()));
            return;
        }
        if !self.start.check_out(&self.workdir) {
            out.say(format!(
                "could not check out {} again in {}; check it out by hand",
                self.start.name(),
                self.workdir.display()
            ));
        }
    }

    /// After the push, leaves the worktree detached at the landed commit when
    /// the branch it started on has nothing left to land, and otherwise checks
    /// that branch out again. Prints which, and how many commits wait to land
    /// there. When git fails to say what waits, land treats it as commits
    /// waiting, so the worktree keeps its claim.
    fn leave(&self, out: &mut Report) -> bool {
        let dir = self.workdir.display();
        let start = self.start.name();
        let waiting = match crate::side_git::waiting_to_land(&self.workdir, self.start.rev()) {
            Ok(waiting) if waiting.is_empty() => {
                out.say(format!(
                    "{dir} is detached at the landed commit: nothing on its {start} waits to land"
                ));
                return false;
            }
            Ok(waiting) => format!("{} commit(s) there wait to land", waiting.len()),
            Err(error) => format!("reading what waits to land there failed: {error}"),
        };
        if self.start.check_out(&self.workdir) {
            out.say(format!("{dir} is back on its {start}: {waiting}"));
        } else {
            out.say(format!("{dir} stays at the landed commit, since git could not check out its {start} again: {waiting}"));
        }
        true
    }

    /// Releases the worktree when it still has a claim (`builds item landed`
    /// releases the worktree of an item the landing finishes), and prints the
    /// result. When `builds release` refuses, for example because an item
    /// still runs there, the worktree keeps its claim and the landing still
    /// succeeds: the commits are on origin/main.
    fn release(&self, out: &mut Report) {
        let dir = self.workdir.display().to_string();
        let checkout = match crate::checkout::Checkout::at(&self.workdir) {
            Ok(Some(checkout)) => checkout,
            Ok(None) => {
                out.say(format!(
                    "kept the claim of {dir}: git finds no checkout there"
                ));
                return;
            }
            Err(error) => {
                out.say(format!("kept the claim of {dir}: {}", error.text()));
                return;
            }
        };
        if !checkout.claim_file().exists() {
            return;
        }
        let (ok, said) = self.builds(&["release", &dir]);
        if ok {
            out.say(format!("released {dir}"));
        } else {
            out.say(format!("kept the claim of {dir}: {said}"));
        }
    }

    /// After the push: leaves the worktree, records the landing, and releases
    /// the worktree when its agent has nothing left there. The main checkout
    /// moves only after land writes the record of the run (`land_recorded`).
    fn finish(&self, on_main: &[String], out: &mut Report) -> Result<()> {
        let waiting = {
            let _timing = self.timing(StepKind::Finish);
            self.leave(out)
        };
        let recorded = {
            let _timing = self.timing(StepKind::Records);
            self.record(on_main, waiting, out)
        };
        if recorded && !waiting && !self.request.has_part() {
            let _timing = self.timing(StepKind::Finish);
            self.release(out);
        }
        if recorded { Ok(()) } else { Err(Fail::Exit(1)) }
    }

    /// What the landing recorded of itself, once it ended: None when the repo
    /// is in no project. <started_at> and <began> mark the start of the run,
    /// before its first step.
    fn run_record(&self, started_at: i64, began: Moment) -> Result<Option<LandRun>> {
        let Some(Recording { project, by, .. }) = self.recording.as_ref() else {
            return Ok(None);
        };
        let items = self
            .request
            .items
            .chunks(2)
            .map(|pair| Id::parse(&pair[1]))
            .collect::<Result<Vec<_>>>()?;
        let mut commits = Vec::new();
        for sha in &self.request.shas {
            let Some(time) = git_text(&self.workdir, &["log", "-1", "--format=%ct", sha]) else {
                fail!("git could not read the commit time of {sha}");
            };
            let Ok(time) = time.parse() else {
                fail!("git gave {time:?} as the commit time of {sha}");
            };
            commits.push((sha.clone(), time));
        }
        Ok(Some(LandRun {
            project: project.clone(),
            started_at,
            repo: crate::checkout::file_name(&self.main),
            worktree: self.workdir.display().to_string(),
            branch: match &self.start {
                Start::Branch(branch) => Some(branch.clone()),
                Start::Detached(_) => None,
            },
            by: by.clone(),
            ms: began.elapsed().as_millis() as u64,
            landed: self.pushed.get(),
            items,
            commits,
            steps: self.steps.borrow().clone(),
        }))
    }
}

/// The name on the worktree's claim, which the records after the push give as
/// who landed; refuses a worktree with no claim.
fn require_claim(workdir: &Path, out: &mut Report) -> Result<String> {
    let claim = match crate::checkout::Checkout::at(workdir)? {
        Some(checkout) => crate::claim::Claim::read(&checkout.claim_file())?,
        None => None,
    };
    match claim {
        Some(claim) if !claim.who.is_empty() => Ok(claim.who),
        _ => Err(refuse(
            out,
            format!(
                "refusing: {} is not claimed; claim it for its agent (builds claim), since the store records the landing under that name",
                workdir.display()
            ),
        )),
    }
}

/// Brings the main checkout <main> forward to origin/main (`main_checkout::
/// settle`) and says what happened: a main checkout with the person's own
/// commits or edits in the way gets a your-step question on the stack of the
/// landing's project, which the landing read before it pushed.
fn forward_main_checkout(places: &crate::places::Places, pushed: &Pushed, out: &mut Report) {
    let (project, by) = match &pushed.recording {
        Some(Recording { project, by, .. }) => (Some(project.as_str()), by.clone()),
        None => (None, "land".to_string()),
    };
    let stamp = crate::lists::Stamp { at: pushed.at, by };
    for line in crate::main_checkout::settle(places, project, &pushed.main, Some(&stamp)).lines {
        out.say(line);
    }
    report_failed_install(places, &pushed.main, out);
}

/// Prints an INSTALL FAILED line when the last install of the main checkout
/// <main> failed, or the waiter of a pending install failed. The post-merge
/// hook runs install.sh after the fast-forward, and git does not report the
/// hook's failure, so land reads the record install.sh leaves
/// (`main_checkout::failed_install`), and the waiter runs apart from every
/// command, so land reads the record it leaves (`install_pending::failure`).
/// A failure from an earlier landing stays until an install succeeds.
fn report_failed_install(places: &crate::places::Places, main: &Path, out: &mut Report) {
    let waiter = match crate::install_pending::failure(places) {
        Ok(failure) => failure.map(|failure| match failure {
            crate::install_pending::Failure::EarlierOnPath(why) => format!(
                "the pending builds install failed ({why}), so the builds on PATH is older than origin/main until an install succeeds"
            ),
            crate::install_pending::Failure::AfterPath(why) => format!(
                "the pending builds install put its builds on PATH, then failed at the rest of the install ({why})"
            ),
        }),
        Err(error) => Some(format!(
            "builds could not read how the last pending install ended: {}",
            error.text()
        )),
    };
    for words in crate::main_checkout::failed_install_words(main)
        .into_iter()
        .chain(waiter)
    {
        out.say(format!(
            "INSTALL FAILED: {words}. Once the cause is fixed, run: {}",
            crate::main_checkout::install_command(main)
        ));
    }
}

/// What land needs to move the main checkout once it pushed.
struct Pushed {
    /// The main checkout of the repo the landing pushed to.
    main: PathBuf,
    /// The project and the claim's name the landing recorded itself under,
    /// read before the push; None for a repo in no project.
    recording: Option<Recording>,
    /// When the landing began, for the stamp of a question it stacks.
    at: i64,
}

/// How a landing ended, before land writes the record of its run and moves
/// the main checkout.
struct Ended {
    result: Result<()>,
    /// The record of the run, when the repo is in a project and the run got
    /// as far as reading which one; boxed, since a run that got no further
    /// holds nothing.
    run: Option<Box<LandRun>>,
    /// The main checkout of the repo the landing pushed to, which land
    /// fast-forwards; None when the landing pushed nothing.
    pushed_to: Option<Pushed>,
}

impl Ended {
    fn before_landing(result: Result<()>) -> Ended {
        Ended {
            result,
            run: None,
            pushed_to: None,
        }
    }
}

/// The landing, with the program that answers the `builds` commands it runs
/// (this program; tests pass a stand-in) and <out> for what it says. Land
/// holds the worktree's lock only until it has run.
fn land_profiled(
    machine: Machine,
    program: &Path,
    args: &crate::args::Args,
    out: &mut Report,
) -> Ended {
    let started_at = crate::clock::now();
    let began = Moment::now();
    let Some(worktree) = args.positional().first() else {
        return Ended::before_landing(Err(refuse(out, usage())));
    };
    let rest = args.words();
    let waiting = (crate::clock::now(), Moment::now());
    let (workdir, (mut lock, turn_file)) = match std::path::absolute(worktree)
        .context(|| format!("resolving {worktree}"))
        .and_then(|workdir| Ok((workdir.clone(), lock_worktree(&workdir, rest, out)?)))
    {
        Ok(held) => held,
        Err(error) => return Ended::before_landing(Err(error)),
    };
    let lock_step = Step {
        kind: StepKind::Lock,
        started_at: waiting.0,
        ms: waiting.1.elapsed().as_millis() as u64,
    };
    let mut landing = match open_landing(machine, program, workdir, args, out) {
        Ok(landing) => landing,
        Err(error) => return Ended::before_landing(Err(error)),
    };
    // Written before the landing moves HEAD, so health knows which branch the
    // worktree works on while the landing checks out other commits there.
    if let Start::Branch(branch) = &landing.start {
        let record = turn_record(std::process::id(), Some(branch), &shell_words(rest));
        if let Err(error) = write_turn(&mut lock, &turn_file, &record) {
            return Ended::before_landing(Err(error));
        }
    }
    landing.steps.borrow_mut().push(lock_step);
    let way_back = (landing.workdir.clone(), landing.start.clone());
    // The worktree was clean when the landing began, so the reset drops only
    // the landing's own files (as `go_back` does), which a checkout would
    // carry onto the branch or fail on.
    crate::land_stop::arm(move || {
        git_ok(&way_back.0, &["reset", "-q", "--hard"]) && way_back.1.check_out(&way_back.0)
    });
    let result = landing.proceed(out);
    crate::land_stop::disarm();
    let run = match landing.run_record(started_at, began) {
        Ok(run) => run.map(Box::new),
        Err(error) => {
            crate::output::note(format!("this landing was not recorded: {}", error.text()));
            None
        }
    };
    Ended {
        result,
        run,
        pushed_to: landing.pushed.get().then(|| Pushed {
            main: landing.main.clone(),
            recording: landing.recording.clone(),
            at: started_at,
        }),
    }
}

/// The landing of <args>, once the worktree is clean and on the commits.
fn open_landing<'a>(
    machine: Machine<'a>,
    program: &'a Path,
    workdir: PathBuf,
    args: &crate::args::Args,
    out: &mut Report,
) -> Result<Landing<'a>> {
    let mut request = parse(args)?;
    let start = Start::read(&workdir)?;
    let Some(checkout) = crate::checkout::Checkout::at(&workdir)? else {
        fail!("git finds no checkout at {}", workdir.display());
    };
    require_clean(&workdir, out)?;
    // Commits read from the branch are on its HEAD by construction.
    request.shas = if request.shas.is_empty() {
        branch_commits(&workdir, &start, out)?
    } else {
        resolve_on_head(&workdir, &start, &request.shas, out)?
    };
    Ok(Landing {
        machine,
        program,
        workdir,
        main: checkout.main,
        request,
        start,
        recording: None,
        steps: RefCell::new(Vec::new()),
        pushed: Cell::new(false),
    })
}

impl Landing<'_> {
    /// Reads the project, checks that the landing undoes no landed work
    /// (land_undo.rs), the lists and the branch's app builds, puts the commits
    /// on origin/main and finishes.
    fn proceed(&mut self, out: &mut Report) -> Result<()> {
        let dir = self.workdir.display().to_string();
        let mut project_of = vec!["lists", "project-of", &dir];
        if let Some(named) = &self.request.project {
            project_of.extend(["--project", named]);
        }
        let (ok, project) = self.builds(&project_of);
        if !ok {
            return Err(refuse(
                out,
                format!("refusing: builds lists project-of failed: {project}"),
            ));
        }
        if let Some(named) = &self.request.project
            && *named != project
        {
            let says = if project.is_empty() {
                format!("{} is in no project of the lists", self.workdir.display())
            } else {
                format!("{} is in project {project}", self.workdir.display())
            };
            return Err(refuse(
                out,
                format!(
                    "refusing: --project {named} does not match the worktree: {says}. The claim on a worktree decides its project over --project"
                ),
            ));
        }
        if !project.is_empty() {
            let by = require_claim(&self.workdir, out)?;
            let (ok, key) = self.builds(&[
                "review",
                "key",
                &self.workdir.display().to_string(),
                "--project",
                &project,
            ]);
            if !ok {
                return Err(refuse(
                    out,
                    format!("refusing: builds review key failed: {key}"),
                ));
            }
            self.recording = Some(Recording { project, by, key });
        }
        {
            let _timing = self.timing(StepKind::ListsCheck);
            self.check_undone(out)?;
            self.check_lists(out)?;
            self.check_board_edits(out)?;
        }
        let on_main = self.put_on_main(out)?;
        self.pushed.set(true);
        crate::land_stop::disarm();
        self.finish(&on_main, out)
    }
}

#[path = "land_push.rs"]
mod push;

#[path = "land_undo.rs"]
mod undo;

#[cfg(test)]
#[path = "land_tests.rs"]
mod tests;
