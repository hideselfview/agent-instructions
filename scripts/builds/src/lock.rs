//! `builds lock <repo> [--lane <lane>] <command> [<args>...]`: runs a command
//! holding one of the repo's app locks for a lane (the mac lane's unless
//! named): <root>/<repo>/app.locks/<checkout> for the mac lane, one per app
//! checkout of the lane (lane.rs). The lane's queue gives the free lock to the
//! next in line; the command gets the checkout whose lock it holds in
//! BUILDS_APP_CHECKOUT.
//!
//! The build driver holds the checkout lock and queue ticket. An app build's
//! foreground commands get a guard that holds both until the command exits.
//! The command itself receives neither descriptor, even when it starts a
//! daemon that outlives it. `builds lock` passes the descriptors to the
//! external command to reserve the checkout for that command's process tree.
//!
//! The command runs in a process group of its own, and SIGTERM, SIGINT and
//! SIGHUP sent to this process are passed on to that whole group, so killing
//! the holder stops its build; the lock goes once the build has exited.
//!
//! Those stop signals end the holder's whole run, not only the command that
//! runs when one comes. The handler records the signal (`stop_signal`), and
//! every wait of a build ends on it: the wait for a turn in the queue
//! (queue.rs), for a free lock among the lane's checkouts and for a host's
//! window lock (window_lock.rs) each fail, naming the signal
//! (`refuse_when_stopped`), and a command started after the signal gets it
//! as soon as its group exists. `builds lock`, `builds build-app` and an app
//! build's lane each install the handler before they join the queue
//! (`end_on_stop_signals`), so a stop signal that comes between two steps, or
//! while the command waits, ends the command too.
//!
//! A group of its own is a background group of the terminal, which the kernel
//! stops (SIGTTOU, SIGTTIN) when it sets terminal modes or reads, as Gradle's
//! console does, leaving `wait` waiting for a build that never runs again. So
//! when this process is its terminal's foreground process, the build's group
//! takes the terminal for its run and this process takes it back when the
//! build ends, however it ends. Ctrl-C then reaches the build's group directly.
//! With no terminal on stdin nothing changes.
//!
//! The holder is the process that has the file open: `health` and the
//! dashboard read holder and waiters that way.
//!
//! A command run with a time limit (`run_in_group_within`) is stopped when the
//! limit passes: its whole group gets SIGTERM, and SIGKILL for what still runs
//! after `STOP_GRACE` (process.rs `stop_group`). It says `Within::TimedOut` and
//! the caller fails the build, so the lock goes to the next in line instead of
//! staying with a build that hangs.
//!
//! The holder keeps a record of its run beside the lock (holder_run.rs): when
//! it joined the queue, how long it waited, and the step it runs now
//! (`Held::runs`). When it lets the lock go it writes the time beside the lock
//! too (`<checkout>.ended`), so lane_size.rs knows how long the checkout has
//! had no build.
//!
//! A build reads the lane's set of app checkouts and takes a free lock among
//! them under the queue's guard (queue.rs `Queue::guard`), and every change to
//! the set happens under that guard too, so no build takes the lock of a
//! checkout that a change has just taken out of the set. A build that joins
//! the queue first lets lane_size.rs remove the checkouts builds added that no
//! build used for a while, and a build that has to wait lets it add one on a
//! host.
//!
//! Waiters go in the order of queue.rs. A takeover sends the holder SIGUSR2:
//! it stops its build's group and, once the build has exited, `run_in_group`
//! says `Ran::Stopped`; the caller then takes a new place in the queue
//! (`Held::requeue`), straight behind the taker, and runs again.

use std::collections::HashMap;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::app_lock_guard::CheckoutLock;
use crate::app_owner::{self, Owner};
use crate::app_remote::host_of;
use crate::clock::Moment;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::holder_run::{HolderRun, RunningStep};
use crate::host::{self, Ssh};
use crate::lane::Lane;
use crate::lane_size::RepoLane;
use crate::output::note;
use crate::places::Places;
use crate::process::{STOP_GRACE, stop_group};
use crate::queue::{self, Queue, Ticket};

/// The command's process group, for the signal handlers; 0 when none runs.
static GROUP: AtomicI32 = AtomicI32::new(0);
/// Whether this process holds, or waits to hold, its place in a queue and
/// answers a stop.
static QUEUED: AtomicBool = AtomicBool::new(false);
/// A takeover stopped, or is stopping, the build.
static STOPPED: AtomicBool = AtomicBool::new(false);
/// The stop signal this process got (`STOP_SIGNALS`); 0 before it got one.
static STOP_SIGNAL: AtomicI32 = AtomicI32::new(0);
/// Whether this process waits for a host's display to change now
/// (`wait_for_display`), a wait that an install's wake ends.
static DISPLAY_WAIT: AtomicBool = AtomicBool::new(false);
/// Whether an install that changes the format woke this lane
/// (`wake_for_install`) since its hold last read the app builds gate.
static INSTALL_WOKE: AtomicBool = AtomicBool::new(false);

/// The signals that end a build: whoever started it, a terminal or a
/// supervisor wants it to stop.
pub const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// Sends <signal> to the command's process group, when one runs.
extern "C" fn pass_on(signal: libc::c_int) {
    let group = GROUP.load(Ordering::SeqCst);
    if group > 0 {
        // kill is async-signal-safe.
        unsafe { libc::kill(-group, signal) };
    }
}

/// A stop signal: records it, then passes it on to the command's group.
extern "C" fn end_on(signal: libc::c_int) {
    STOP_SIGNAL.store(signal, Ordering::SeqCst);
    pass_on(signal);
}

/// The start of the name of a job of the checkout <checkout> of <repo>, for
/// each step of its build.
pub fn job_prefix(repo: &str, checkout: &str) -> String {
    format!("{repo}'s {checkout}, step ")
}

/// The name of the job that runs <step> of the build of <checkout> of <repo>,
/// as the core ledger and the dashboard name it.
fn job_what(repo: &str, checkout: &str, step: &str) -> String {
    job_prefix(repo, checkout) + step
}

/// Makes each of `STOP_SIGNALS` end this process's build: the handler records
/// the signal and passes it on to the group of the command that runs.
pub fn end_on_stop_signals() {
    unsafe {
        for signal in STOP_SIGNALS {
            libc::signal(signal, end_on as *const () as libc::sighandler_t);
        }
    }
}

/// The stop signal this process got since `end_on_stop_signals`, if any.
pub fn stop_signal() -> Option<libc::c_int> {
    match STOP_SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

/// The name of <signal>, one of `STOP_SIGNALS`: only the handlers of those
/// signals record one.
pub fn signal_name(signal: libc::c_int) -> &'static str {
    match signal {
        libc::SIGTERM => "SIGTERM",
        libc::SIGINT => "SIGINT",
        libc::SIGHUP => "SIGHUP",
        other => unreachable!("signal {other} is not one of the stop signals"),
    }
}

/// How long a hold waits between its tries (`pause_before_trying_again`).
const TRY_AGAIN_AFTER: &str = "60";

/// Waits a minute between two tries of a held build, as a `sleep` in a group
/// of its own, so that a takeover ends the wait (`Ran::Stopped`) and a stop
/// signal fails the build, as for every command `run_in_group` runs.
pub fn pause_before_trying_again() -> Result<Ran> {
    let mut sleep = Command::new("sleep");
    sleep.arg(TRY_AGAIN_AFTER);
    run_in_group(sleep, "waiting to try again")
}

/// Fails, naming the stop signal and <waiting> (what the build was doing),
/// once this process got a stop signal.
pub fn refuse_when_stopped(waiting: &str) -> Result<()> {
    if let Some(signal) = stop_signal() {
        fail!(
            "the build stopped on {} while it {waiting}",
            signal_name(signal)
        );
    }
    Ok(())
}

/// SIGUSR2: stops the build, for a takeover. Outside the time
/// between joining the queue and `Held::release` it does nothing.
extern "C" fn stop(_: libc::c_int) {
    if !QUEUED.load(Ordering::SeqCst) {
        return;
    }
    STOPPED.store(true, Ordering::SeqCst);
    pass_on(libc::SIGTERM);
}

/// `install_gate::LANES_WAKE`, which the app build passes on to this lane: an
/// install that moves a store or the format waits for the app builds. A lane
/// that waits for a host's display ends that wait, so its hold reads whether
/// the install waits at once (`Held::hold_display`); a lane that runs a
/// step goes on, and only records the wake.
extern "C" fn wake_for_install(_: libc::c_int) {
    INSTALL_WOKE.store(true, Ordering::SeqCst);
    if DISPLAY_WAIT.load(Ordering::SeqCst) {
        let group = GROUP.load(Ordering::SeqCst);
        if group > 0 {
            // kill is async-signal-safe.
            unsafe { libc::kill(-group, libc::SIGTERM) };
        }
    }
}

/// Runs <start>, a wait for a host's display to change, in a group of its
/// own as `run_in_group` does, ending it when an install that changes the
/// format wakes this lane (`wake_for_install`): the wait then says
/// `Ran::Finished`, and the hold reads the display and the app builds gate
/// again.
pub fn wait_for_display(start: Command, command: &str) -> Result<Ran> {
    DISPLAY_WAIT.store(true, Ordering::SeqCst);
    let ran = run_in_group(start, command);
    DISPLAY_WAIT.store(false, Ordering::SeqCst);
    match ran {
        Err(Fail::Exit(code))
            if code == 128 + libc::SIGTERM && INSTALL_WOKE.load(Ordering::SeqCst) =>
        {
            Ok(Ran::Finished)
        }
        ran => ran,
    }
}

/// Records <signal>, which a wait's kqueue reported (lock_wake.rs), as its
/// handler does. The kqueue reports a signal once it is sent, which can be
/// before the handler has run on the thread the system picked, so the wait
/// that reads the report records the signal itself.
#[cfg(target_os = "macos")]
pub fn signal_reported(signal: libc::c_int) {
    if STOP_SIGNALS.contains(&signal) {
        STOP_SIGNAL.store(signal, Ordering::SeqCst);
    } else if signal == libc::SIGUSR2 {
        stop(signal);
    }
}

/// Did a takeover stop this build (SIGUSR2)?
pub fn takeover_stopped() -> bool {
    STOPPED.load(Ordering::SeqCst)
}

pub fn cmd_lock(
    places: &Places,
    system: &crate::system::System,
    args: &crate::args::Args,
) -> Result<()> {
    let [repo, command, rest @ ..] = args.positional() else {
        fail!("{}", crate::command::Command::Lock.usage_text());
    };
    let lane = crate::repo_lanes::parse(places, repo, args.require("lane")?)?;
    end_on_stop_signals();
    let mut held = take(places, &system.ssh(&places.root), repo, lane)?;
    loop {
        // The command builds the commit the checkout holds.
        held.make_room()?;
        let mut start = Command::new(command);
        start.args(rest).env("BUILDS_APP_CHECKOUT", &held.checkout);
        held.checkout_lock().pass_to(&mut start);
        let ran = run_in_group(start, command);
        refuse_when_stopped(&format!("ran {command}"))?;
        match ran? {
            Ran::Finished => return Ok(()),
            // Only a takeover stops it; an install never stops it.
            Ran::Stopped => {
                note(format!(
                    "{command} was stopped for a takeover; it runs again after it"
                ));
                held = held.requeue()?;
            }
        }
    }
}

/// Which of a lane's app checkouts a build may take, and where one step of an
/// app build may run.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    /// Only the side worktrees of this Mac: for a command that runs here
    /// (`builds lock`, the android `build-app`) and a step the repo keeps here (`here`
    /// lines).
    Here,
    /// Any of them (`app-build`, whose steps run where the checkout is, and
    /// the mac `build-app`, which copies its app back).
    Anywhere,
    /// Only the checkouts on the host named, which an agent chooses with
    /// `builds app-build --host` (never this Mac: that is `Here`).
    On(String),
}

