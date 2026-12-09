//! One app's build of an app build, as a job of the Mac it runs on: the tree
//! it runs in there, when it started, who it is for, and what it asks of the
//! Mac. Each step asks the Mac's record for its cores and the things it uses
//! (reservations.rs), and its processes take their cores from the Mac's token
//! pool as the job `<repo>'s <tree>, step <step>` (token_pool.rs), which the
//! dashboard's jobs table shows.
//!
//! The job keeps a record of what it does while it runs (app_jobs.rs).
//!
//! The tree is the worktree the build was asked from when it is on this Mac
//! at the commit, or a job worktree of that checkout (remote.rs
//! `pinned_name`): `remote-<name>` on this Mac, or `<host>:remote-<name>` on
//! another Mac (app_site.rs).

use std::fs::File;
use std::sync::Mutex;

use crate::app_place::{Hosts, StepAsk, Takes, job_what};
use crate::fail;
use crate::fail::Result;
use crate::host::{self, Host, Ssh};
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;

/// One app's build in one tree on one Mac.
pub struct AppJob {
    /// The shared hold on the tree's build guard (`units::hold_guard_of`),
    /// declared first so it drops first: no deletion of the tree's build
    /// files may start while the build uses them. None for a tree on another
    /// Mac, and while the tree here has no build root; `make_room` takes it
    /// once a step of the build made the root.
    guard: Mutex<Option<File>>,
    places: Places,
    ssh: Ssh,
    repo: String,
    lane: Lane,
    /// The Mac the tree is on.
    host: Host,
    /// The tree's folder name on its Mac.
    name: String,
    /// The tree as messages and the jobs table name it: its folder name, after
    /// `<host>:` on another Mac.
    pub tree: String,
    takes: Takes,
    /// When the build started, seconds since 1970, by which the steps of the
    /// build that started first get their cores first.
    pub joined_at: i64,
    /// The worktree the build is for; None when it runs in none.
    pub worktree: Option<String>,
    /// Whether this build is the person's (`--person`, `build-app`): its
    /// steps stand first in line and run while builds is paused.
    pub person: bool,
    /// Whether one of the build's steps runs Gradle (app_jobs.rs
    /// `Running::gradle`).
    gradle: bool,
    record: crate::app_jobs::Recorded,
}

/// What an `AppJob` is for: the repo and app, the Mac and tree, and the
/// build's start and caller.
pub struct For<'a> {
    pub repo: &'a str,
    pub lane: Lane,
    pub host: Host,
    /// The tree's folder name on its Mac.
    pub name: &'a str,
    pub joined_at: i64,
    pub worktree: Option<String>,
    pub person: bool,
    /// Whether one of the build's steps runs Gradle.
    pub gradle: bool,
}

/// The name of the tree in the folder <folder> on <host>, as an app build's
/// run records it: the folder's name for a tree on this Mac, and
/// `<host>:<folder>` for one on another Mac.
pub fn tree_name(host: &Host, folder: &str) -> String {
    match &host.target {
        None => folder.to_string(),
        Some(_) => format!("{}:{folder}", host.name),
    }
}

impl AppJob {
    /// The job <of> says, which writes its record (app_jobs.rs).
    pub fn new(places: &Places, ssh: &Ssh, of: For, takes: Takes) -> Result<AppJob> {
        let tree = tree_name(&of.host, of.name);
        let record = crate::app_jobs::Recorded::start(
            places,
            crate::app_jobs::Running {
                pid: std::process::id() as i32,
                repo: of.repo.to_string(),
                lane: of.lane,
                host: of.host.name.clone(),
                tree: tree.clone(),
                worktree: of.worktree.clone(),
                gradle: of.gradle,
                step: None,
            },
        )?;
        Ok(AppJob {
            guard: Mutex::new(None),
            places: places.clone(),
            ssh: ssh.clone(),
            repo: of.repo.to_string(),
            lane: of.lane,
            host: of.host,
            name: of.name.to_string(),
            tree,
            takes,
            joined_at: of.joined_at,
            worktree: of.worktree,
            person: of.person,
            gradle: of.gradle,
            record,
        })
    }

