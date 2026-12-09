//! The shots runs the dashboard starts: one `builds app-build <repo>
//! <commit> --shots <prefix>` for each lane of a component whose shots of a
//! commit the component page shows and builds has none cached of
//! (component_shots.rs). Each runs as a child exactly as the person would
//! type it, so it joins a host's token pool like any other app build.
//!
//! Each run is kept by its repo, lane and prefix, in memory and in two files
//! under `<daemon dir>/runs/`: `<repo>.shots.<prefix>json` (who started it,
//! which process, how it ended) and `<repo>.shots.<prefix>log` (everything
//! the build printed). A lane keeps the ended shots runs of one prefix at a
//! time: a new shots run in the lane deletes the ended runs of its other
//! prefixes, whose findings the shots cache holds when they took any. The
//! child writes the log itself, not through the daemon, so a daemon that goes
//! away neither breaks the build's output nor stops it. The volume has no
//! file events, so a kqueue watch on each run's log file tells the page when
//! the log is written.
//!
//! A daemon that starts finds the record of a run it did not see end. What
//! the record says then is read from the process, never written: the build is
//! still running (`Detached`: its output is still read, how it ends can't be
//! seen) or is gone without an exit status anyone saw (`Lost`). A prefix with
//! a `Detached` run takes no second start, as with a run the daemon holds.

use std::collections::HashMap;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::model::now_seconds;
use super::vnode::Watch;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::places::Places;
use crate::process::Detached;
use crate::run_end::RunEnd;

/// The most of a run's output the page gets: its end.
const TAIL: u64 = 32 * 1024;

/// How a run ended: its exit code, or the signal that stopped it, and which
/// of passed, failed and stopped that makes it (run_end.rs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Ended {
    at: i64,
    code: Option<i32>,
    signal: Option<i32>,
    outcome: RunEnd,
}

/// What is written to `<repo>.shots.<prefix>json`.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Record {
    repo: String,
    lane: String,
    /// The commit the run takes the shots of.
    commit: String,
    pid: i32,
    started_at: i64,
    ended: Option<Ended>,
    /// The shot-name prefix of the run.
    shots: String,
}

/// Which run a run is: its repo, lane and shot-name prefix.
type RunKey = (String, Lane, String);

struct Run {
    record: Record,
    /// This daemon started it and waits for its end.
    owned: bool,
    /// The volume has no file events, so a kqueue watch on the log file
    /// (vnode.rs) says when the run's log is written.
    log: LogWatch,
}

/// What follows a run's log.
enum LogWatch {
    /// Tells the page each time the log is written, until it is dropped.
    Watching(#[allow(dead_code)] Watch),
    /// The log can't be watched, which the page says: until the run ends, its
    /// output shows what it was when the page read it.
    Failed(String),
    /// Nothing follows the log: the run ended, or it is not one this daemon
    /// reads the output of.
    Done,
}

/// Where a run is, as the page shows it.
#[derive(Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Running,
    Succeeded,
    Failed,
    /// A stop signal ended it.
    Stopped,
    /// Started before the daemon did, and still running.
    Detached,
    /// Started before the daemon did, and gone with no exit status seen.
    Lost,
}

#[derive(Serialize, serde::Deserialize, Debug)]
pub struct RunPage {
    pub lane: String,
    /// The commit the run takes the shots of.
    #[serde(rename = "ref")]
    pub commit: String,
    pub phase: Phase,
    pub pid: i32,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    /// The end of what the build printed (stdout and stderr together).
    pub output: String,
    /// The output starts before this: the page shows only its end.
    pub output_cut: bool,
    /// Why the output of a run that has not ended no longer updates.
    pub output_stale: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// The request names something that isn't there or isn't allowed.
    Invalid(String),
    /// A run of the same prefix runs.
    Busy(String),
    /// The build could not be started or recorded.
    Failed(String),
}

impl StartError {
    pub fn message(&self) -> &str {
        match self {
            StartError::Invalid(m) | StartError::Busy(m) | StartError::Failed(m) => m,
        }
    }
}