impl Where {
    /// The checkouts on the host <name>: this Mac's for the name of this
    /// Mac (`host::LOCAL`), else the host's.
    pub fn on_host(name: &str) -> Where {
        if name == host::LOCAL {
            Where::Here
        } else {
            Where::On(name.to_string())
        }
    }

    /// The word a ticket's name carries (queue.rs): which checkouts the
    /// build behind the ticket may take.
    pub fn word(&self) -> String {
        match self {
            Where::Here => "here".to_string(),
            Where::Anywhere => "anywhere".to_string(),
            Where::On(name) => format!("on-{name}"),
        }
    }

    /// The value <word> names, `word`'s inverse.
    pub fn parse(word: &str) -> Option<Where> {
        match word {
            "here" => Some(Where::Here),
            "anywhere" => Some(Where::Anywhere),
            _ => word.strip_prefix("on-").map(Where::on_host),
        }
    }

    pub fn allows(&self, entry: &str) -> bool {
        let on_host = crate::app_remote::split(entry).is_some();
        match self {
            Where::Here => !on_host,
            Where::Anywhere => true,
            Where::On(name) => crate::app_remote::host_of(entry) == name,
        }
    }

    /// The words that follow "checkout" in a message about which checkouts
    /// this value allows; empty for `Anywhere`.
    fn checkouts(&self) -> String {
        match self {
            Where::Here => "on this Mac ".to_string(),
            Where::Anywhere => String::new(),
            Where::On(name) => format!("on host {name} "),
        }
    }

    /// Why a build may not take a checkout this value excludes, in the
    /// words of a note about an agent's own checkout.
    fn only(&self) -> String {
        match self {
            Where::Here => "(the build may run only on this Mac)".to_string(),
            Where::Anywhere => "(the build may run anywhere)".to_string(),
            Where::On(name) => format!("(the build may run only on host {name})"),
        }
    }
}

/// A step of a build, as it asks its host's record (`Held::take`): the
/// step's name, the work it does (app_config.rs `Step::work`), its job, its
/// booking and the things it uses.
#[derive(Clone, Copy)]
pub struct StepAsk<'a> {
    pub step: &'a str,
    pub work: &'a str,
    pub job: crate::reservations::Job,
    pub booking: &'a crate::reservations::Booking,
    pub things: crate::reservations::Things,
}

/// What a step books and asks its host's record for (`StepAsk::need`).
pub struct StepNeed {
    pub booking: crate::reservations::Booking,
    pub need: crate::reservations::Need,
    /// The most cores the step's work kept busy in its measured runs, up to
    /// which the step takes cores its host would leave idle
    /// (`reservations::Ask::busy_at_most`); None for a step of the
    /// person's run, and for a step whose work has no measured run.
    pub busy_at_most: Option<u32>,
}

impl StepAsk<'_> {
    /// What the step books in <repo>, in a run that <person>
    /// marks as the person's, if it does: its booking, which in the
    /// person's run is the run's `--cores` for any step but one in the
    /// simulator, which books for its device, and otherwise the cores its
    /// work's measured runs kept busy (bookings.rs `busy`), or its line's
    /// number when they have none; and what it asks for (`Need`): the cores
    /// `reserve` asks for (`Job::asked_cores`), the memory the step books
    /// (bookings.rs `step`) and its things.
    pub fn need(
        &self,
        (places, rule): (&Places, &crate::reservations::Rule),
        repo: &str,
        person: Option<crate::reservations::Person>,
    ) -> Result<StepNeed> {
        let busy = crate::bookings::busy(places, repo, self.work, rule.booking_percentile)?;
        let booking = match (person.and_then(|person| person.cores), &busy) {
            (Some(cores), _) if self.job != crate::reservations::Job::Simulator => {
                crate::reservations::Booking::flagged_for_person(cores)
            }
            (_, Some(busy)) => crate::reservations::Booking::measured(busy),
            (_, None) => self.booking.clone(),
        };
        let need = crate::reservations::Need {
            cores: self.job.asked_cores(person.is_some(), booking.cores),
            takes_core_count: self.job.takes_core_count(),
            memory: crate::bookings::step(places, repo, self.work, self.job)?,
            things: self.things,
            takes_back: false,
        };
        Ok(StepNeed {
            booking,
            need,
            busy_at_most: busy.filter(|_| person.is_none()).map(|busy| busy.most),
        })
    }
}

/// Which checkouts a build takes: where it may run, and what its steps do
/// with windows, so that it takes a host that can run them when one can
/// (host_display.rs `WaitReason`), and leaves a host that cannot for one that
/// can (`Held::hold_display`).
/// This Mac always has a display to draw on.
#[derive(Clone)]
struct Takes {
    allowed: Where,
    /// The live rule the take reads once at its start.
    rule: crate::reservations::Rule,
    windows: crate::host_display::Windows,
    /// Whether the build goes in front of the lane's waiting builds: the
    /// person's own build does (`take_first`).
    first: bool,
    /// What the build's first step asks its host for, by which a build picks
    /// a host where that step starts (`by_room`).
    need: crate::reservations::Need,
}

/// A build's reservation of an app checkout and its place in the lane's queue.
pub struct Held {
    /// The shared hold on the checkout's build guard (`checkout_guard`),
    /// declared first so it drops first: no deletion of the checkout's build
    /// files may start while the build still uses the checkout, and none is
    /// held up once it ends. None while the checkout here has no build root;
    /// `make_room` takes it once a step of the build made the root.
    guard: std::sync::Mutex<Option<File>>,
    /// Whether this hold made room in the checkout already: a later
    /// room-making under the same hold (the merge base's checkout) is not
    /// another build for the record (units/room.rs `Counts`). A takeover's
    /// restart (`requeue`) takes a new hold, possibly of another checkout,
    /// and counts as a build there.
    made_room: std::sync::atomic::AtomicBool,
    /// Declared before the ticket, so it drops first: a waiter that gets the
    /// ticket must find the checkout free.
    lock: File,
    /// The build's place in the lane's line; None for a build in the
    /// checkout its agent owns, which waits for that checkout alone and takes
    /// no place (`take_in`).
    ticket: Option<Ticket>,
    queue: Queue,
    /// The app checkout (side-N) whose lock this is.
    pub checkout: String,
    places: Places,
    repo: String,
    lane: Lane,
    ssh: Ssh,
    takes: Takes,
    /// The agent whose build this is, which owns a checkout of the lane
    /// (app_owner.rs).
    owner: Option<Owner>,
    /// When this build joined the lane's queue, seconds since 1970.
    pub joined_at: i64,
    /// How long it waited in the queue in all, a wait after a takeover
    /// included.
    pub waited: Duration,
    /// The worktree the build is for, which the command that took the lock
    /// read once (app_build.rs); None for a holder that runs in no checkout.
    pub worktree: Option<String>,
    /// The person's run this build is part of (`--person`): its steps book
    /// their cores the person's way, with the cores of the run's `--cores`
    /// for each step that has no simulator device of its own.
    pub person: Option<crate::reservations::Person>,
}

impl Held {
    /// Makes room in the checkout's build folders for this build, by the
    /// caps of the `.build-dirs` of the commit the checkout now holds
    /// (units/room.rs): on this Mac under this build's shared hold on its
    /// guard, and on a host with `builds units room` there. A checkout here with no build
    /// root has no folders to make room in; once one of the build's steps
    /// made the root, the build takes its guard here.
    pub fn make_room(&self) -> Result<()> {
        let again = self
            .made_room
            .swap(true, std::sync::atomic::Ordering::SeqCst);
        let counts = if again {
            crate::units::room::Counts::SameBuild
        } else {
            crate::units::room::Counts::Build
        };
        let said = match crate::app_remote::split(&self.checkout) {
            Some((host, name)) => {
                let host = host::remote_named(&self.places, &self.checkout, host)?;
                let words = format!(
                    "units room {} {}{}",
                    host::sh_quote(&self.repo),
                    host::sh_quote(name),
                    if again { " --same-build" } else { "" }
                );
                match crate::host_setup::ask_builds_there(
                    &self.places,
                    &self.ssh,
                    &host,
                    &words,
                    "making room in the checkout's build folders",
                )? {
                    Ok(said) => said.lines().map(str::to_string).collect(),
                    Err(said) => fail!(
                        "host {} could not make room in {}'s build folders: {said}",
                        host.name,
                        self.checkout
                    ),
                }
            }
            None => {
                let mut guard = self
                    .guard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.is_none() {
                    *guard = checkout_guard(&self.places, &self.repo, &self.checkout)?;
                }
                match &*guard {
                    Some(_) => crate::units::room::make_room_holding(
                        &self.places,
                        &self.repo,
                        &self.checkout,
                        counts,
                    )?,
                    None => Vec::new(),
                }
            }
        };
        for line in said.iter().filter(|line| !line.is_empty()) {
            note(line.strip_prefix("builds: ").unwrap_or(line));
        }
        Ok(())
    }