    /// The job of this build in the tree <name> on the same Mac, which runs
    /// the merge base's shots when the build's own tree is the worktree the
    /// build was asked from, which builds never switches (app_site.rs).
    pub fn in_tree(&self, name: &str) -> Result<AppJob> {
        AppJob::new(
            &self.places,
            &self.ssh,
            For {
                repo: &self.repo,
                lane: self.lane,
                host: self.host.clone(),
                name,
                joined_at: self.joined_at,
                worktree: self.worktree.clone(),
                person: self.person,
                gradle: self.gradle,
            },
            self.takes.clone(),
        )
    }

    /// Records <step> as the step this build runs from now on.
    pub fn runs(&self, step: &str) -> Result<()> {
        self.record.step(Some(crate::app_jobs::RunningStep {
            name: step.to_string(),
            started_at: crate::app_timing::now(),
            waits: None,
        }))
    }

    /// Records that a host holds <step> before it starts, with <holds>, what
    /// holds it and when the hold began; for None, that the hold is over and
    /// the build runs no step until `runs` names the next.
    pub fn holds(
        &self,
        step: &str,
        holds: Option<crate::host_hold::Hold<crate::host_display::Wait>>,
    ) -> Result<()> {
        self.record
            .step(holds.map(|hold| crate::app_jobs::RunningStep {
                name: step.to_string(),
                started_at: hold.since,
                waits: Some(hold.what),
            }))
    }

    /// Makes room in the tree's build folders for this build, by the caps of
    /// the `.build-dirs` of the commit the tree now holds (units/room.rs): on
    /// this Mac under this build's shared hold on its guard, and on another
    /// Mac with `builds units room` there. A tree here with no build root has
    /// no folders to make room in; once one of the build's steps made the
    /// root, the build takes its guard here.
    pub fn make_room(&self) -> Result<()> {
        let said = match &self.host.target {
            Some(_) => {
                let words = format!(
                    "units room {} {}",
                    host::sh_quote(&self.repo),
                    host::sh_quote(&self.name)
                );
                match crate::host_setup::ask_builds_there(
                    &self.places,
                    &self.ssh,
                    &self.host,
                    &words,
                    "making room in the tree's build folders",
                )? {
                    Ok(said) => said.lines().map(str::to_string).collect(),
                    Err(said) => fail!(
                        "host {} could not make room in {}'s build folders: {said}",
                        self.host.name,
                        self.name
                    ),
                }
            }
            None => {
                let mut guard = self
                    .guard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.is_none() {
                    *guard = crate::units::hold_guard_of(&self.places, &self.repo, &self.name)?;
                }
                match &*guard {
                    Some(_) => {
                        crate::units::room::make_room_holding(&self.places, &self.repo, &self.name)?
                    }
                    None => Vec::new(),
                }
            }
        };
        for line in said.iter().filter(|line| !line.is_empty()) {
            note(line.strip_prefix("builds: ").unwrap_or(line));
        }
        Ok(())
    }