pub struct Runs {
    places: Places,
    dir: PathBuf,
    /// The program that runs `app-build`, and the arguments before it:
    /// this binary's path.
    program: Vec<String>,
    state: Mutex<HashMap<RunKey, Run>>,
    listener: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

/// Is <pid> a running `builds app-build`? A process alive under that pid
/// could be another that took the number.
fn runs_app_build(pid: i32) -> bool {
    crate::procs::runs(pid)
        && crate::procs::args(pid).is_some_and(|args| args.iter().any(|a| a == "app-build"))
}

impl Run {
    fn busy(&self) -> bool {
        self.record.ended.is_none() && (self.owned || runs_app_build(self.record.pid))
    }

    fn phase(&self) -> Phase {
        match (&self.record.ended, self.owned) {
            (Some(ended), _) => match ended.outcome {
                RunEnd::Passed => Phase::Succeeded,
                RunEnd::Failed => Phase::Failed,
                RunEnd::Stopped => Phase::Stopped,
            },
            (None, true) => Phase::Running,
            (None, false) if runs_app_build(self.record.pid) => Phase::Detached,
            (None, false) => Phase::Lost,
        }
    }
}

/// The name of the files of <repo>'s shots run of <prefix>, before their
/// extension: `<repo>.shots.<prefix>` without the prefix's last dot.
fn file_stem(repo: &str, prefix: &str) -> String {
    format!("{repo}.shots.{}", prefix.trim_end_matches('.'))
}

fn record_file(dir: &Path, repo: &str, prefix: &str) -> PathBuf {
    dir.join(format!("{}.json", file_stem(repo, prefix)))
}

fn log_file(dir: &Path, repo: &str, prefix: &str) -> PathBuf {
    dir.join(format!("{}.log", file_stem(repo, prefix)))
}

/// Writes the record whole or not at all.
fn write_record(dir: &Path, record: &Record) -> Result<()> {
    let stem = file_stem(&record.repo, &record.shots);
    let file = dir.join(format!("{stem}.json"));
    let staged = dir.join(format!(".{stem}.tmp"));
    std::fs::write(
        &staged,
        serde_json::to_vec(record).expect("a record serializes"),
    )
    .context(|| format!("writing {}", staged.display()))?;
    std::fs::rename(&staged, &file).context(|| format!("writing {}", file.display()))
}

fn plain_name(repo: &str) -> bool {
    !repo.is_empty() && repo != "." && repo != ".." && !repo.contains(['/', '\0'])
}

impl Runs {
    /// Reads the records left by earlier daemons. <program> is what runs
    /// `app-build` (this binary).
    pub fn start(places: Places, program: Vec<String>) -> Result<Arc<Runs>> {
        let dir = places.daemon_dir().join("runs");
        std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
        let mut state = HashMap::new();
        for entry in std::fs::read_dir(&dir).context(|| format!("listing {}", dir.display()))? {
            let path = entry
                .context(|| format!("listing {}", dir.display()))?
                .path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let text = std::fs::read(&path).context(|| format!("reading {}", path.display()))?;
            let record: Record = serde_json::from_slice(&text)
                .context(|| format!("{} is not a run record", path.display()))?;
            let lane = crate::repo_lanes::parse(&places, &record.repo, &record.lane)?;
            state.insert(
                (record.repo.clone(), lane, record.shots.clone()),
                Run {
                    record,
                    owned: false,
                    log: LogWatch::Done,
                },
            );
        }
        let runs = Arc::new(Runs {
            places,
            dir: dir.clone(),
            program,
            state: Mutex::new(state),
            listener: Mutex::new(None),
        });
        {
            let mut state = runs.state.lock().expect("no panic holding it");
            for ((repo, _, shots), run) in state.iter_mut() {
                if run.busy() {
                    run.log = runs.watch_log(repo, shots);
                }
            }
        }
        Ok(runs)
    }