    pub fn checkout_lock(&self) -> CheckoutLock<'_> {
        CheckoutLock::new(
            &self.places.root,
            self.lock.as_fd(),
            self.ticket.as_ref().map(|ticket| ticket.as_fd()),
        )
    }

    /// Waits, in the mac lane, while the display of this checkout's host
    /// gives a reason it cannot show the windows of <step> (host_display.rs),
    /// recording that hold beside its lock (`holds`). Ends with `Leaves`
    /// when another host can run the step now (`host_to_leave_for`), and
    /// with `Stopped` when a takeover stopped this build while it waited.
    /// Fails when an install that changes the format waits for the app
    /// builds (install_gate.rs `waits_for_app_builds`): the hold waits for a
    /// person, and the install must not wait for one, so the build ends and
    /// lets its checkout go.
    /// The step then asks for the window lock with the rest of what it needs
    /// (`take`).
    pub fn hold_display(&self, step: &str) -> Result<crate::host_display::Outcome> {
        if !crate::app_platform::of(self.lane).opens_windows() {
            return Ok(crate::host_display::Outcome::Shows);
        }
        let host = self.host()?;
        // A step that runs here is a step that opens windows, and this Mac
        // always draws window scenes (`Takes`).
        let windows = crate::host_display::Windows {
            draws: self.takes.windows.draws && host.target.is_some(),
            drives_ui: true,
        };
        let held = crate::host_dialog::HeldBuild {
            host: host.name.clone(),
            repo: self.repo.clone(),
            lane: self.lane.word().to_string(),
            checkout: self.checkout.clone(),
            step: step.to_string(),
            worktree: self.worktree.clone(),
        };
        let said = std::cell::RefCell::new(Vec::<String>::new());
        let ended = crate::host_display::hold(
            &self.ssh,
            &host,
            windows,
            &|| {
                // A wake that comes after this finds the install waiting at the
                // next reading, since the install says it waits before it
                // wakes.
                INSTALL_WOKE.store(false, Ordering::SeqCst);
                if crate::install_gate::waits_for_app_builds(&self.places)
                    .map_err(|error| error.text())?
                {
                    return Err(self.yielding_words(&host.name));
                }
                let (other, unanswered) = self.host_to_leave_for()?;
                // The hold asks every minute, and each host that gives no
                // answer is said once.
                for line in unanswered {
                    if !said.borrow().contains(&line) {
                        note(format!("{line} cannot take this build's window steps"));
                        said.borrow_mut().push(line);
                    }
                }
                Ok(other.map(|other| self.leaving_words(&host.name, &other)))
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
        if matches!(
            ended,
            Ok(crate::host_display::Outcome::Shows | crate::host_display::Outcome::Stopped)
        ) {
            return ended;
        }
        let released = crate::host_dialog::release(&self.places, &held, crate::app_timing::now());
        crate::fail::with_cleanup(ended, released)
    }

    /// What the lane says when this build leaves <from> for a checkout on
    /// <to>.
    fn leaving_words(&self, from: &str, to: &str) -> String {
        format!(
            "{} cannot show windows, and {} can and has room: this build leaves {}, takes a checkout on {}, and runs its steps again there",
            host::place(from),
            host::place(to),
            host::place(from),
            host::place(to)
        )
    }

    /// Why this build, held on <host>, ends for an install that waits for
    /// the app builds.
    fn yielding_words(&self, host: &str) -> String {
        format!(
            "builds install waits for every app build of the earlier builds to end before it moves the stores or the stored state, and this build waits for {} to show windows, which only a person can fix, so it ends and lets {} go. Run `builds app-build` again once the host shows windows, or once the install ends, which runs the installed builds",
            host::place(host),
            self.checkout
        )
    }

    /// The host, other than this checkout's, that can run this build's
    /// window steps now, has a free checkout this build may take and has room
    /// for its first step, the roomiest first,
    /// with a line for each host that gave no answer; None when none can, or
    /// when the build may run only here. The build leaves its host for it
    /// while a dialog covers the host's apps, which no agent can close.
    fn host_to_leave_for(&self) -> std::result::Result<(Option<String>, Vec<String>), String> {
        let at = RepoLane {
            places: &self.places,
            ssh: &self.ssh,
            repo: &self.repo,
            lane: self.lane,
        };
        let here = host_of(&self.checkout);
        let (taking, _) = takeable(at, &self.takes).map_err(|error| error.text())?;
        // A host with no free checkout the build may take is no place to go:
        // the build would wait there for another build to end.
        let owners =
            app_owner::read(&self.places, &self.repo, self.lane).map_err(|error| error.text())?;
        let mut others = Vec::new();
        for entry in taking.into_iter().filter(|entry| host_of(entry) != here) {
            let reserved_for_another =
                owners.reserves(&entry) && owners.owner_of(&entry) != self.owner.as_ref();
            let held =
                crate::flock::is_held(&self.places.app_lock_file(&self.repo, self.lane, &entry))
                    .map_err(|error| error.text())?;
            if !reserved_for_another && !held {
                others.push(entry);
            }
        }
        let mut hosts = Hosts::new(at, self.takes.rule);
        let Sorted {
            drawing,
            mut unanswered,
            ..
        } = hosts.screens.sort(others, self.takes.windows);
        let (ordered, skipped, _) = by_room(&mut hosts.rooms, drawing, self.takes.need);
        unanswered.extend(skipped);
        // `by_room` asks no room when every entry is on this Mac, so the
        // build asks each one's room here, from the answers it keeps.
        let mut to = None;
        for entry in ordered {
            match hosts.rooms.of(host_of(&entry), self.takes.need) {
                Ok(room) if room.starts => {
                    to = Some(host_of(&entry).to_string());
                    break;
                }
                Ok(_) => {}
                Err(said) => unanswered.push(format!("{entry} (host {}: {said})", host_of(&entry))),
            }
        }
        Ok((to, unanswered))
    }

    /// The host this checkout is on.
    fn host(&self) -> Result<host::Host> {
        let host_name = host_of(&self.checkout);
        if host_name == host::LOCAL {
            Ok(host::Host::local())
        } else {
            host::remote_named(&self.places, &self.checkout, host_name)
        }
    }

    /// Asks this checkout's host's record for what <ask>'s step needs
    /// (`StepAsk::need`), and waits in line until the host has room and the
    /// things (reservations.rs). None when a takeover stopped
    /// this build while it waited.
    pub fn take(&self, ask: StepAsk) -> Result<Option<crate::reservations::Reservation>> {
        self.take_on(ask, &self.host()?)
    }

    /// `take`, on <host>'s record rather than the checkout's host's: a step
    /// in the simulator of a checkout on a host that keeps no simulator
    /// devices runs on this Mac (app_build.rs `DeviceCopy`).
    pub fn take_on(
        &self,
        ask: StepAsk,
        host: &crate::host::Host,
    ) -> Result<Option<crate::reservations::Reservation>> {
        let StepAsk { step, job, .. } = ask;
        let priority = if self.takes.first {
            crate::reservations::Priority::Person
        } else {
            match self.worktree.as_deref() {
                Some(worktree) => crate::reservations::priority_in(&self.places, worktree)?,
                None => crate::reservations::Priority::Normal,
            }
        };
        let what = job_what(&self.repo, &self.checkout, step);
        let StepNeed {
            booking,
            need,
            busy_at_most,
        } = ask.need((&self.places, &self.takes.rule), &self.repo, self.person)?;
        let stopper = crate::job_signal::Over::on(&self.places, &self.ssh, host);
        crate::reservations::reserve(
            &self.places,
            &crate::reservations::Ask {
                request: crate::reservations::Request {
                    job,
                    booking: &booking,
                    busy_at_most,
                    memory: need.memory,
                    things: need.things,
                    standing: crate::reservations::Standing::of(priority, self.person.is_some()),
                    hosts: &[crate::reservations::Capacity {
                        host: host.name.clone(),
                        cores: host.cores,
                    }],
                    preferred: None,
                    steps: &[],
                },
                what: &what,
                worktree: self.worktree.as_deref(),
                shows_windows_alone: None,
                memory_of: &|_| crate::reservations::HostMemory::of(&self.places, &self.ssh, host),
                rule: self.takes.rule,
                stopper: &|_| stopper.clone(),
                shut_down: &|shut| {
                    crate::simulator_lock::shut_down_idle(&self.places, &self.ssh, host, shut)
                },
            },
            &|words| note(words),
            &|| STOPPED.load(Ordering::SeqCst),
        )
    }

    /// This Mac's builds root, which keeps the data of its simulator devices
    /// (simulator.rs).
    pub fn builds_root(&self) -> crate::simulator::BuildsRoot {
        crate::simulator::BuildsRoot::here(&self.places.root)
    }

    /// The log of the changes of <host>'s simulator devices, for <step> of
    /// this build (simulator_log.rs).
    pub fn simulator_log(&self, step: &str, host: &str) -> crate::simulator_log::Log<'_> {
        crate::simulator_log::Log::new(
            &self.places,
            host,
            &job_what(&self.repo, &self.checkout, step),
        )
    }

    /// Writes the record of this build's run beside its lock, naming <step>
    /// as the step it runs now.
    fn record(&self, step: Option<RunningStep>) -> Result<()> {
        HolderRun {
            pid: std::process::id() as i32,
            joined_at: self.joined_at,
            waited_ms: self.waited.as_millis() as u64,
            step,
        }
        .write(
            &self
                .places
                .app_lock_run_file(&self.repo, self.lane, &self.checkout),
        )
    }

    /// Records <step> as the step this build runs from now on.
    pub fn runs(&self, step: &str) -> Result<()> {
        self.record(Some(RunningStep {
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
        self.record(holds.map(|hold| RunningStep {
            name: step.to_string(),
            started_at: hold.since,
            waits: Some(hold.what),
        }))
    }

    /// Frees the lock and lets the next in the queue go.
    pub fn release(self) {
        // Past its build, a stop has nothing to stop.
        QUEUED.store(false, Ordering::SeqCst);
        drop(self);
    }

    /// After a takeover, or a build the host's Xcode could not start: gives
    /// the lock and the place up, takes a new place where the old one stood,
    /// and waits for a lock again (the one just freed, or another's). A build
    /// in its agent's checkout waits for that checkout again, with no place.
    pub fn requeue(self) -> Result<Held> {
        STOPPED.store(false, Ordering::SeqCst);
        let waiting = Moment::now();
        let ticket = match &self.ticket {
            Some(old) => Some(self.queue.reissue(old)?),
            None => None,
        };
        let queue = self.queue.clone();
        let places = self.places.clone();
        let repo = self.repo.clone();
        let ssh = self.ssh.clone();
        let owner = self.owner.clone();
        let worktree = self.worktree.clone();
        let person = self.person;
        let own = self.ticket.is_none().then(|| self.checkout.clone());
        let (lane, takes, joined_at, waited) =
            (self.lane, self.takes.clone(), self.joined_at, self.waited);
        // Records the end of this use of the checkout and frees its lock and
        // the old ticket.
        drop(self);
        let at = RepoLane {
            places: &places,
            ssh: &ssh,
            repo: &repo,
            lane,
        };
        let mut hosts = Hosts::new(at, takes.rule);
        let (ticket, lock, checkout) = match (ticket, own) {
            (Some(ticket), _) => {
                queue.wait_for_turn(&ticket.name)?;
                let wait = Wait::Line(&ticket.name);
                let Taken::Locked(lock, checkout) =
                    take_free_lock(at, &takes, &queue, wait, owner.as_ref(), &mut hosts)?
                else {
                    unreachable!("a build in the line is never told its owned checkout changed");
                };
                (Some(ticket), lock, checkout)
            }
            (None, Some(own)) => {
                // The checkout may have gone while the build stopped.
                match take_free_lock(
                    at,
                    &takes,
                    &queue,
                    Wait::Owned(&own),
                    owner.as_ref(),
                    &mut hosts,
                )? {
                    Taken::Locked(lock, checkout) => (None, lock, checkout),
                    Taken::OwnerChanged | Taken::Lent => {
                        acquire(at, &takes, None, owner.as_ref(), &mut hosts)?
                    }
                }
            }
            (None, None) => unreachable!("a build with no place is in its agent's checkout"),
        };
        let held = Held {
            guard: std::sync::Mutex::new(checkout_guard(&places, &repo, &checkout)?),
            made_room: std::sync::atomic::AtomicBool::new(false),
            lock,
            ticket,
            queue,
            checkout,
            places,
            repo,
            lane,
            ssh,
            takes,
            owner,
            joined_at,
            waited: waited + waiting.elapsed(),
            worktree,
            person,
        };
        held.record(None)?;
        queue::repoint(&held.places, &held.repo, held.lane)?;
        Ok(held)
    }
}

impl Drop for Held {
    /// Writes when the build let the checkout go, while it still holds the
    /// lock so that the next build's use of the checkout never gets this
    /// time. The fields then drop, which frees the lock and the build's place
    /// in the queue.
    fn drop(&mut self) {
        let ended = self
            .places
            .app_lock_ended_file(&self.repo, self.lane, &self.checkout);
        if let Err(error) = crate::whole_file::write(&ended, crate::app_timing::now().to_string()) {
            note(format!(
                "could not record when this build let {} go: {}",
                self.checkout,
                error.text()
            ));
        }
    }
}

/// The shared hold on the build guard of <checkout>, an app checkout of <repo>
/// on this Mac, taken once a build has the checkout's lock. Every deletion of
/// the checkout's build files (a prune, the floor, a relief) takes that guard
/// exclusively without waiting and leaves the files while a build holds it
/// (`units::hold_guard`), so none empties a checkout a build is about to
/// use. None for a checkout on a host, whose build files and guard are on
/// that host, and for one with no build root yet.
fn checkout_guard(places: &Places, repo: &str, checkout: &str) -> Result<Option<File>> {
    if crate::app_remote::split(checkout).is_some() {
        return Ok(None);
    }
    crate::units::hold_guard_of(places, repo, checkout)
}

/// What each host answered to one question, asked once for each when a build
/// first needs it: its room for a step (`Rooms`), or why it cannot draw a
/// window scene (`Screens`). An answer that a screen's state gives goes stale,
/// since a person unlocks a screen or closes a dialog while a build waits for
/// a lock, so `Screens` asks again once an answer is `SCREEN_FRESH` old.
struct Asked<'a, T> {
    places: &'a Places,
    ssh: &'a Ssh,
    /// The live rule the take read, which a host's room is judged by.
    rule: crate::reservations::Rule,
    asked: HashMap<String, (Instant, std::result::Result<T, String>)>,
    /// How long an answer stands; None for as long as the build asks.
    fresh_for: Option<Duration>,
}

/// How long a host's answer about its screen stands.
const SCREEN_FRESH: Duration = Duration::from_secs(15);

type Rooms<'a> = Asked<'a, Room>;
type Screens<'a> = Asked<'a, Option<crate::host_display::WaitReason>>;

impl<T: Clone> Asked<'_, T> {
    /// <host>'s answer to <ask>, or what went wrong asking it.
    fn ask(
        &mut self,
        host: &str,
        ask: impl Fn(&Ssh, &host::Host) -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        if let Some((at, known)) = self.asked.get(host)
            && self.fresh_for.is_none_or(|fresh| at.elapsed() < fresh)
        {
            return known.clone();
        }
        let answer = match host::all(self.places) {
            Err(error) => Err(error.text()),
            Ok(hosts) => match hosts.iter().find(|known| known.name == host) {
                None => Err(format!("`builds host list` does not have host {host}")),
                Some(known) => ask(self.ssh, known),
            },
        };
        self.asked
            .insert(host.to_string(), (Instant::now(), answer.clone()));
        answer
    }
}

/// What a host has for a build's first step now, in the host's record
/// (reservations.rs `room`), by the rule the record admits a step on. A build
/// goes where its steps start, not where they wait.
type Room = crate::reservations::Room;

impl Rooms<'_> {
    /// <host>'s room for a step that asks for <need> (`Room`), or what went
    /// wrong asking whether it answers. The one place a build reads how much
    /// room a host has.
    fn of(
        &mut self,
        host: &str,
        need: crate::reservations::Need,
    ) -> std::result::Result<Room, String> {
        let (places, rule) = (self.places, self.rule);
        self.ask(host, |ssh, known| {
            let probe = host::probe(places, ssh, known)?;
            crate::reservations::room(places, ssh, known, (probe.cores, &rule), need)
                .map_err(|error| error.text())
        })
    }
}

