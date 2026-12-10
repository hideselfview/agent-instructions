//! `builds shots take <repo> <ref> <prefix>...`: takes the shots the prefixes
//! select at the commit <ref> names, and compares them with the boards and
//! with the shots of the commit's merge base with origin/main.
//!
//! For each platform of the prefixes, one Bazel test takes the shots: the
//! target the repo tags `shots-<platform>`, run with the selection and the
//! component scenes' board sizes in `--test_env`, on the Mac that
//! `--//bazel:shots_host` names, so that the branch's shots and the merge
//! base's are drawn on one Mac. The harness writes each shot into the test's
//! undeclared outputs, which builds collects and gives to the checker
//! (`builds shots run --taken`) once for each prefix. Bazel's cache answers a
//! take whose inputs and selection did not change.
//!
//! The merge base's shots are cached runs (shots_cache.rs). When one is
//! missing, builds takes it in a worktree it keeps for the repo,
//! `<repo>-worktrees/shots-base`, detached at the merge base. A commit that
//! is not checked out clean where the command runs is taken the same way in
//! `<repo>-worktrees/shots-ref`.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use boards::app_build::Platform;

use crate::bazel::{Download, Invocation, Queue, Verb};
use crate::checkout::{Checkout, fetched_local_source};
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::Host;
use crate::lane::Lane;
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::output::note;
use crate::shots_cache::{self, Cached, Key};
use crate::shots_declared::ShotDeclarations;
use crate::shots_program::versions;
use crate::shots_records::Take;
use crate::tool::Tool;

/// The variables of a shots test's environment that builds sets.
const SELECT: &str = "BUILDS_SHOTS_SELECT";
const BOARD_SIZES: &str = "BUILDS_SHOTS_BOARD_SIZES";
const WINDOWS: &str = "BUILDS_SHOTS_WINDOWS";
const ENVIRONMENT: &str = "BUILDS_SHOTS_ENVIRONMENT";

/// Bazel's exit codes for a build that failed and for tests that failed
/// after a build.
const BUILD_FAILED: i32 = 1;
const TESTS_FAILED: i32 = 3;

/// What a command asks builds to take.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    pub prefixes: Vec<String>,
    /// Whether to add the shots of the boards and components the commit's
    /// branch changes.
    pub design: bool,
    /// The app to take every shot of.
    pub all: Option<String>,
    /// Whether to run each test again where Bazel has its result.
    pub fresh: bool,
    /// Whether the take makes pictures for `builds shots picture`, whose
    /// answer is a path: the checker's findings then go to stderr.
    pub for_picture: bool,
}

/// How one prefix of a take ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub prefix: String,
    pub passed: bool,
}

/// A take: the commit it built and how each prefix ended.
#[derive(Clone, Debug)]
pub struct Takes {
    pub commit: String,
    pub outcomes: Vec<Outcome>,
}

/// What the checker compares a prefix's shots with.
enum Before {
    /// The findings.json of the merge base's run.
    Run(PathBuf),
    /// The merge base declares no shot of the prefix.
    Empty(String),
    /// The run is the merge base's own.
    Base,
    /// The commit is on origin/main, which compares with nothing.
    Nothing,
}

/// What the prefixes of a branch's take compare with.
struct Compared {
    befores: BTreeMap<String, Before>,
}

/// A checkout that a take builds, locked while the take uses it.
struct Tree {
    dir: PathBuf,
    _lock: Option<File>,
}

/// Everything a take of one commit reads.
struct Taking<'a> {
    tool: &'a Tool,
    repo: &'a str,
    /// The repo's checkout that its commits are read from.
    source: PathBuf,
    fresh: bool,
    for_picture: bool,
}