    /// Waits, for an app that opens windows, while the display of the
    /// build's Mac gives a reason it cannot show the windows of <step>
    /// (host_display.rs). Ends with `Leaves` when another Mac can run the
    /// step now (`Hosts::host_to_leave_for`). Fails when an install that changes
    /// the format waits for the app builds (install_gate.rs
    /// `waits_for_app_builds`): the hold waits for a person, and the install
    /// must not wait for one, so the build ends. The step then asks for the
    /// window lock with the rest of what it needs (`take`).
    pub fn hold_display(&self, step: &str) -> Result<crate::host_display::Outcome> {
        if !crate::app_platform::of(self.lane).opens_windows() {
            return Ok(crate::host_display::Outcome::Shows);
        }
        let host = &self.host;
        // A step that runs here is a step that opens windows, and this Mac
        // always draws window scenes.
        let windows = crate::host_display::Windows {
            draws: self.takes.windows.draws && host.target.is_some(),
            drives_ui: true,
        };
        let held = crate::host_dialog::HeldBuild {
            host: host.name.clone(),
            repo: self.repo.clone(),
            lane: self.lane.word().to_string(),
            tree: self.tree.clone(),
            step: step.to_string(),
            worktree: self.worktree.clone(),
        };
        let said = std::cell::RefCell::new(Vec::<String>::new());
        let hosts =
            std::cell::RefCell::new(Hosts::new(&self.places, &self.ssh, self.lane, &self.takes));
        let ended = crate::host_display::hold(
            &self.ssh,
            host,
            windows,
            &|| {
                // A wake that comes after this finds the install waiting at the
                // next reading, since the install says it waits before it
                // wakes.
                crate::group_run::clear_install_wake();
                if crate::install_gate::waits_for_app_builds(&self.places)
                    .map_err(|error| error.text())?
                {
                    return Err(self.yielding_words(&host.name));
                }
                let (other, unanswered) = hosts.borrow_mut().host_to_leave_for(&host.name)?;
                // The hold asks every minute, and each host that gives no
                // answer is said once.
                for line in unanswered {
                    if !said.borrow().contains(&line) {
                        note(format!("{line} cannot take this build's window steps"));
                        said.borrow_mut().push(line);
                    }
                }
                Ok(other.map(|other| leaving_words(&host.name, &other)))
            },
            &|reasons| {
                crate::host_dialog::reconcile(
                    &self.places,
                    &crate::lists::store::load_all(&self.places)
                        .map_err(crate::fail::Fail::Message)?,
                    &[crate::host_dialog::Observation::of(&host.name, reasons)],
                    crate::host_dialog::Held::Own(&held),
                    crate::app_timing::now(),
                    &|notice| crate::host_dialog::post(self.ssh.system(), notice),
                )
            },
            &|holds| self.holds(step, holds),
        );
        // A build that leaves the host, or ends, no longer waits on its
        // dialog.
        if matches!(ended, Ok(crate::host_display::Outcome::Shows)) {
            return ended;
        }
        let released = crate::host_dialog::release(&self.places, &held, crate::app_timing::now());
        crate::fail::with_cleanup(ended, released)
    }

    /// Why this build, held on <host>, ends for an install that waits for
    /// the app builds.
    fn yielding_words(&self, host: &str) -> String {
        format!(
            "builds install waits for every app build of the earlier builds to end before it moves the stores or the stored state, and this build waits for {} to show windows, which only a person can fix, so it ends and leaves {}. Run `builds app-build` again once the host shows windows, or once the install ends, which runs the installed builds",
            host::place(host),
            self.tree
        )
    }

    /// Asks the record of the build's Mac for the things <ask>'s step uses,
    /// and waits in line until the Mac has them free (reservations.rs).
    pub fn take(&self, ask: StepAsk) -> Result<crate::reservations::Reservation> {
        self.take_on(ask, &self.host)
    }

    /// `take`, on <host>'s record rather than the build's Mac's: a step in
    /// the simulator of a build on a Mac that keeps no simulator devices runs
    /// on this Mac (app_build.rs `DeviceCopy`).
    pub fn take_on(&self, ask: StepAsk, host: &Host) -> Result<crate::reservations::Reservation> {
        let StepAsk { step, job, .. } = ask;
        let priority = match self.worktree.as_deref() {
            Some(worktree) => crate::reservations::priority_in(&self.places, worktree)?,
            None => crate::reservations::Priority::Normal,
        };
        let what = job_what(&self.repo, &self.tree, step);
        crate::reservations::reserve(
            &self.places,
            &crate::reservations::Ask {
                request: crate::reservations::Request {
                    job,
                    things: ask.things,
                    standing: crate::reservations::Standing::of(priority, self.person),
                    hosts: &[crate::reservations::Capacity {
                        host: host.name.clone(),
                        cores: host.cores,
                    }],
                    preferred: None,
                },
                what: &what,
                worktree: self.worktree.as_deref(),
                rule: self.takes.rule,
            },
            &|words| note(words),
        )
    }