/// <entries> sorted by whether their hosts can run a build's window steps
/// (`Screens::sort`).
struct Sorted {
    /// The entries on a host that can.
    drawing: Vec<String>,
    /// The entries on a host that cannot.
    blocked: Vec<String>,
    /// Why each of `blocked` cannot, as a line for the build's note.
    closed: Vec<String>,
    /// The entries whose host did not answer, each with what went wrong.
    unanswered: Vec<String>,
}

impl Screens<'_> {
    /// <entries> sorted by whether their hosts can run the window steps of a
    /// build with <windows>: a host with a locked screen, a system alert or
    /// a loginwindow dialog over the apps, a closed lid with no display, for
    /// a step that draws, or an Automation Mode that asks for a password, for
    /// a step that drives the UI, cannot (host_display.rs `WaitReason`). An
    /// entry on this Mac has a display, and when the build drives no UI no
    /// question is asked for it.
    fn sort(&mut self, entries: Vec<String>, windows: crate::host_display::Windows) -> Sorted {
        let mut sorted = Sorted {
            drawing: Vec::new(),
            blocked: Vec::new(),
            closed: Vec::new(),
            unanswered: Vec::new(),
        };
        for entry in entries {
            let remote = crate::app_remote::split(&entry).is_some();
            let host_windows = windows.on(remote);
            if host_windows == crate::host_display::Windows::default() {
                sorted.drawing.push(entry);
                continue;
            }
            let host = host_of(&entry).to_string();
            let cannot = self.ask(&host, |ssh, known| {
                crate::host_display::read(ssh, known)
                    .map(|reading| reading.display.reasons(host_windows).into_iter().next())
            });
            match cannot {
                Ok(None) => sorted.drawing.push(entry),
                Ok(Some(reason)) => {
                    let (fix, run) = crate::host_display::fix(&host, &reason);
                    let fix = crate::health::Advice {
                        text: fix,
                        command: run,
                    }
                    .line();
                    sorted.closed.push(format!(
                        "{entry} (on host {host}, {}, so it cannot run this build's window steps. {fix})",
                        reason.words()
                    ));
                    sorted.blocked.push(entry);
                }
                Err(said) => sorted.unanswered.push(format!("{entry} ({said})")),
            }
        }
        sorted
    }

    /// <entries> that can run the window steps of a build with <windows>,
    /// and the others, each with why not. When none can, the entries that
    /// cannot come back in the first list: the build takes one and holds its
    /// window steps until the host can, or leaves it for a host that can
    /// (`Held::host_to_leave_for`).
    fn split(
        &mut self,
        entries: Vec<String>,
        windows: crate::host_display::Windows,
    ) -> (Vec<String>, Vec<String>) {
        let Sorted {
            drawing,
            blocked,
            closed,
            mut unanswered,
        } = self.sort(entries, windows);
        if drawing.is_empty() {
            return (blocked, unanswered);
        }
        unanswered.extend(closed);
        (drawing, unanswered)
    }
}

/// <entries> in the order a build tries their locks: the checkouts on a host
/// where a step that asks for <need> starts now (`Room::starts`) first, then
/// by the host's unreserved cores, most first, then those on another host
/// than this Mac, which is the person's own (the order recorded breaks a
/// tie), with no asking when every entry is on this Mac. An entry whose host
/// does not answer is left out, and named in the second list. The third list
/// has the room of each host asked.
fn by_room(
    rooms: &mut Rooms,
    entries: Vec<String>,
    need: crate::reservations::Need,
) -> (Vec<String>, Vec<String>, HashMap<String, Room>) {
    if entries
        .iter()
        .all(|entry| crate::app_remote::split(entry).is_none())
    {
        return (entries, Vec::new(), HashMap::new());
    }
    let mut ranked = Vec::new();
    let mut skipped = Vec::new();
    let mut asked = HashMap::new();
    for entry in entries {
        let host = host_of(&entry).to_string();
        match rooms.of(&host, need) {
            Ok(room) => {
                ranked.push((room, entry));
                asked.insert(host, room);
            }
            Err(error) => skipped.push(format!("{entry} (host {host}: {error})")),
        }
    }
    ranked.sort_by_key(|(room, entry)| {
        std::cmp::Reverse((room.starts, room.free, host_of(entry) != host::LOCAL))
    });
    (
        ranked.into_iter().map(|(_, entry)| entry).collect(),
        skipped,
        asked,
    )
}

/// What a build asks hosts, each question once for each host: their room
/// (`Rooms`) and whether they can run window steps (`Screens`).
struct Hosts<'a> {
    rooms: Rooms<'a>,
    screens: Screens<'a>,
}

impl<'a> Hosts<'a> {
    fn new(at: RepoLane<'a>, rule: crate::reservations::Rule) -> Hosts<'a> {
        Hosts {
            rooms: Rooms {
                places: at.places,
                ssh: at.ssh,
                rule,
                asked: HashMap::new(),
                fresh_for: None,
            },
            screens: Screens {
                places: at.places,
                ssh: at.ssh,
                rule,
                asked: HashMap::new(),
                fresh_for: Some(SCREEN_FRESH),
            },
        }
    }
}

/// The checkouts that can take a build, and why the others cannot.
struct Usable {
    /// The lane's checkouts <takes> lets in, those on a host with room for a
    /// step first (`by_room`), less those on a host that refuses the lane's
    /// builds or cannot draw a build's window scenes.
    ordered: Vec<String>,
    skipped: Vec<String>,
    /// The room of each host of `ordered` that builds asked; none when every
    /// checkout is on this Mac, where the build has no other host to go to.
    rooms: HashMap<String, Room>,
}

impl Usable {
    /// Whether the build's first step starts on <entry>'s host now. A host
    /// builds did not ask has no room, since a build moves only to a host it
    /// knows has room.
    fn fits(&self, entry: &str) -> bool {
        self.rooms
            .get(host_of(entry))
            .is_some_and(|room| room.starts)
    }

    /// What <entry>'s host has, for a note, once some host of `ordered` fits:
    /// then builds asked every host of `ordered` (`by_room`).
    fn room_words(&self, entry: &str) -> String {
        let room = self
            .rooms
            .get(host_of(entry))
            .expect("builds asks every host of `ordered` once one is on a host");
        format!("{} has {}", host::place(host_of(entry)), room.words())
    }
}

/// The checkouts of the lane that <takes> lets in, those on a host that takes
/// the lane's app builds, and then each of the others, on a host recorded as
/// refusing them (`host::refusing_builds_of`), as a line that says why. Fails
/// when the lane has no checkout <takes> lets in.
fn takeable(at: RepoLane, takes: &Takes) -> Result<(Vec<String>, Vec<String>)> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    let allowed = &takes.allowed;
    let checkouts: Vec<String> = places
        .app_checkouts_of(repo, lane)?
        .into_iter()
        .filter(|entry| allowed.allows(entry))
        .collect();
    if checkouts.is_empty() {
        fail!(
            "{repo} has no {} app checkout {}recorded; builds app-checkout records one",
            lane.word(),
            allowed.checkouts()
        );
    }
    let broken = host::refusing_builds_of(places, lane)?;
    let cause_on = |entry: &str| {
        broken
            .iter()
            .find(|refusal| refusal.host == host_of(entry))
            .map(|refusal| refusal.words())
    };
    let (on_broken, taking): (Vec<String>, Vec<String>) = checkouts
        .into_iter()
        .partition(|entry| cause_on(entry).is_some());
    let refused = on_broken
        .iter()
        .map(|entry| {
            format!(
                "{entry} (on host {}, {}; `builds health` says what fixes it)",
                host_of(entry),
                cause_on(entry).expect("the partition put only an entry with a cause here")
            )
        })
        .collect();
    Ok((taking, refused))
}

/// The checkouts of the lane that can take a build with <takes>, read from
/// the set and from what <hosts> answer, outside the queue's guard. Fails
/// when no checkout can.
fn usable(at: RepoLane, takes: &Takes, hosts: &mut Hosts) -> Result<Usable> {
    let RepoLane { repo, lane, .. } = at;
    let Takes { windows, .. } = takes;
    let (checkouts, on_broken) = takeable(at, takes)?;
    // A build with window steps takes no host that cannot run them.
    let (checkouts, undrawn) = if *windows != crate::host_display::Windows::default() {
        hosts.screens.split(checkouts, *windows)
    } else {
        (checkouts, Vec::new())
    };
    let (ordered, mut skipped, rooms) = by_room(&mut hosts.rooms, checkouts, takes.need);
    skipped.extend(undrawn);
    skipped.extend(on_broken);
    if ordered.is_empty() {
        fail!(
            "no app checkout of {repo}'s {} lane can take the build: {}",
            lane.word(),
            skipped.join("; ")
        );
    }
    Ok(Usable {
        ordered,
        skipped,
        rooms,
    })
}

/// Fails when <own>, the checkout an agent owns, is not among the lane's
/// checkouts <set>: every removal of a checkout from the set takes it from its
/// owner (lane_size.rs `write_out`), so the owners record and the set
/// disagree, and no build can say which is right.
fn check_in_set(at: RepoLane, own: Option<&str>, set: &[String]) -> Result<()> {
    if let Some(own) = own
        && !set.iter().any(|entry| entry == own)
    {
        fail!(
            "{own} is this agent's app checkout of {}'s {} lane in {}, but the lane's set of checkouts has no {own}; remove its line from that file",
            at.repo,
            at.lane.word(),
            app_owner::file_of(at.places, at.repo, at.lane).display()
        );
    }
    Ok(())
}

/// What a build says when its agent's checkout <own> cannot take it, and the
/// build takes a checkout of the pool for itself: the reason is that the
/// build may run only on this Mac, or the reason among <skipped> that names
/// <own>. None when <own> is in neither, as when it left the lane's set while
/// the build planned: the build plans again.
fn skip_note(at: RepoLane, takes: &Takes, own: &str, skipped: &[String]) -> Option<String> {
    let RepoLane { repo, lane, .. } = at;
    let why = if !takes.allowed.allows(own) {
        takes.allowed.only()
    } else {
        skipped
            .iter()
            .find_map(|line| line.strip_prefix(&format!("{own} ")))?
            .to_string()
    };
    Some(format!(
        "{own}, this agent's app checkout of {repo}'s {} lane, cannot take this build {why}: the build takes a checkout of the pool for itself, and the agent keeps {own}",
        lane.word()
    ))
}