/// Takes the shots <asked> of <repo> at <git_ref>.
pub fn take(tool: &Tool, repo: &str, git_ref: &str, asked: &Asked) -> Result<Takes> {
    let source = fetched_local_source(&tool.places, repo)?;
    let commit = crate::git::resolve(&source, git_ref)?;
    let lanes = crate::shots_config::lanes_at(&source, &commit)?;
    let base = crate::git::merge_base(&source, &commit)?;
    let base = (base != commit).then_some(base);
    let mut declared = ShotDeclarations::new(&source);
    let wanted = wanted(
        tool,
        repo,
        &lanes,
        (&source, &commit, base.as_deref()),
        asked,
        &mut declared,
    )?;
    let taking = Taking {
        tool,
        repo,
        source: source.clone(),
        fresh: asked.fresh,
        for_picture: asked.for_picture,
    };
    let mut outcomes = Vec::new();
    for (lane, prefixes) in wanted {
        outcomes.extend(taking.lane(lane, &prefixes, &commit, base.as_deref(), &mut declared)?);
    }
    Ok(Takes { commit, outcomes })
}

/// The prefixes <asked> selects, by their app, each declared at <commit>.
fn wanted(
    tool: &Tool,
    repo: &str,
    lanes: &[Lane],
    (source, commit, base): (&Path, &str, Option<&str>),
    asked: &Asked,
    declared: &mut ShotDeclarations<'_>,
) -> Result<BTreeMap<Lane, Vec<String>>> {
    let mut prefixes = asked.prefixes.clone();
    if let Some(app) = &asked.all {
        prefixes.push(format!("{app}."));
    }
    if asked.design {
        let Some(base) = base else {
            fail!("{commit} is on origin/main, so it changes no board: name the shots to take");
        };
        let changed = crate::git::paths_between(source, base, commit)?;
        let lists = crate::lists::store::lists_holding(&tool.places, repo)?;
        let picked = crate::shots_design::picked_in_apps(
            &lists,
            repo,
            &changed,
            lanes,
            (declared, commit),
            "builds shots take",
        )?;
        for line in &picked.left_out {
            note(format!("no shot to take for this: {line}"));
        }
        prefixes.extend(picked.shots.into_iter().map(|(_, prefix)| prefix));
    }
    if prefixes.is_empty() {
        fail!("no shots to take: name a prefix, --design or --all");
    }
    let mut wanted: BTreeMap<Lane, Vec<String>> = BTreeMap::new();
    for prefix in prefixes {
        let lane = crate::shots_config::lane_of(lanes, &prefix)?;
        crate::shots_declared::refuse_unselecting_prefix(source, commit, lane, &prefix)?;
        let of_lane = wanted.entry(lane).or_default();
        if !of_lane.contains(&prefix) {
            of_lane.push(prefix);
        }
    }
    Ok(wanted)
}