    /// The Mac other than the build's where <step>, a stored step that uses
    /// <things>, would finish first, when it would: the step waits for a core
    /// in the pools of the build's Mac and of each Mac that <may> say may run
    /// it at once, as its own job, and goes where it would finish first, with
    /// what running on a Mac other than the build's adds there (<away>,
    /// app_step_place.rs) (`Hosts::pick`, token_place.rs `place_among`). Its
    /// placements end once it has its Mac, and the step joins that pool at
    /// the build's start. None when the step stays on the build's Mac: it
    /// would finish first there, the build may run only there (`Takes`), or
    /// builds is paused and the build is not the person's.
    pub fn place_step(
        &self,
        (step, things): (&str, crate::reservations::Things),
        may: &dyn Fn(&Host) -> bool,
        away: &dyn Fn(&Host) -> Result<crate::token_place::Extra>,
    ) -> Result<Option<Host>> {
        if self.takes.allowed != crate::app_place::Where::Anywhere
            || (!self.person && crate::pause::read(&self.places)?.is_some())
        {
            return Ok(None);
        }
        let left: Vec<String> = host::all(&self.places)?
            .into_iter()
            .filter(|known| known.name != self.host.name && !may(known))
            .map(|known| known.name)
            .collect();
        // A stored step opens no window, and its Mac needs only what it uses.
        let takes = Takes {
            windows: crate::host_display::Windows::default(),
            need: things,
            ..self.takes.clone()
        };
        let (started_ms, what) = self.pool_job(step);
        let placement = crate::token_place::new_name();
        let mut hosts = Hosts::new(&self.places, &self.ssh, self.lane, &takes);
        let (name, passed_over) = hosts.pick(
            &left,
            ((&placement, started_ms, &what), self.person),
            &|name| {
                if name == self.host.name {
                    Ok(crate::token_place::Extra::default())
                } else {
                    away(&host::named(&self.places, name)?)
                }
            },
            &|words| note(words),
        )?;
        for line in passed_over {
            note(format!("step {step} passed over {line}"));
        }
        if name == self.host.name {
            return Ok(None);
        }
        note(format!(
            "step {step} would finish first on {}, so it runs there",
            host::place(&name)
        ));
        Ok(Some(host::named(&self.places, &name)?))
    }

    /// Claims the build's tree on <host> at the commit <sha> of <source>
    /// (app_remote.rs `RemoteApp::claim`), where a stored step runs; the
    /// error says why the host took none.
    pub fn claim_tree_on(
        &self,
        host: &Host,
        (source, sha): (&std::path::Path, &str),
    ) -> Result<std::result::Result<crate::app_remote::RemoteApp, String>> {
        crate::app_remote::RemoteApp::claim(
            &self.places,
            &self.ssh,
            (&self.repo, self.lane),
            host,
            (source, sha),
        )
    }

    /// <step> of this build as a job of a host's token pool (token_pool.rs):
    /// when the build started, in milliseconds since 1970, and the words that
    /// name the step.
    pub fn pool_job(&self, step: &str) -> (i64, String) {
        (
            self.joined_at * 1000,
            job_what(&self.repo, &self.tree, step),
        )
    }

    /// The folder of this Mac's token pool, which the build's steps here
    /// join (`Places::token_pool`).
    pub fn pool_root(&self) -> &std::path::Path {
        &self.places.token_pool
    }

    /// This Mac's builds root, which keeps the data of its simulator devices
    /// (simulator.rs).
    pub fn builds_root(&self) -> crate::simulator::BuildsRoot {
        crate::simulator::BuildsRoot::here(&self.places.root)
    }

    /// The log of the changes of <host>'s simulator devices, for <step> of
    /// this build (simulator_log.rs).
    pub fn simulator_log(&self, step: &str, host: &str) -> crate::simulator_log::Log<'_> {
        crate::simulator_log::Log::new(&self.places, host, &job_what(&self.repo, &self.tree, step))
    }
}

/// What a build says when it leaves <from> for <to>.
fn leaving_words(from: &str, to: &str) -> String {
    format!(
        "{} cannot show windows, and {} can and has room: this build leaves {}, and runs its steps again on {}",
        host::place(from),
        host::place(to),
        host::place(from),
        host::place(to)
    )
}