/// How a build waits for a lock.
#[derive(Clone, Copy)]
enum Wait<'a> {
    /// With a place in the lane's line, named by the ticket, for a checkout
    /// of the pool, or for its agent's checkout when the agent has come to
    /// own one since the build joined.
    Line(&'a str),
    /// With no place in the line, for this checkout of its agent's, which
    /// `place_owned` picked.
    Owned(&'a str),
}

/// How `take_free_lock` ended.
enum Taken {
    /// It took the lock of this checkout.
    Locked(File, String),
    /// A build with no place in the line found that its agent no longer owns
    /// the checkout it planned to take, or that the checkout cannot take the
    /// build: it plans again.
    OwnerChanged,
    /// A build that waits for its agent's checkout found it lent to a build
    /// of another agent, which keeps it for as long as that build runs: it
    /// takes a place in the line and a checkout of the pool instead.
    Lent,
}

/// Takes the first free lock among the lane's app checkouts <allowed> lets in,
/// those on a host with room first (`by_room`) and none on a host recorded as
/// refusing the lane's app builds (`host::refusing_builds_of`),
/// waiting for one to free when the builds ahead
/// have not yet taken theirs, a stopped build is still going down, or the
/// agent's own checkout is busy; returns it with the checkout's name. It
/// sleeps until a lock it tried frees or a record it reads changes. The
/// build asks the hosts for
/// their room outside the queue's guard, then reads the set again and takes
/// the lock under the guard.
///
/// A checkout an agent owns (app_owner.rs) is taken by that agent's builds
/// alone. A build that <wait> says waits for its agent's checkout waits for
/// that lock and no other. A build in the line takes the agent's checkout on
/// the host with the most room when the agent owns one that can take the
/// build, and otherwise a checkout of the pool, which it then owns when the
/// agent owns none on that checkout's host.
fn take_free_lock(
    at: RepoLane,
    takes: &Takes,
    queue: &Queue,
    wait: Wait,
    owner: Option<&Owner>,
    hosts: &mut Hosts,
) -> Result<Taken> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    let dir = places.app_locks_dir(repo, lane);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let mut waiting_for: Option<Vec<String>> = None;
    // The record that this build waits for its agent's checkout, and the
    // words it said about what it waits for.
    let mut owned_wait = None;
    let mut said = false;
    // The watch the build sleeps in between rounds, started at its first
    // wait: a round that finds a lock free waits for nothing.
    let mut change: Option<crate::lock_wake::Change> = None;
    loop {
        refuse_when_stopped(&format!(
            "waited for a free app checkout of {repo}'s {} lane",
            lane.word()
        ))?;
        let Usable {
            ordered, skipped, ..
        } = usable(at, takes, hosts)?;
        let left_the_line;
        // The lock of each checkout the round tried.
        let mut tried: Vec<std::path::PathBuf> = Vec::new();
        {
            let _guard = queue.guard()?;
            left_the_line = queue.drop_gone()?;
            let set = places.app_checkouts_of(repo, lane)?;
            let owners = app_owner::read(places, repo, lane)?;
            let owns = owner.map_or_else(Vec::new, |owner| owners.checkouts_of(owner));
            for own in &owns {
                check_in_set(at, Some(own), &set)?;
            }
            // The agent's checkout this build may take: the one it planned,
            // or in the line the one on the host with the most room.
            let own = match wait {
                Wait::Owned(planned) => owns.iter().find(|own| **own == planned).copied(),
                // A checkout lent to another agent's build stays that build's,
                // so the build passes over it to the agent's next one.
                Wait::Line(_) => ordered
                    .iter()
                    .find_map(|entry| {
                        owns.iter()
                            .find(|own| *own == entry && owners.lent_to(own).is_none())
                            .copied()
                    })
                    .or_else(|| owns.first().copied()),
            };
            let usable_own = own.filter(|own| ordered.iter().any(|entry| entry == own));
            // A build in the line that passes over its agent's checkout says
            // why, or plans again when the checkout changed meanwhile.
            let skip = match (wait, usable_own, own) {
                (Wait::Line(_), None, Some(own)) => match skip_note(at, takes, own, &skipped) {
                    Some(text) => Some(text),
                    // The checkout is in the set, so the next plan finds why.
                    None => continue,
                },
                _ => None,
            };
            let ordered_reserved: Vec<String> = ordered
                .iter()
                .filter(|entry| owners.reserves(entry))
                .cloned()
                .collect();
            // A checkout lent to a build of another agent stays that build's
            // until it ends, however long: its owner's build takes a place in
            // the line, and the pool's checkout that frees first.
            let own_lent = usable_own.filter(|own| owners.lent_to(own).is_some());
            let eligible: Vec<String> = match (wait, usable_own) {
                (Wait::Owned(planned), Some(own)) if own == planned => vec![own.to_string()],
                (Wait::Owned(_), _) => return Ok(Taken::OwnerChanged),
                (Wait::Line(_), Some(own)) if own_lent.is_none() => vec![own.to_string()],
                (Wait::Line(_), _) => ordered
                    .into_iter()
                    .filter(|entry| set.contains(entry) && !owners.reserves(entry))
                    .collect(),
            };
            let waits_for_own = usable_own.is_some() && own_lent.is_none();
            // A build in the line with no checkout it can use takes a free one
            // that another agent owns, when none of the pool is free.
            let lendable: Vec<&String> = match (wait, usable_own) {
                (Wait::Line(_), usable) if usable.is_none() || own_lent.is_some() => {
                    ordered_reserved
                        .iter()
                        .filter(|entry| set.contains(entry) && owners.owner_of(entry) != owner)
                        .collect()
                }
                _ => Vec::new(),
            };
            let candidates = eligible
                .iter()
                .map(|checkout| (checkout, false))
                .chain(lendable.into_iter().map(|checkout| (checkout, true)));
            for (checkout, lent) in candidates {
                let file = places.app_lock_file(repo, lane, checkout);
                tried.push(file.clone());
                if let Some(lock) = crate::flock::try_lock_creating(&file, libc::LOCK_EX)? {
                    if lent {
                        let owned = app_owner::lend(
                            places,
                            repo,
                            lane,
                            checkout,
                            std::process::id() as i32,
                        )?;
                        if owned {
                            note(format!(
                                "{checkout} is another agent's app checkout of {repo}'s {} lane, and that agent is not building: this build runs in it, and the agent keeps it",
                                lane.word()
                            ));
                        } else {
                            note(format!(
                                "{checkout}'s agent ended while this build planned: this build runs in it as in a checkout of the pool"
                            ));
                        }
                    } else if let Some(owner) = owner
                        && owners.checkout_on(owner, host_of(checkout)).is_none()
                    {
                        app_owner::give(places, repo, lane, owner, checkout)?;
                        note(format!(
                            "{checkout} is now this agent's app checkout of {repo}'s {} lane on {}: its builds that run there run in it until its items end",
                            lane.word(),
                            host::place(host_of(checkout))
                        ));
                    }
                    return Ok(Taken::Locked(lock, checkout.clone()));
                }
            }
            if let (Wait::Owned(_), Some(own)) = (wait, own_lent) {
                note(format!(
                    "{own} is this agent's app checkout of {repo}'s {} lane, lent to another agent's build: this build takes a place in the line and a checkout of the pool",
                    lane.word()
                ));
                return Ok(Taken::Lent);
            }
            if !said {
                said = true;
                match (usable_own, own) {
                    (None, Some(_)) => note(
                        skip.as_deref()
                            .expect("a build in the line that skips its agent's checkout says why"),
                    ),
                    (Some(own), _) if own_lent.is_none() => {
                        let record = places.app_lock_run_file(repo, lane, own);
                        let by = crate::holder_run::HolderRun::read(&record)?.map_or_else(
                            || "another build".to_string(),
                            |run| format!("process {}", run.pid),
                        );
                        note(format!(
                            "{own} is this agent's app checkout of {repo}'s {} lane and {by} builds in it: waiting for that build to end",
                            lane.word()
                        ));
                    }
                    (None, None) if eligible.is_empty() => note(format!(
                        "every app checkout of {repo}'s {} lane that this build may take belongs to an agent: waiting for one to end ({})",
                        lane.word(),
                        skipped.join("; ")
                    )),
                    (None, None) | (Some(_), _) => {}
                }
            }
            if let (Wait::Line(ticket), false) = (wait, waits_for_own)
                && waiting_for.as_ref() != Some(&eligible)
            {
                queue.record_checkout_wait(ticket, &eligible)?;
                waiting_for = Some(eligible);
            }
            if let (Wait::Owned(planned), None) = (wait, &owned_wait) {
                owned_wait = Some(queue.record_owned_wait(planned, takes.need.cores)?);
            }
        }
        if left_the_line > 0 {
            // The builds behind the ones that ended read the line again.
            queue::repoint(places, repo, lane)?;
        }
        // The build reads again when a lock it tried frees, a record it
        // reads changes (each build's run and end in the locks' folder, the
        // lane's set and owners in the repo's, the hosts' refusals of app
        // builds in their folders), or a signal comes; a build
        // with window steps also once the hosts' answers about their screens
        // go stale. A watch started after this round's reads may have missed
        // a change, so the round after the watch starts waits for nothing.
        let Some(change) = &change else {
            let mut started = crate::lock_wake::Change::start(&dir)?;
            started.watch_folder(&places.root.join(repo))?;
            for refusals in host::app_refusal_dirs(places)? {
                started.watch_folder(&refusals)?;
            }
            change = Some(started);
            continue;
        };
        for file in &tried {
            change.watch_lock(file, libc::LOCK_EX)?;
        }
        let deadline = (takes.windows != crate::host_display::Windows::default())
            .then(|| Instant::now() + SCREEN_FRESH);
        change.wait(
            &[],
            &format!("a free app checkout of {repo}'s {} lane", lane.word()),
            &|| false,
            deadline,
        )?;
    }
}

/// Where `place_owned` puts the build of an agent that owns checkouts of the
/// lane.
enum Placed {
    /// It took this free checkout of the pool on a host with room, which the
    /// agent now owns.
    Took(File, String),
    /// It waits for this checkout of the agent's.
    Own(String),
    /// None of the agent's checkouts can take the build: it takes a place in
    /// the line.
    Line,
    /// One of the agent's checkouts left the lane's set while the build
    /// planned: it plans again.
    Changed,
}