impl Taking<'_> {
    /// Takes <prefixes> of <lane> at <commit>, compared with <base>.
    fn lane(
        &self,
        lane: Lane,
        prefixes: &[String],
        commit: &str,
        base: Option<&str>,
        declared: &mut ShotDeclarations<'_>,
    ) -> Result<Vec<Outcome>> {
        let (host, environment) = self.drawing(lane, prefixes, base)?;
        let branch = self.tree_of(commit)?;
        let Some(taken) =
            self.capture(&branch.dir, lane, (&host, &environment), prefixes, false)?
        else {
            fail!(
                "{commit} does not build, so it has no {} shots",
                lane.word()
            );
        };
        // Held from the lookup of each of the merge base's runs until the
        // comparisons have read them, so no prune deletes one in between.
        let _reading = shots_cache::writing(&self.tool.places)?;
        let compared = match base {
            Some(base) => {
                Some(self.base_runs(lane, (&host, &environment), prefixes, base, declared)?)
            }
            None => None,
        };
        // One checker process for each prefix: each prefix is a run of its
        // own, cached under its own key with its own report and findings, and
        // a checker process writes one report.
        let mut outcomes = Vec::new();
        for prefix in prefixes {
            // A commit on origin/main compares with nothing.
            let compared_with = match &compared {
                Some(compared) => &compared.befores[prefix],
                None => &Before::Nothing,
            };
            let key = self.key(commit, lane, &environment, prefix);
            let run = self.compare(&branch.dir, &key, &taken, compared_with)?;
            outcomes.push(Outcome {
                prefix: prefix.clone(),
                passed: run.exit_code() == 0,
            });
        }
        Ok(outcomes)
    }

    /// The Mac that draws <lane>'s shots and its environment: the Mac of the
    /// environment a cached run of the merge base was made in, when there is
    /// one and some Mac has it, else this Mac.
    fn drawing(
        &self,
        lane: Lane,
        prefixes: &[String],
        base: Option<&str>,
    ) -> Result<(Host, String)> {
        let platform = lane.platform();
        let local = Host::local();
        let environment = crate::shots_environment::of(self.tool, &local, platform)?;
        let Some(base) = base else {
            return Ok((local, environment));
        };
        let places = &self.tool.places;
        let mut cached = None;
        for prefix in prefixes {
            cached = shots_cache::covering_run(
                places,
                self.repo,
                base,
                lane,
                prefix,
                versions(platform),
            )?;
            if cached.is_some() {
                break;
            }
        }
        match cached {
            Some(run) if run.key.environment != environment => {
                for host in crate::host::all(places)? {
                    if host.target.is_none() {
                        continue;
                    }
                    match crate::shots_environment::of(self.tool, &host, platform) {
                        Ok(drawn) if drawn == run.key.environment => {
                            return Ok((host, run.key.environment));
                        }
                        Ok(_) => {}
                        // A Mac that does not answer, or cannot draw the
                        // platform's shots, takes none of this run.
                        Err(error) => note(format!(
                            "builds could not read what {} draws shots in: {}",
                            host.name,
                            error.text()
                        )),
                    }
                }
                note(format!(
                    "no Mac draws in {}, the environment of the merge base's cached run, so builds takes the merge base again in {environment}",
                    run.key.environment
                ));
                Ok((local, environment))
            }
            _ => Ok((local, environment)),
        }
    }

    fn key(&self, commit: &str, lane: Lane, environment: &str, prefix: &str) -> Key {
        Key::new(
            self.repo,
            commit,
            lane,
            environment,
            prefix,
            versions(lane.platform()),
        )
    }

    /// What each of <prefixes> compares with: the run of <base>, which builds
    /// takes now when none is cached.
    fn base_runs(
        &self,
        lane: Lane,
        (host, environment): (&Host, &str),
        prefixes: &[String],
        base: &str,
        declared: &mut ShotDeclarations<'_>,
    ) -> Result<Compared> {
        let places = &self.tool.places;
        let program = this_program()?;
        // A merge base with no `.shots` declares no shot.
        let names = match crate::shots_config::text_at(&self.source, base)? {
            None => Default::default(),
            Some(_) => match declared.names(lane, base) {
                Some(names) => names,
                None => fail!(
                    "builds could not read the {} shots declared at {base}",
                    lane.word()
                ),
            },
        };
        let mut befores = BTreeMap::new();
        let mut missing = Vec::new();
        for prefix in prefixes {
            if !names.iter().any(|name| shots::selects(prefix, name)) {
                befores.insert(prefix.clone(), Before::Empty(base.to_string()));
                continue;
            }
            let key = self.key(base, lane, environment, prefix);
            match crate::shots_compare_again::lookup(places, &key, &program)? {
                Some(run) => {
                    befores.insert(prefix.clone(), Before::Run(run.findings_json()));
                }
                None => missing.push(prefix.clone()),
            }
        }
        if missing.is_empty() {
            return Ok(Compared { befores });
        }
        let tree = self.kept_tree("shots-base", base)?;
        let built = self.capture(&tree.dir, lane, (host, environment), &missing, true)?;
        // A run that compared no shot of a merge base that does not build
        // lists every scene the merge base declares as one it could not
        // render. builds caches no such run, since the merge base may build
        // the next time, and keeps it here while the branch compares with it.
        let built = match built {
            Some(taken) => Ok(taken),
            None => {
                note(format!(
                    "origin/main is broken for the {} shots: {base} does not build, so this take lists the findings of its scenes without failing on them",
                    lane.word()
                ));
                // In the run's temporary folder (run_tmp.rs), which lasts
                // as long as the command.
                Err(std::env::temp_dir().join(format!("shots-base-{}", lane.word())))
            }
        };
        for prefix in missing {
            let key = self.key(base, lane, environment, &prefix);
            let findings = match &built {
                Ok(taken) => self
                    .compare(&tree.dir, &key, taken, &Before::Base)?
                    .findings_json(),
                Err(broken) => {
                    let none = broken.join("none");
                    std::fs::create_dir_all(&none)
                        .context(|| format!("creating {}", none.display()))?;
                    let into = broken.join(&prefix);
                    self.check(&tree.dir, lane, &prefix, &none, &Before::Base, &into)?;
                    into.join("report").join(crate::shot_causes::FILE)
                }
            };
            befores.insert(prefix, Before::Run(findings));
        }
        Ok(Compared { befores })
    }

    /// The checkout that holds <commit>'s files: the one the command runs in
    /// when it has them checked out clean, else the worktree builds keeps.
    fn tree_of(&self, commit: &str) -> Result<Tree> {
        if let Some(here) = Checkout::at(&self.tool.dir)?
            && here.repo() == self.repo
            && crate::git::resolve(&here.top, "HEAD")? == commit
            && crate::git::text(&here.top, &["status", "--porcelain"])?.is_empty()
        {
            return Ok(Tree {
                dir: here.top,
                _lock: None,
            });
        }
        self.kept_tree("shots-ref", commit)
    }

    /// The worktree <name> that builds keeps for the repo, detached at
    /// <commit> and locked while the take uses it.
    fn kept_tree(&self, name: &str, commit: &str) -> Result<Tree> {
        let Some(checkout) = Checkout::at(&self.source)? else {
            fail!("git finds no checkout at {}", self.source.display());
        };
        let Some(folder) = crate::checkout::worktrees_folder(&checkout.main) else {
            fail!(
                "{} has no folder for worktrees beside it",
                checkout.main.display()
            );
        };
        std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
        let lock_path = folder.join(format!(".{name}.lock"));
        let lock = crate::flock::open_creating(&lock_path)?;
        crate::flock::lock(&lock, libc::LOCK_EX, &lock_path)?;
        let dir = folder.join(name);
        if dir.is_dir() {
            crate::git::text(&dir, &["checkout", "-q", "-f", "--detach", commit])?;
            crate::git::text(&dir, &["clean", "-q", "-f", "-d"])?;
        } else {
            let at = dir.display().to_string();
            crate::git::text(
                &checkout.main,
                &["worktree", "add", "-q", "--detach", &at, commit],
            )?;
        }
        Ok(Tree {
            dir,
            _lock: Some(lock),
        })
    }

    /// Runs <lane>'s shots test in <dir> for <prefixes> and returns the folder
    /// of the shots it wrote; None when the commit there does not build.
    fn capture(
        &self,
        dir: &Path,
        lane: Lane,
        (host, environment): (&Host, &str),
        prefixes: &[String],
        base: bool,
    ) -> Result<Option<PathBuf>> {
        let sizes = self.board_sizes(dir, lane, prefixes, base)?;
        let target = self.target(dir, lane)?;
        let Some(target) = target else {
            if base {
                return Ok(None);
            }
            fail!(
                "the repo tags no target shots-{}: it has no test that takes the {} shots",
                lane.platform().word(),
                lane.word()
            );
        };
        let mut args = vec![
            target.clone(),
            format!("--test_env={SELECT}={}", prefixes.join(":")),
            format!("--test_env={BOARD_SIZES}={sizes}"),
            format!("--test_env={ENVIRONMENT}={environment}"),
            format!("--//bazel:shots_host={}", host.name),
            r"--remote_download_regex=.*/test\.outputs/.*".to_string(),
            "--nozip_undeclared_test_outputs".to_string(),
        ];
        if lane.platform() == Platform::Mac {
            args.push(format!("--test_env={WINDOWS}=1"));
        }
        if self.fresh {
            args.push("--nocache_test_results".to_string());
        }
        let invocation = self.invocation(dir, Verb::Test, args)?;
        let (code, folders) = crate::bazel::test(&invocation)?;
        match code {
            BUILD_FAILED => Ok(None),
            0 | TESTS_FAILED => {
                let Some(folders) = folders else {
                    fail!("Bazel wrote no event file for the test of {target}");
                };
                let Some((_, folder)) = folders.iter().find(|(label, _)| *label == target) else {
                    fail!(
                        "Bazel ran no test of {target}, so it took no {} shots",
                        lane.word()
                    );
                };
                let taken = self.output_path(dir)?.join(folder).join("test.outputs");
                if !taken.is_dir() {
                    fail!("{target} wrote no shots: {} is missing", taken.display());
                }
                Ok(Some(taken))
            }
            code => fail!("Bazel exited {code} and took no {} shots", lane.word()),
        }
    }

    /// Where Bazel keeps the outputs of the checkout at <dir>.
    fn output_path(&self, dir: &Path) -> Result<PathBuf> {
        let invocation = self.invocation(dir, Verb::Info, vec!["output_path".to_string()])?;
        let (code, kept) = crate::bazel::output(&invocation)?;
        if code != 0 {
            fail!(
                "Bazel could not say where its outputs are:\n{}",
                kept.stderr.trim()
            );
        }
        Ok(PathBuf::from(kept.stdout.trim()))
    }

    fn invocation(&self, dir: &Path, verb: Verb, args: Vec<String>) -> Result<Invocation> {
        let checkout = Checkout::at_keeping_env(dir)?;
        Ok(Invocation {
            checkout: dir.to_path_buf(),
            verb,
            args,
            priority: crate::reservations::priority_of(&self.tool.places, checkout.as_ref())?,
            queue: Queue::InTurn,
            download: Download::Reports,
            project: None,
        })
    }

    /// The label of the target that takes <lane>'s shots in <dir>, when the
    /// repo tags one.
    fn target(&self, dir: &Path, lane: Lane) -> Result<Option<String>> {
        let tag = format!("shots-{}", lane.platform().word());
        // `tests` leaves out the bundle targets a test's macro tags alike.
        let query = format!(r#"tests(attr(tags, "[\[ ]{tag}[,\]]", //...))"#);
        let invocation = self.invocation(dir, Verb::Query, vec![query])?;
        let (code, kept) = crate::bazel::output(&invocation)?;
        if code != 0 {
            fail!(
                "Bazel could not look for the {tag} target:\n{}",
                kept.stderr.trim()
            );
        }
        let found: Vec<&str> = kept
            .stdout
            .lines()
            .filter(|line| !line.is_empty())
            .collect();
        match found[..] {
            [] => Ok(None),
            [one] => Ok(Some(one.to_string())),
            _ => fail!(
                "several targets are tagged {tag} ({}); one test takes a platform's shots",
                found.join(", ")
            ),
        }
    }

    /// The board sizes of the scenes <prefixes> select, as the checker of the
    /// commit checked out at <dir> measures them.
    fn board_sizes(
        &self,
        dir: &Path,
        lane: Lane,
        prefixes: &[String],
        base: bool,
    ) -> Result<String> {
        let mut command = checker(dir)?;
        command.arg("board-sizes");
        select(&mut command, lane, prefixes, base);
        let output = command
            .stderr(crate::output::inherit())
            .output()
            .context(|| "measuring the boards".to_string())?;
        if !output.status.success() {
            fail!("builds could not measure the boards of the scenes to take");
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Runs the checker in <dir> over the shots of <prefix> in <taken>,
    /// writing its report into <into>, and returns its exit status and what
    /// it printed.
    fn check(
        &self,
        dir: &Path,
        lane: Lane,
        prefix: &str,
        taken: &Path,
        before: &Before,
        into: &Path,
    ) -> Result<(i32, String)> {
        let mut command = checker(dir)?;
        command.arg("run");
        let base = matches!(before, Before::Base);
        select(
            &mut command,
            lane,
            std::slice::from_ref(&prefix.to_string()),
            base,
        );
        command
            .arg("--pictures")
            .arg(shots_cache::pictures(&self.tool.places, self.repo))
            .arg("--taken")
            .arg(taken)
            .arg("--into")
            .arg(into);
        match before {
            Before::Run(findings) => {
                command.arg("--before").arg(findings);
            }
            Before::Empty(commit) => {
                command.args(["--empty-before", commit]);
            }
            Before::Base | Before::Nothing => {}
        }
        let output = command
            .output()
            .context(|| "running the shots checker".to_string())?;
        let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
        said.push_str(&String::from_utf8_lossy(&output.stderr));
        if !into.join("report").join(crate::shot_causes::FILE).is_file() {
            fail!("the shots checker compared nothing of {prefix}:\n{said}");
        }
        Ok((crate::fail::exit_code(output.status), said))
    }

    /// Compares the shots of <key>'s prefix in <taken> and caches the run
    /// under <key>, printing what the checker said of a branch's run.
    fn compare(&self, dir: &Path, key: &Key, taken: &Path, before: &Before) -> Result<Cached> {
        let places = &self.tool.places;
        let staging = shots_cache::stage(places, key)?;
        let into = staging.scratch();
        let (code, said) = self.check(dir, key.lane, &key.prefix, taken, before, &into)?;
        std::fs::rename(into.join("report"), staging.report())
            .context(|| format!("moving the report of {}", key.prefix))?;
        std::fs::remove_dir_all(&into).context(|| format!("deleting {}", into.display()))?;
        match before {
            Before::Base => {}
            _ if self.for_picture => note(said.trim_end()),
            _ => crate::output::answer_line(said.trim_end()),
        }
        staging.finish(i64::from(code), &said)
    }
}

/// This program, which runs the checker.
fn this_program() -> Result<PathBuf> {
    std::env::current_exe().context(|| "finding this program".to_string())
}

/// `builds shots` in <dir>, for a checker command.
fn checker(dir: &Path) -> Result<Command> {
    let mut command = Command::new(this_program()?);
    command.arg("shots").current_dir(dir);
    Ok(command)
}

/// Adds to <command> the selection of <prefixes> of <lane>.
fn select(command: &mut Command, lane: Lane, prefixes: &[String], base: bool) {
    command.args(["--app", lane.word()]);
    for prefix in prefixes {
        command.args(["--select", prefix]);
    }
    if lane.platform() == Platform::Mac {
        command.arg("--windows");
    }
    if base {
        command.arg("--base");
    }
}

/// `builds shots take`, given the arguments after `take`.
pub fn cmd(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let usage = || crate::command::Command::Shots(crate::command::shots::Take).usage_text();
    let Some(([repo, git_ref], prefixes)) = args.positional().split_first_chunk::<2>() else {
        fail!("{}", usage());
    };
    if let Some(prefix) = args.value("drop")? {
        if !prefixes.is_empty() {
            fail!("{}", usage());
        }
        return crate::shots_drop::drop(tool, args, (repo, git_ref), prefix);
    }
    let asked = Asked {
        prefixes: prefixes.to_vec(),
        design: args.switch("design"),
        all: args.value("all")?.map(str::to_string),
        fresh: args.switch("fresh"),
        for_picture: false,
    };
    let store = Store::of_repo(&tool.places, repo, args, &tool.dir)?;
    let stamp = Stamp::resolve(tool.now, args, &tool.dir)?;
    let done = take(tool, repo, git_ref, &asked)?;
    store.write(&stamp, &format!("take shots of {git_ref}"), |db| {
        for outcome in &done.outcomes {
            let take = Take {
                branch: git_ref.to_string(),
                commit: done.commit.clone(),
                prefix: outcome.prefix.clone(),
                passed: outcome.passed,
            };
            crate::shots_records::record_take(db, repo, &take, &stamp)?;
        }
        Ok(())
    })?;
    let failed: Vec<&str> = done
        .outcomes
        .iter()
        .filter(|outcome| !outcome.passed)
        .map(|outcome| outcome.prefix.as_str())
        .collect();
    if failed.is_empty() {
        note(format!(
            "the shots of {} passed at {}",
            crate::text::counted(done.outcomes.len(), "prefix", "prefixes"),
            crate::git::short(&done.commit)
        ));
        return Ok(());
    }
    note(format!(
        "the shots failed at {}: {}",
        crate::git::short(&done.commit),
        failed.join(", ")
    ));
    Err(Fail::Exit(1))
}

#[cfg(test)]
#[path = "shots_take_tests.rs"]
mod tests;