    /// A watch that calls the listener each time the log of <repo>'s shots
    /// run of <prefix> is written, or why the log can't be watched.
    fn watch_log(self: &Arc<Self>, repo: &str, prefix: &str) -> LogWatch {
        let log = log_file(&self.dir, repo, prefix);
        let weak = Arc::downgrade(self);
        match Watch::start(&log, move || {
            if let Some(runs) = weak.upgrade() {
                runs.notify();
            }
        }) {
            Ok(watch) => LogWatch::Watching(watch),
            Err(error) => {
                let why = format!("watching {}: {error}", log.display());
                crate::output::note(&why);
                LogWatch::Failed(why)
            }
        }
    }

    /// Calls <listener> when a run starts, prints or ends.
    pub fn listen(&self, listener: Box<dyn Fn() + Send + Sync>) {
        *self.listener.lock().expect("no panic holding it") = Some(listener);
    }

    fn notify(&self) {
        if let Some(listener) = &*self.listener.lock().expect("no panic holding it") {
            listener();
        }
    }

    /// Starts `app-build <repo> <commit> --shots <prefix> --project
    /// <project>`, which takes the shots of <commit> whose names start with
    /// <prefix> on <lane> and records the run in <project>'s store, unless a
    /// shots run of that prefix is running; deletes the ended shots runs of
    /// the lane's other prefixes. One call starts at most one run. The
    /// component page is the one caller: its route checked that <commit> is a
    /// full commit id, and `ComponentKey::prefix` built <prefix> from a
    /// component's name (component_shots.rs).
    pub fn start_shots(
        self: &Arc<Self>,
        (repo, project): (&str, &str),
        lane: Lane,
        commit: &str,
        prefix: &str,
    ) -> std::result::Result<(), StartError> {
        if !plain_name(repo) {
            return Err(StartError::Invalid(format!("{repo:?} is not a repo name")));
        }
        let key = (repo.to_string(), lane, prefix.to_string());
        let mut state = self.state.lock().expect("no panic holding it");
        if let Some(run) = state.get(&key)
            && run.busy()
        {
            return Err(StartError::Busy(format!(
                "builds is already taking the shots of {prefix} of {repo}"
            )));
        }
        let ended: Vec<RunKey> = state
            .iter()
            .filter(|((own_repo, own_lane, shots), run)| {
                own_repo == repo && *own_lane == lane && shots != prefix && !run.busy()
            })
            .map(|(key, _)| key.clone())
            .collect();
        for (_, _, shots) in &ended {
            for file in [
                record_file(&self.dir, repo, shots),
                log_file(&self.dir, repo, shots),
            ] {
                if let Err(error) = std::fs::remove_file(&file)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(StartError::Failed(format!(
                        "deleting {}: {error}",
                        file.display()
                    )));
                }
            }
        }
        for key in &ended {
            state.remove(key);
        }
        let run = self
            .spawn((repo, project), lane, commit, prefix)
            .map_err(|error| StartError::Failed(error.text()))?;
        state.insert(key, run);
        drop(state);
        self.notify();
        Ok(())
    }