/// Where the build of <owner>, which owns the checkouts <owns> of the lane,
/// runs, given what the hosts have (<can>). A build runs on the host with
/// the most room for a step where the step starts (`Room::fits`, in the
/// order of `by_room`), so that both Macs take builds at once and neither
/// waits for the other to fill, and in the agent's checkout on that host
/// when it has one, where it builds incrementally:
///
///   - on each host with room, the roomiest first: the agent's free
///     checkout there, or when the agent has no checkout there, a free
///     checkout of the pool that no build in the line needs, which the agent
///     then owns beside its others;
///   - else the agent's checkout on the host with the most room for a step,
///     where the build waits for the agent's other build there;
///   - else the agent's checkout on the host with the most room, where the
///     build waits there for its steps' cores.
///
/// An owned checkout that cannot take the build at all, because it is on a
/// host that cannot draw or the build may run only on this Mac, leaves the
/// build to the line, which says why.
fn place_owned(
    at: RepoLane,
    takes: &Takes,
    queue: &Queue,
    owner: &Owner,
    owns: &[String],
    can: &Usable,
) -> Result<Placed> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    // The agent's checkouts that can take the build, the one on the host
    // with the most room first.
    let ranked: Vec<&String> = can
        .ordered
        .iter()
        .filter(|entry| owns.contains(entry))
        .collect();
    if ranked.is_empty() {
        for own in owns {
            match skip_note(at, takes, own, &can.skipped) {
                Some(text) => note(text),
                // The checkout changed while the build planned.
                None => return Ok(Placed::Changed),
            }
        }
        return Ok(Placed::Line);
    }
    let free = |entry: &str| -> Result<bool> {
        Ok(!crate::flock::is_held(
            &places.app_lock_file(repo, lane, entry),
        )?)
    };
    // The hosts where the build's first step starts, the roomiest first.
    let mut roomy: Vec<&str> = Vec::new();
    for entry in can.ordered.iter().filter(|entry| can.fits(entry)) {
        if !roomy.contains(&host_of(entry)) {
            roomy.push(host_of(entry));
        }
    }
    for host_name in &roomy {
        let owned_here: Vec<&&String> = ranked
            .iter()
            .filter(|own| host_of(own) == *host_name)
            .collect();
        for own in &owned_here {
            if free(own)? {
                return Ok(Placed::Own(own.to_string()));
            }
        }
        if !owned_here.is_empty() {
            continue;
        }
        let _guard = queue.guard()?;
        queue.drop_gone()?;
        let set = places.app_checkouts_of(repo, lane)?;
        let owners = app_owner::read(places, repo, lane)?;
        if owners.checkout_on(owner, host_name).is_some()
            || !queue.leaves_free(&Where::on_host(host_name))?
        {
            continue;
        }
        for entry in can
            .ordered
            .iter()
            .filter(|entry| host_of(entry) == *host_name)
        {
            if !set.contains(entry) || owners.reserves(entry) {
                continue;
            }
            let file = places.app_lock_file(repo, lane, entry);
            if let Some(lock) = crate::flock::try_lock_creating(&file, libc::LOCK_EX)? {
                app_owner::give(places, repo, lane, owner, entry)?;
                let others: Vec<&str> = ranked.iter().map(|own| own.as_str()).collect();
                note(format!(
                    "{}, the most room for a step of any host where this agent can take a free app checkout of {repo}'s {} lane: this build runs in {entry}, which is now this agent's checkout on {} beside {}",
                    can.room_words(entry),
                    lane.word(),
                    host::place(host_name),
                    crate::text::and_list(&others)
                ));
                return Ok(Placed::Took(lock, entry.clone()));
            }
        }
    }
    if let Some(own) = ranked.iter().find(|own| can.fits(own)) {
        return Ok(Placed::Own(own.to_string()));
    }
    let best = ranked[0];
    if let Some(roomier) = roomy.first() {
        note(format!(
            "{best}, this agent's app checkout of {repo}'s {} lane, is on a host with no room for a step ({}), and {} has room but no free checkout of the lane that no waiting build needs: this build waits in {best}",
            lane.word(),
            can.room_words(best),
            host::place(roomier)
        ));
    }
    Ok(Placed::Own(best.clone()))
}

/// What a build that waited for a checkout took: its ticket, if it took a
/// place in the line, the checkout's lock and the checkout's name.
type Acquired = (Option<Ticket>, File, String);

/// Takes a lock for a build that has no place yet: when <owner> owns
/// checkouts that can take the build, one of them or a free checkout on a
/// host with room, with no place in the line (`place_owned`), and otherwise
/// a checkout of the pool after a place in the line. Returns the build's
/// ticket, if it took a place, with the lock and the checkout's name.
fn acquire(
    at: RepoLane,
    takes: &Takes,
    grows: Option<Growth>,
    owner: Option<&Owner>,
    hosts: &mut Hosts,
) -> Result<Acquired> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    let queue = Queue::of(places, repo, lane);
    loop {
        let mut lost_its_own = false;
        let owns = match owner {
            Some(owner) => {
                let _guard = queue.guard()?;
                lost_its_own = app_owner::took_checkout_from(places, repo, lane, owner)?;
                if let Some(told) = app_owner::take_notice(places, repo, lane, owner)? {
                    note(told);
                }
                // Read with the set under the one guard, so a checkout that
                // the owners name and the set lacks is a record gone wrong.
                let owners = app_owner::read(places, repo, lane)?;
                let owns = owners.checkouts_of(owner);
                let set = places.app_checkouts_of(repo, lane)?;
                for own in &owns {
                    check_in_set(at, Some(own), &set)?;
                }
                owns.into_iter().map(str::to_string).collect()
            }
            None => Vec::new(),
        };
        let own = match owner {
            Some(owner) if !owns.is_empty() => {
                let can = usable(at, takes, hosts)?;
                match place_owned(at, takes, &queue, owner, &owns, &can)? {
                    Placed::Took(lock, checkout) => return Ok((None, lock, checkout)),
                    Placed::Own(own) => Some(own),
                    Placed::Line => None,
                    Placed::Changed => continue,
                }
            }
            _ => None,
        };
        if let Some(own) = own {
            match take_free_lock(at, takes, &queue, Wait::Owned(&own), owner, hosts)? {
                Taken::Locked(lock, checkout) => return Ok((None, lock, checkout)),
                Taken::OwnerChanged => continue,
                // The build joins the line below, where it counts as waiting.
                Taken::Lent => {}
            }
        }
        // The person's build, and a running agent whose checkout builds
        // took, wait for no build of an agent that has its own.
        let (ticket, ahead) = queue.join_at(
            takes.allowed.clone(),
            takes.need.cores,
            takes.first || lost_its_own,
        )?;
        if ahead >= queue.pool_size()? {
            note(format!(
                "{ahead} ahead in {repo}'s {} app queue",
                lane.word()
            ));
        }
        match grows {
            // Room for another checkout appears while the build waits: a
            // build's cores free up (the ledger's folder changes) or a cleanup
            // ends (it records itself in the daemon's folder). The wait looks
            // for room when the build joins and at each such change.
            Some(growth) => {
                let folders = [crate::reservations::dir_of(places), places.daemon_dir()];
                for folder in &folders {
                    std::fs::create_dir_all(folder)
                        .context(|| format!("creating {}", folder.display()))?;
                }
                let mut cleaning = crate::lane_size::Cleaning::May;
                queue.wait_for_turn_watching(&ticket.name, &folders, || {
                    let looked = look_for_room(at, &growth, cleaning);
                    cleaning = crate::lane_size::Cleaning::Not;
                    looked
                })?;
            }
            None => queue.wait_for_turn(&ticket.name)?,
        }
        let name = ticket.name.clone();
        let Taken::Locked(lock, checkout) =
            take_free_lock(at, takes, &queue, Wait::Line(&name), owner, hosts)?
        else {
            unreachable!("a build in the line is never told its owned checkout changed");
        };
        return Ok((Some(ticket), lock, checkout));
    }
}

/// A waiting build's look for room to add a checkout of <at>'s lane: on a
/// host, or on this Mac when no host takes one (`Growth::fall_back`), with the
/// cleanup as <cleaning> says. Adds none when the lane's queue needs none
/// (lane_size.rs `grow`).
fn look_for_room(
    at: RepoLane,
    growth: &Growth,
    cleaning: crate::lane_size::Cleaning,
) -> Result<()> {
    growth.fall_back(
        crate::lane_size::grow(
            at,
            &growth.rule,
            growth.target_kib,
            crate::app_timing::now(),
        )?,
        cleaning,
    )?;
    Ok(())
}

/// <checkout>'s own lock among <repo>'s app locks for <lane>, waiting until
/// no build holds it; never another checkout's. It skips the queue: a build
/// the queue let in for a lock takes another free one, or waits for one. A
/// stop signal fails the wait, and so does a takeover that stops this build
/// during it. The file returned holds the lock until dropped and closes on
/// exec.
pub fn take_checkout(places: &Places, repo: &str, lane: Lane, checkout: &str) -> Result<File> {
    let lock = lock_checkout_file(places, repo, lane, checkout)?;
    in_set_or_fail(places, repo, lane, checkout, lock)
}

/// `take_checkout` without the check that the lane's set has the checkout:
/// the lock of the file alone, for a test that locks a checkout no set
/// records.
#[cfg(test)]
pub fn take_unrecorded_checkout(
    places: &Places,
    repo: &str,
    lane: Lane,
    checkout: &str,
) -> Result<File> {
    lock_checkout_file(places, repo, lane, checkout)
}

/// The lock of <checkout>'s file, as `take_checkout` takes it before it
/// reads the lane's set.
fn lock_checkout_file(places: &Places, repo: &str, lane: Lane, checkout: &str) -> Result<File> {
    let dir = places.app_locks_dir(repo, lane);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let file = places.app_lock_file(repo, lane, checkout);
    if let Some(lock) = crate::flock::try_lock_creating(&file, libc::LOCK_EX)? {
        return Ok(lock);
    }
    note(format!(
        "waiting for the build holding {checkout}'s lock to end"
    ));
    let waiting_for = format!("{checkout}'s lock");
    loop {
        let Some(lock) = crate::lock_wake::wait_for_lock(&file, &waiting_for, &takeover_stopped)?
        else {
            fail!("a takeover stopped the build while it waited for {waiting_for}");
        };
        // A holder that removed the checkout deleted its lock file, and a
        // lock on that file keeps no other build out.
        if crate::flock::names(&lock, &file)? {
            return Ok(lock);
        }
        if let Some(lock) = crate::flock::try_lock_creating(&file, libc::LOCK_EX)? {
            return Ok(lock);
        }
    }
}

/// <lock>, the lock of <checkout>'s file, when the lane's set has the
/// checkout, read under the lane's queue guard as every take of a lock is
/// (lane_size.rs); otherwise fails, so that no build holds the lock of a
/// checkout the lane lacks.
fn in_set_or_fail(
    places: &Places,
    repo: &str,
    lane: Lane,
    checkout: &str,
    lock: File,
) -> Result<File> {
    let _guard = Queue::of(places, repo, lane).guard()?;
    crate::lane_size::require_in_set(places, repo, lane, checkout)?;
    Ok(lock)
}

/// Joins <repo>'s queue for <lane> and waits its turn for one of the lane's app
/// locks on this Mac, reading hosts through <ssh>. Fails for a repo with no such app checkout in the lane.
pub fn take(places: &Places, ssh: &Ssh, repo: &str, lane: Lane) -> Result<Held> {
    take_in(
        RepoLane {
            places,
            ssh,
            repo,
            lane,
        },
        Takes {
            allowed: Where::Here,
            rule: crate::reservations::Rule::live(places)?,
            windows: Default::default(),
            first: false,
            // A build on this Mac alone asks no host for room.
            need: crate::reservations::Need::default(),
        },
        None,
        (None, crate::app_timing::now()),
    )
}

/// What a caller does when builds wait and no host can take a checkout: it
/// is given why the build waits and whether this Mac needs cores for the
/// checkout, and returns what this Mac lacks, none when it added one.
pub type PlaceHere<'a> = &'a dyn Fn(
    &str,
    crate::lane_size::Room,
    crate::lane_size::Cleaning,
) -> Result<Option<Vec<String>>>;

/// How a build that has to wait asks for another app checkout: the free disk
/// a host keeps above once its checkouts grow, the target that builds removes
/// checkouts at (lane_size.rs `DiskRoom`), and, for a caller that can make a
/// checkout on this Mac, how it tries that when no host takes one
/// (lane_size.rs `grow_here`). A bare target asks hosts alone.
#[derive(Clone, Copy)]
pub struct Growth<'a> {
    /// The live rule the take reads once, which decides each part of it.
    pub rule: crate::reservations::Rule,
    pub target_kib: u64,
    pub here: Option<PlaceHere<'a>>,
}

impl Growth<'_> {
    /// What a build does with the result of growing the lane on a host: when
    /// no host could take a checkout, it asks this Mac to, if its caller can
    /// make one here, on the room terms the hosts had. Returns what every
    /// host lacked when no checkout was added, and nothing otherwise.
    fn fall_back(
        &self,
        grew: crate::lane_size::Grew,
        cleaning: crate::lane_size::Cleaning,
    ) -> Result<Vec<String>> {
        let crate::lane_size::Grew::NoHost {
            reason,
            mut lacks,
            room,
        } = grew
        else {
            return Ok(Vec::new());
        };
        if let Some(here) = self.here {
            match here(&reason, room, cleaning)? {
                None => return Ok(Vec::new()),
                Some(more) => lacks.extend(more),
            }
        }
        Ok(lacks)
    }
}

impl Growth<'_> {
    /// A growth that asks hosts alone, under <rule>, with <target_kib> as
    /// the disk target.
    #[cfg(test)]
    pub fn bare(rule: crate::reservations::Rule, target_kib: u64) -> Self {
        Growth {
            rule,
            target_kib,
            here: None,
        }
    }
}

/// `take_where` for the person's own build, which goes in front of every
/// build that waits in the lane's line and takes the next checkout any build
/// lets go of. When every checkout is held it adds one, on a host or, through
/// <growth>'s `here`, on this Mac, whichever comes first. A host has room when
/// the build's step, which asks for <need>, starts there now.
pub fn take_first<'a>(
    places: &Places,
    ssh: &Ssh,
    repo: &str,
    lane: Lane,
    allowed: Where,
    growth: Growth<'a>,
    need: crate::reservations::Need,
) -> Result<Held> {
    let grows = (allowed != Where::Here || growth.rule.apps_on_this_mac).then_some(growth);
    take_in(
        RepoLane {
            places,
            ssh,
            repo,
            lane,
        },
        Takes {
            allowed,
            rule: growth.rule,
            windows: Default::default(),
            first: true,
            need,
        },
        grows,
        (None, crate::app_timing::now()),
    )
}

/// `take_where_owning` for a build of no agent.
#[cfg(test)]
pub fn take_where(
    places: &Places,
    ssh: &Ssh,
    repo: &str,
    lane: Lane,
    allowed: Where,
    target_kib: u64,
) -> Result<Held> {
    take_where_owning(
        places,
        ssh,
        repo,
        lane,
        allowed,
        Growth::bare(crate::reservations::Rule::live(places)?, target_kib),
        (None, crate::reservations::Need::default()),
    )
}

/// `take` with <allowed>: with `Where::Anywhere`, the checkouts on hosts too,
/// those on a host with room for a step first (`by_room`).
/// A build that may take a checkout on a host and has to wait adds one on a
/// host whose free disk stays above <growth>'s floor (lane_size.rs). A build of
/// <owner>, an agent, runs on a host with room in the checkout the agent owns
/// there, which the agent's first build on that host takes from the pool
/// (app_owner.rs, `place_owned`). A host has room when the build's first
/// step, which asks for <need>, starts there now.
pub fn take_where_owning<'a>(
    places: &Places,
    ssh: &Ssh,
    repo: &str,
    lane: Lane,
    allowed: Where,
    growth: Growth<'a>,
    (owner, need): (Option<&Owner>, crate::reservations::Need),
) -> Result<Held> {
    let grows = (allowed != Where::Here || growth.rule.apps_on_this_mac).then_some(growth);
    take_in(
        RepoLane {
            places,
            ssh,
            repo,
            lane,
        },
        Takes {
            allowed,
            rule: growth.rule,
            windows: Default::default(),
            first: false,
            need,
        },
        grows,
        (owner, crate::app_timing::now()),
    )
}

/// `take_where_owning` for a build whose steps open <windows> (a `--shots`
/// run of a shots line that passes `--windows` draws, and a UI test drives
/// the UI): the checkouts <allowed> lets in, less the hosts that cannot run
/// them (host_display.rs `WaitReason`) while another can. When none can, it
/// takes one of those, and its window steps wait until the host can.
pub fn take_windows_owning<'a>(
    places: &Places,
    ssh: &Ssh,
    repo: &str,
    lane: Lane,
    allowed: Where,
    growth: Growth<'a>,
    (owner, need, windows): (
        Option<&Owner>,
        crate::reservations::Need,
        crate::host_display::Windows,
    ),
) -> Result<Held> {
    take_in(
        RepoLane {
            places,
            ssh,
            repo,
            lane,
        },
        Takes {
            allowed,
            rule: growth.rule,
            windows,
            first: false,
            need,
        },
        Some(growth),
        (owner, crate::app_timing::now()),
    )
}

/// Joins the queue and waits for a lock. <grows> is the free-disk floor of
/// the hosts when the build may add a checkout on one; None when it never
/// does. <at> is who builds and <started> the agent whose build it is, if
/// any, and the time the build starts, in seconds since 1970. A build of an
/// agent whose checkouts can take it takes no place in the line: it waits
/// only for the lock of the checkout `place_owned` picks.
fn take_in(
    at: RepoLane,
    takes: Takes,
    grows: Option<Growth>,
    started: (Option<&Owner>, i64),
) -> Result<Held> {
    let RepoLane {
        places,
        ssh,
        repo,
        lane,
    } = at;
    let (owner, now) = started;
    let allowed = takes.allowed.clone();
    let grows = growth_while_waiting(at, &allowed, grows, now)?;
    let mut lacks = Vec::new();
    if allowed == Where::Anywhere
        && let Some(growth) = &grows
        && places.app_checkouts_of(repo, lane)?.is_empty()
    {
        // The lane lost its checkouts (builds removes an idle one), so the
        // build adds one as a waiting build does, on any host with the disk.
        lacks = growth.fall_back(
            crate::lane_size::grow_empty(at, &growth.rule, growth.target_kib, now)?,
            crate::lane_size::Cleaning::May,
        )?;
    }
    let has_one = places
        .app_checkouts_of(repo, lane)?
        .iter()
        .any(|entry| allowed.allows(entry));
    if !has_one && !lacks.is_empty() {
        fail!(
            "no host can take a {} lane app checkout of {repo}: {}",
            lane.word(),
            lacks.join("; ")
        );
    }
    if !has_one {
        fail!(
            "{repo} has no {} app checkout {}recorded in {}; builds app-checkout records one",
            lane.word(),
            allowed.checkouts(),
            places.app_checkouts_file(repo, lane).display()
        );
    }
    queue::route_repoint_signal();
    if unsafe { libc::signal(libc::SIGUSR2, stop as *const () as libc::sighandler_t) }
        == libc::SIG_ERR
    {
        fail!(
            "installing the stop signal's handler: {}",
            std::io::Error::last_os_error()
        );
    }
    if unsafe {
        libc::signal(
            crate::install_gate::LANES_WAKE,
            wake_for_install as *const () as libc::sighandler_t,
        )
    } == libc::SIG_ERR
    {
        fail!(
            "installing the install wake's handler: {}",
            std::io::Error::last_os_error()
        );
    }
    STOPPED.store(false, Ordering::SeqCst);
    QUEUED.store(true, Ordering::SeqCst);
    let queue = Queue::of(places, repo, lane);
    let waiting = Moment::now();
    let mut hosts = Hosts::new(at, takes.rule);
    let (ticket, lock, checkout) = acquire(at, &takes, grows, owner, &mut hosts)?;
    let held = Held {
        guard: std::sync::Mutex::new(checkout_guard(places, repo, &checkout)?),
        made_room: std::sync::atomic::AtomicBool::new(false),
        lock,
        ticket,
        queue,
        checkout,
        places: places.clone(),
        repo: repo.to_string(),
        lane,
        ssh: ssh.clone(),
        takes,
        owner: owner.cloned(),
        joined_at: now,
        waited: waiting.elapsed(),
        worktree: None,
        person: None,
    };
    held.record(None)?;
    // The waiters behind read the locks and the holders' records again: a
    // waiter that could not tell this ticket from a waiter waits for this.
    queue::repoint(places, repo, lane)?;
    Ok(held)
}

/// How a build that is <allowed> to run where it says asks for another
/// checkout while it waits: as <grows> says, except that a build that chose a
/// host waits for that host's checkouts and asks for none, after the lane has
/// a checkout there (`lane_size::ensure_on`).
pub fn growth_while_waiting<'a>(
    at: RepoLane,
    allowed: &Where,
    grows: Option<Growth<'a>>,
    now: i64,
) -> Result<Option<Growth<'a>>> {
    match (allowed, grows) {
        (Where::On(host), Some(growth)) => {
            crate::lane_size::ensure_on(at, growth.target_kib, host, now)?;
            Ok(None)
        }
        (_, grows) => Ok(grows),
    }
}

/// Whether stdin is a terminal this process is the foreground process of.
fn is_terminal_foreground() -> bool {
    unsafe { libc::isatty(0) == 1 && libc::tcgetpgrp(0) == libc::getpgrp() }
}

/// Makes <group> the terminal's foreground group. Called from a background
/// group, `tcsetpgrp` sends SIGTTOU unless it is blocked, so it is blocked
/// around the call.
fn give_terminal_to(group: libc::pid_t) {
    unsafe {
        let mut blocked = std::mem::zeroed::<libc::sigset_t>();
        let mut before = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut blocked);
        libc::sigaddset(&mut blocked, libc::SIGTTOU);
        libc::sigprocmask(libc::SIG_BLOCK, &blocked, &mut before);
        libc::tcsetpgrp(0, group);
        libc::sigprocmask(libc::SIG_SETMASK, &before, std::ptr::null_mut());
    }
}

/// Gives the terminal back to this process's group when dropped, if it was
/// handed to a build.
struct TerminalReturn(bool);

impl Drop for TerminalReturn {
    fn drop(&mut self) {
        if self.0 {
            give_terminal_to(unsafe { libc::getpgrp() });
        }
    }
}

/// How a command run by `run_in_group` ended, when it didn't fail.
#[derive(Debug, PartialEq, Eq)]
pub enum Ran {
    Finished,
    /// A takeover stopped it: it didn't finish and is to run
    /// again.
    Stopped,
}

/// How a command run by `run_in_group_within` ended, when it didn't fail.
#[derive(Debug, PartialEq, Eq)]
pub enum Within {
    Ran(Ran),
    /// It ran past its time limit and was killed.
    TimedOut,
}

/// Runs <start> in a process group of its own, passing SIGTERM, SIGINT and
/// SIGHUP on to the whole group and recording them (`stop_signal`), and fails
/// with its exit status, unless a takeover stopped it.
pub fn run_in_group(start: Command, command: &str) -> Result<Ran> {
    match run_in_group_within(start, command, None)? {
        Within::Ran(ran) => Ok(ran),
        Within::TimedOut => unreachable!("a command with no time limit cannot pass it"),
    }
}

/// `run_in_group`, killing the group once <limit> has passed (when there is
/// one) and saying `Within::TimedOut`. A command whose output the run reads
/// (`run_in_group_keeping`) gets <limit> from its last output, not from its
/// start: a command that prints is making progress, and only one that goes
/// quiet for <limit> is stuck.
pub fn run_in_group_within(
    start: Command,
    command: &str,
    limit: Option<Duration>,
) -> Result<Within> {
    run_group(start, command, limit, Keep::default())
}

/// What a command printed, kept as it arrived on both streams.
pub type Captured = Arc<Mutex<Vec<u8>>>;

/// The first line a command printed that holds one of the texts a run
/// watches for, once one has come.
pub type Found = Arc<Mutex<Option<String>>>;

/// A reader that a run gives each whole line of the command's output, from
/// either stream, without its newline.
pub type EachLine = Arc<dyn Fn(&str) + Send + Sync>;

/// What a run keeps of the command's output, which it passes on to this
/// process's own output either way. With nothing to keep, the command writes
/// to this process's output itself.
#[derive(Default)]
pub struct Keep<'a> {
    /// All of it.
    pub all: Option<&'a Captured>,
    /// The first line that holds one of the texts.
    pub line_with: Option<(&'static [&'static str], &'a Found)>,
    /// Each line, given to the reader.
    pub each_line: Option<&'a EachLine>,
    /// When the job's commands stood still, which the command's time limit
    /// leaves out of its quiet time.
    pub suspended: Option<Arc<crate::reservations::Suspended>>,
    /// What stops the command while it still prints.
    pub overrun: Option<Arc<Overrun>>,
}

/// Why a run stopped its command, with the words of the sample it took first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The watch named an overrun: a test that began and has not ended within
    /// its limit.
    Overrun(String),
    /// The command printed nothing for its limit.
    Quiet(String),
}

/// What a run asks while its command prints, and what it records when it
/// stops the command. The caller keeps a clone to read `stopped` after the
/// run.
#[derive(Clone)]
pub struct OverrunWatch {
    /// Names the overrun once there is one; None for a command with no
    /// time of its work to check.
    pub check: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    stopped: Arc<Mutex<Option<Stopped>>>,
}