    /// Starts `app-build <repo> <commit> --shots <prefix> --project
    /// <project>` on <lane>.
    fn spawn(
        self: &Arc<Self>,
        (repo, project): (&str, &str),
        lane: Lane,
        commit: &str,
        prefix: &str,
    ) -> Result<Run> {
        let log_path = log_file(&self.dir, repo, prefix);
        let log = std::fs::File::create(&log_path)
            .context(|| format!("creating {}", log_path.display()))?;
        let errors = log
            .try_clone()
            .context(|| format!("opening {}", log_path.display()))?;
        let mut command = Command::new(&self.program[0]);
        command
            .args(&self.program[1..])
            .arg("app-build")
            .arg(repo)
            .arg(commit)
            .arg("--shots")
            .arg(prefix)
            .arg(crate::project_flag::PROJECT)
            .arg(project)
            .arg("--person");
        command.stdin(Stdio::null()).stdout(log).stderr(errors);
        // Detached: a dashboard that restarts leaves the build running.
        let purpose = format!(
            "take the shots of {prefix} of {repo}'s {} app for the dashboard",
            lane.word()
        );
        let mut child = Detached::start(&self.places.root, &mut command, &purpose)?;
        let record = Record {
            repo: repo.to_string(),
            lane: lane.word().to_string(),
            commit: commit.to_string(),
            pid: child.id() as i32,
            started_at: now_seconds(),
            ended: None,
            shots: prefix.to_string(),
        };
        if let Err(error) = write_record(&self.dir, &record) {
            // A build nothing records can't be shown: stop it before it runs.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let runs = self.clone();
        let waiting = record.clone();
        std::thread::Builder::new()
            .name(format!("builds-run-{repo}-{}", lane.word()))
            .spawn(move || {
                let status = child.wait();
                runs.ended(&waiting, lane, status);
            })
            .context(|| "starting a thread".to_string())?;
        Ok(Run {
            log: self.watch_log(repo, prefix),
            record,
            owned: true,
        })
    }

    /// The child of <started> exited, or could not be waited for.
    fn ended(&self, started: &Record, lane: Lane, status: std::io::Result<ExitStatus>) {
        let ended = match status {
            Ok(status) => Ended {
                at: now_seconds(),
                code: status.code(),
                signal: status.signal(),
                outcome: RunEnd::of_code(crate::fail::exit_code(status)),
            },
            Err(error) => {
                crate::output::note(format!(
                    "waiting for the shots run of {} of {}: {error}",
                    started.shots, started.repo
                ));
                Ended {
                    at: now_seconds(),
                    code: None,
                    signal: None,
                    outcome: RunEnd::Failed,
                }
            }
        };
        {
            let mut state = self.state.lock().expect("no panic holding it");
            if let Some(run) = state.get_mut(&(started.repo.clone(), lane, started.shots.clone()))
                && run.record.pid == started.pid
            {
                run.record.ended = Some(ended);
                run.log = LogWatch::Done;
                // The run shows as ended here either way; a record that
                // can't be written is said, and a restart then shows this
                // run as one whose end wasn't seen.
                if let Err(error) = write_record(&self.dir, &run.record) {
                    crate::output::note(error.text());
                }
            }
        }
        self.notify();
    }

    /// The shots run of <prefix> on <repo>'s <lane>, if the lane keeps one.
    pub fn shots_page(&self, repo: &str, lane: Lane, prefix: &str) -> Option<RunPage> {
        let state = self.state.lock().expect("no panic holding it");
        let run = state.get(&(repo.to_string(), lane, prefix.to_string()))?;
        Some(self.page_of(run, lane))
    }

    /// <run> of <lane> as the page shows it.
    fn page_of(&self, run: &Run, lane: Lane) -> RunPage {
        let record = &run.record;
        let (output, output_cut) = tail(&log_file(&self.dir, &record.repo, &record.shots));
        let ended = record.ended.as_ref();
        RunPage {
            lane: lane.word().to_string(),
            commit: record.commit.clone(),
            phase: run.phase(),
            pid: record.pid,
            started_at: record.started_at,
            ended_at: ended.map(|e| e.at),
            exit_code: ended.and_then(|e| e.code),
            signal: ended.and_then(|e| e.signal),
            output,
            output_cut,
            output_stale: match &run.log {
                LogWatch::Failed(why) => Some(why.clone()),
                LogWatch::Watching(_) | LogWatch::Done => None,
            },
        }
    }
}

impl Runs {
    /// Kills, by pid, each run this daemon started that has not ended. A
    /// test calls it as it ends, so a build waiting on a file in the test's
    /// scratch folder does not outlive the folder.
    #[cfg(test)]
    pub fn kill_started(&self) {
        let state = self.state.lock().expect("no panic holding it");
        for run in state.values() {
            if run.owned && run.record.ended.is_none() {
                unsafe { libc::kill(run.record.pid, libc::SIGKILL) };
            }
        }
    }
}

/// The end of the log at <path>, and whether more came before it. A log that
/// can't be read is said in its place.
fn tail(path: &Path) -> (String, bool) {
    crate::text::file_end(path, TAIL)
        .unwrap_or_else(|error| (format!("reading {}: {error}", path.display()), false))
}

#[cfg(test)]
#[path = "runs_tests.rs"]
mod tests;