impl OverrunWatch {
    pub fn new(check: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>) -> OverrunWatch {
        OverrunWatch {
            check,
            stopped: Arc::default(),
        }
    }

    /// Why the run stopped the command; None when it did not.
    pub fn stopped(&self) -> Option<Stopped> {
        self.stopped
            .lock()
            .expect("no thread panicked holding it")
            .clone()
    }

    fn stop(&self, why: Stopped) {
        *self.stopped.lock().expect("no thread panicked holding it") = Some(why);
    }
}

/// An `OverrunWatch` with what a run calls when it names an overrun: `sample`
/// keeps where the command's processes wait and says where, and the run then
/// stops the command's group as it does for a quiet one.
pub struct Overrun {
    watch: OverrunWatch,
    sample: Box<dyn Fn() -> String + Send + Sync>,
}

impl Overrun {
    pub fn new(
        watch: &OverrunWatch,
        sample: impl Fn() -> String + Send + Sync + 'static,
    ) -> Overrun {
        Overrun {
            watch: watch.clone(),
            sample: Box::new(sample),
        }
    }
}

/// How often a run asks its `Overrun` whether the command has run past its
/// time.
const OVERRUN_EVERY: Duration = Duration::from_secs(1);

impl Keep<'_> {
    fn anything(&self) -> bool {
        self.all.is_some() || self.line_with.is_some() || self.each_line.is_some()
    }

    /// What reads one stream's lines; None when nothing reads lines.
    fn lines(&self) -> Option<StreamLines> {
        (self.line_with.is_some() || self.each_line.is_some()).then(|| StreamLines {
            watch: self
                .line_with
                .map(|(needles, found)| (needles, found.clone())),
            each: self.each_line.cloned(),
            line: Vec::new(),
        })
    }
}

/// How long to wait, after the command ends, for the end of its output: it
/// may leave a process behind that holds the pipe open.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// How much of a line with no end yet a watch holds. A line this long is not
/// one a watch looks for, so the watch keeps only its last `LINE_TAIL` bytes.
const LINE_LIMIT: usize = 64 * 1024;
const LINE_TAIL: usize = 1024;

/// One stream's lines: a watch for the first line that holds one of its
/// texts, and a reader of each line.
struct StreamLines {
    watch: Option<(&'static [&'static str], Found)>,
    each: Option<EachLine>,
    /// The stream's line so far.
    line: Vec<u8>,
}

impl StreamLines {
    fn feed(&mut self, chunk: &[u8]) {
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.end_line();
            } else if self.line.len() > LINE_LIMIT {
                self.line.drain(..self.line.len() - LINE_TAIL);
            }
        }
    }

    /// Looks at the line so far as a whole line and starts the next. A
    /// stream that ended on a newline has no line left to look at.
    fn end_line(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        if let Some((needles, found)) = &self.watch
            && needles.iter().any(|needle| text.contains(needle))
        {
            let mut found = found.lock().expect("no thread panicked holding it");
            if found.is_none() {
                *found = Some(text.trim_end().to_string());
            }
        }
        if let Some(each) = &self.each {
            each(text.trim_end_matches(['\n', '\r']));
        }
        self.line.clear();
    }
}

/// Copies <from> to <to>, keeping what <all> and <watch> ask for; sends on
/// <done> at the end.
fn copy_and_keep(
    mut from: impl std::io::Read,
    mut to: impl std::io::Write,
    all: Option<Captured>,
    mut watch: Option<StreamLines>,
    last_output: Arc<Mutex<Instant>>,
    done: std::sync::mpsc::Sender<()>,
) {
    let mut chunk = [0u8; 8192];
    while let Ok(read) = from.read(&mut chunk) {
        if read == 0 {
            break;
        }
        let _ = to.write_all(&chunk[..read]);
        *last_output.lock().expect("no thread panicked holding it") = Instant::now();
        if let Some(all) = &all {
            all.lock()
                .expect("no thread panicked holding it")
                .extend_from_slice(&chunk[..read]);
        }
        if let Some(watch) = &mut watch {
            watch.feed(&chunk[..read]);
        }
    }
    if let Some(watch) = &mut watch
        && !watch.line.is_empty()
    {
        watch.end_line();
    }
    let _ = done.send(());
}

/// `run_in_group_within`, passing what the command prints on to this
/// process's own output as it arrives and keeping what <keep> asks for.
pub fn run_in_group_keeping(
    start: Command,
    command: &str,
    limit: Option<Duration>,
    keep: Keep,
) -> Result<Within> {
    run_group(start, command, limit, keep)
}

fn run_group(
    mut start: Command,
    command: &str,
    limit: Option<Duration>,
    keep: Keep,
) -> Result<Within> {
    if keep.anything() {
        start.stdout(std::process::Stdio::piped());
        start.stderr(std::process::Stdio::piped());
    }
    // The signals stay blocked until the group is known, so one sent while
    // the command starts is passed on rather than lost; the command starts
    // with them unblocked.
    let mut passed = unsafe { std::mem::zeroed::<libc::sigset_t>() };
    unsafe {
        libc::sigemptyset(&mut passed);
        for signal in STOP_SIGNALS {
            libc::sigaddset(&mut passed, signal);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &passed, std::ptr::null_mut());
    }
    end_on_stop_signals();
    let foreground = is_terminal_foreground();
    start.process_group(0);
    unsafe {
        start.pre_exec(move || {
            // The group exists by now (std makes it before this runs). The
            // terminal goes to it with SIGTTOU blocked, which a background
            // process needs for tcsetpgrp not to stop it.
            if foreground {
                give_terminal_to(libc::getpgrp());
            }
            libc::sigprocmask(libc::SIG_UNBLOCK, &passed, std::ptr::null_mut());
            // The queue's signal is for the waiter, not the build.
            let mut repoint = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut repoint);
            libc::sigaddset(&mut repoint, libc::SIGUSR1);
            libc::sigprocmask(libc::SIG_UNBLOCK, &repoint, std::ptr::null_mut());
            libc::signal(libc::SIGUSR1, libc::SIG_DFL);
            Ok(())
        });
    }
    // Taken back on every way out of here, a failed spawn included.
    let _terminal = TerminalReturn(foreground);
    if let Some(suspended) = &keep.suspended {
        suspended.wait_until_running()?;
    }
    let mut child = start.spawn().context(|| format!("running {command}"))?;
    let group = child.id() as i32;
    GROUP.store(group, Ordering::SeqCst);
    let (output_done, output_ended) = channel::<()>();
    let last_output = Arc::new(Mutex::new(Instant::now()));
    let mut copies = 0;
    let all = || keep.all.cloned();
    let watch = || keep.lines();
    if let Some(stdout) = child.stdout.take() {
        let (all, watch, done) = (all(), watch(), output_done.clone());
        let last_output = last_output.clone();
        std::thread::spawn(move || {
            copy_and_keep(
                stdout,
                crate::output::child_stdout(),
                all,
                watch,
                last_output,
                done,
            )
        });
        copies += 1;
    }
    if let Some(stderr) = child.stderr.take() {
        let (all, watch, done) = (all(), watch(), output_done.clone());
        let last_output = last_output.clone();
        std::thread::spawn(move || {
            copy_and_keep(
                stderr,
                crate::output::child_stderr(),
                all,
                watch,
                last_output,
                done,
            )
        });
        copies += 1;
    }
    drop(output_done);
    // A stop that came before the group was known stops it now, and so
    // does an install's wake of a wait for a host's display.
    if STOPPED.load(Ordering::SeqCst)
        || (DISPLAY_WAIT.load(Ordering::SeqCst) && INSTALL_WOKE.load(Ordering::SeqCst))
    {
        unsafe { libc::kill(-group, libc::SIGTERM) };
    }
    if let Some(signal) = stop_signal() {
        unsafe { libc::kill(-group, signal) };
    }
    // Dropping `ended` tells the watcher the command is over. A watcher that
    // stops the group returns once the group is empty or has had SIGKILL:
    // what the leader left behind gets the grace too, since a git among it
    // removes its lock files on SIGTERM, and SIGKILL before it has done so
    // leaves an index.lock that fails every later build in the checkout.
    let (ended, over) = channel::<()>();
    let timed_out = Arc::new(AtomicBool::new(false));
    let suspended = keep.suspended.clone();
    let overrun = keep.overrun.clone();
    let watcher = limit.map(|limit| {
        let timed_out = timed_out.clone();
        let last_output = last_output.clone();
        std::thread::spawn(move || {
            // Each output moves the end of the wait on, so the command stops
            // only once it has been quiet for <limit>. The time the job
            // stood still while a person's job had its cores is not quiet.
            loop {
                let last = *last_output.lock().expect("no thread panicked holding it");
                let quiet = match &suspended {
                    Some(suspended) => suspended.quiet_since(last),
                    None => last.elapsed(),
                };
                let Some(left) = limit.checked_sub(quiet).filter(|left| !left.is_zero()) else {
                    if let Some(overrun) = &overrun {
                        overrun.watch.stop(Stopped::Quiet((overrun.sample)()));
                    }
                    break;
                };
                let wait = match &overrun {
                    Some(overrun) if overrun.watch.check.is_some() => left.min(OVERRUN_EVERY),
                    _ => left,
                };
                if over.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                    return Ok(());
                }
                if let Some(overrun) = &overrun
                    && let Some(check) = &overrun.watch.check
                    && let Some(what) = check()
                {
                    let sampled = (overrun.sample)();
                    overrun
                        .watch
                        .stop(Stopped::Overrun(format!("{what}; {sampled}")));
                    break;
                }
            }
            timed_out.store(true, Ordering::SeqCst);
            stop_group(group, STOP_GRACE)
        })
    });
    unsafe { libc::sigprocmask(libc::SIG_UNBLOCK, &passed, std::ptr::null_mut()) };
    let waited = child.wait();
    drop(ended);
    for _ in 0..copies {
        if output_ended.recv_timeout(OUTPUT_GRACE).is_err() {
            break;
        }
    }
    let stopped = match watcher {
        Some(watcher) => watcher.join().expect("the watcher does not panic"),
        None => Ok(()),
    };
    let status = waited.context(|| format!("waiting for {command}"))?;
    // The group is gone with its leader's pid free to be reused: no later
    // signal may go to it.
    GROUP.store(0, Ordering::SeqCst);
    stopped?;
    match crate::fail::exit_code(status) {
        _ if timed_out.load(Ordering::SeqCst) => Ok(Within::TimedOut),
        0 => Ok(Within::Ran(Ran::Finished)),
        _ if STOPPED.load(Ordering::SeqCst) => Ok(Within::Ran(Ran::Stopped)),
        code => Err(Fail::Exit(code)),
    }
}

/// The script that prints the pid of each Gradle and Kotlin daemon that a
/// job of builds started, which carry the job's reservation id in their
/// environment: the person's own daemons carry none. The brackets keep the
/// script's own command line out of its match.
fn daemons_script() -> String {
    format!(
        "list=$(ps axeww -o pid=,command=) || exit 1\nprintf '%s\\n' \"$list\" | awk '/[G]radleDaemon|[K]otlinCompileDaemon/ && /{}=/ {{print $1}}'",
        crate::job_signal::VARIABLE
    )
}

/// The script that stops the daemons `daemons_script` prints.
fn stop_daemons_script() -> String {
    format!(
        "pids=$({}) || exit 1\n[ -z \"$pids\" ] || kill $pids",
        daemons_script()
    )
}

/// Whether a Gradle or Kotlin daemon of builds runs, asked with <run>.
pub fn gradle_daemons_run(run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<bool> {
    run(
        &daemons_script(),
        "looking for the Gradle daemons of builds",
    )
    .map(|pids| !pids.trim().is_empty())
}

/// Stops the Gradle and Kotlin daemons of builds with <run>, on a host where
/// the caller holds their lock exclusively, so no step uses them.
pub fn stop_gradle_daemons(run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<()> {
    run(&stop_daemons_script(), "stopping the unused Gradle daemons").map(|_| ())
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;
