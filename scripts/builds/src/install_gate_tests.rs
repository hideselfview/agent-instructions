use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use super::*;
use crate::testing::Scratch;

fn holds(entered: Entered<Use>) -> Use {
    match entered {
        Entered::Start(held) => held,
        Entered::RunAgain => panic!("the gate is open, so the command holds a use"),
    }
}

/// What a thread of the test tells the test.
#[derive(Debug, PartialEq)]
enum Event {
    /// The line the code under test gave its `say`.
    Said(String),
    /// What it returned: that the gates are closed, or that the command must
    /// run again or may go on.
    Done(bool),
}

/// How long a test waits for an event that must come before it fails: the
/// event, not this time, tells the test that something happened.
const PATIENCE: Duration = Duration::from_secs(30);

fn next(events: &Receiver<Event>) -> Event {
    events.recv_timeout(PATIENCE).expect("the event comes")
}

fn said(line: &str) -> Event {
    Event::Said(line.to_string())
}

/// Runs `close` on a thread, which sends each line `close` gives its `say`,
/// then `Done(true)` once it has closed both gates.
fn closing(places: &Places) -> (std::thread::JoinHandle<Closed>, Receiver<Event>) {
    let (events, received) = channel();
    let places = places.clone();
    let closer = std::thread::spawn(move || {
        let say = &mut |line| events.send(Event::Said(line)).unwrap();
        let closed = begin(&places, say)
            .unwrap()
            .close(false, &|_| (), say)
            .unwrap();
        events.send(Event::Done(true)).unwrap();
        closed
    });
    (closer, received)
}

fn active(places: &Places) -> Waiting {
    match waiting(places).unwrap() {
        InstallRead::Active(waiting) => waiting,
        read => panic!("expected an active install, got {read:?}"),
    }
}

fn count(dir: &Path) -> usize {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries.count(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => panic!("listing {}: {error}", dir.display()),
    }
}

#[test]
fn while_install_waits_for_a_command_use_connections_still_open_and_install_waits_for_them_next() {
    let scratch = Scratch::new("install-gate");
    let places = scratch.places();
    let quiet = &mut |_: &str| {};
    let hook_run = holds(enter_for_life(&places, 11, "checks run", "10:00:00", quiet).unwrap());
    let (closer, install) = closing(&places);
    assert_eq!(
        next(&install),
        said("waiting for process 11, builds checks run, since 10:00:00"),
        "install closed the commands gate and waits for the hook run"
    );
    // A hook run that starts now waits at the closed gate.
    let (events, hook_run_2) = channel();
    let waiter = {
        let places = places.clone();
        std::thread::spawn(move || {
            let entered = enter_for_life(&places, 13, "checks run", "10:00:02", &mut |line| {
                events.send(Event::Said(line.to_string())).unwrap()
            })
            .unwrap();
            events
                .send(Event::Done(matches!(entered, Entered::RunAgain)))
                .unwrap();
        })
    };
    assert_eq!(next(&hook_run_2), said(RUNS_AGAIN));
    assert_eq!(active(&places).blocked, [13]);
    // A command that takes a use per connection starts, and its two
    // connections share one use.
    let Entered::Start(listing) = PerConnection::enter(
        places.clone(),
        12,
        "item list",
        "10:00:01",
        None,
        &mut |line| panic!("the connections gate is open: {line}"),
    )
    .unwrap() else {
        panic!("the connections gate is open");
    };
    let first = listing.take().unwrap();
    let second = listing.take().unwrap();
    assert_eq!(count(&Kind::Connection.uses(&places)), 1);
    drop(hook_run);
    assert_eq!(
        next(&install),
        said("waiting for process 12, builds item list, since 10:00:01"),
        "install closed the connections gate and waits for the open connections"
    );
    drop(first);
    assert!(
        holds_use(&places, Kind::Connection, 12),
        "one connection is open, so its use holds"
    );
    drop(second);
    assert_eq!(next(&install), Event::Done(true));
    let closed = closer.join().unwrap();
    // With both gates closed, a connection waits until install ends.
    let (events, opener_events) = channel();
    let opener = {
        let places = places.clone();
        std::thread::spawn(move || {
            let listing = PerConnection::new(places, 14, "item list", "10:00:03").unwrap();
            let taken = listing
                .take_saying(&mut |line| events.send(Event::Said(line.to_string())).unwrap())
                .map(drop);
            events.send(Event::Done(taken.is_ok())).unwrap();
        })
    };
    assert_eq!(
        next(&opener_events),
        said("builds install moves the stores: this command waits until it finishes")
    );
    assert_eq!(active(&places).blocked, [13, 14]);
    drop(closed);
    assert_eq!(
        next(&hook_run_2),
        Event::Done(true),
        "the hook run runs again"
    );
    assert_eq!(next(&opener_events), Event::Done(true));
    waiter.join().unwrap();
    opener.join().unwrap();
    // Every use ended, so the next install waits for none and removes their
    // files.
    let mut lines = Vec::new();
    let say = &mut |line| lines.push(line);
    drop(
        begin(&places, say)
            .unwrap()
            .close(false, &|_| (), say)
            .unwrap(),
    );
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(count(&Kind::Command.uses(&places)), 0);
    assert_eq!(count(&Kind::Connection.uses(&places)), 0);
}

/// Whether process <pid> holds its use of <kind>.
fn holds_use(places: &Places, kind: Kind, pid: u32) -> bool {
    let path = kind.uses(places).join(pid.to_string());
    crate::flock::is_held(&path).unwrap()
}

/// A second install waits for the first to put its program on PATH, says
/// so, and begins once the first drops its lock, whether the first closed
/// the gates or not.
#[test]
fn a_second_install_waits_for_the_first() {
    let scratch = Scratch::new("install-gate-second");
    let places = scratch.places();
    let quiet = &mut |line: String| panic!("no install or use to wait for: {line}");
    let second = |places: &Places| {
        let (events, received) = channel();
        let places = places.clone();
        let install = std::thread::spawn(move || {
            let installing =
                begin(&places, &mut |line| events.send(Event::Said(line)).unwrap()).unwrap();
            events.send(Event::Done(true)).unwrap();
            installing
        });
        (install, received)
    };
    let first = begin(&places, quiet).unwrap();
    let (install, events) = second(&places);
    assert_eq!(
        next(&events),
        said("another builds install runs: waiting for it")
    );
    drop(first);
    assert_eq!(next(&events), Event::Done(true));
    let closed = install
        .join()
        .unwrap()
        .close(false, &|_| (), quiet)
        .unwrap();
    let (install, events) = second(&places);
    assert_eq!(
        next(&events),
        said("another builds install runs: waiting for it")
    );
    drop(closed);
    assert_eq!(next(&events), Event::Done(true));
    drop(install.join().unwrap());
}

#[test]
fn the_file_of_a_use_whose_process_died_holds_no_install() {
    let scratch = Scratch::new("install-gate-dead");
    let places = scratch.places();
    for kind in [Kind::Command, Kind::Connection] {
        std::fs::create_dir_all(kind.uses(&places)).unwrap();
        std::fs::write(
            kind.uses(&places).join("99"),
            "process 99, builds item list, since 09:00:00\n",
        )
        .unwrap();
    }
    let mut said = Vec::new();
    let say = &mut |line| said.push(line);
    let closed = begin(&places, say)
        .unwrap()
        .close(false, &|_| (), say)
        .unwrap();
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(count(&Kind::Command.uses(&places)), 0);
    assert_eq!(count(&Kind::Connection.uses(&places)), 0);
    drop(closed);
}

/// A command that holds a use for a stretch of its life, as a landing does,
/// takes it at the gate, and sees an install that moved the stores since the
/// command started.
#[test]
fn a_held_use_sees_an_install_that_ran_before_it_took_it() {
    let scratch = Scratch::new("install-gate-held");
    let places = scratch.places();
    let landing = |pid: u32| PerConnection::new(places.clone(), pid, "land", "10:00:00").unwrap();
    let waiting = landing(21);
    let holding = landing(22);
    let held = holding.hold().unwrap();
    assert!(holds_use(&places, Kind::Command, 22));
    assert!(
        holding.take().unwrap().is_none(),
        "its connections take no use of their own"
    );
    assert!(!holding.install_ran().unwrap());
    drop(held);
    // An install runs before the other landing takes its use.
    drop(
        begin(&places, &mut |_| {})
            .unwrap()
            .close(false, &|_| (), &mut |_| {})
            .unwrap(),
    );
    let held = waiting.hold().unwrap();
    assert!(
        waiting.install_ran().unwrap(),
        "the landing runs the installed builds in its place"
    );
    drop(held);
    // The installed builds, run again, finds no install since it started.
    assert!(!landing(21).install_ran().unwrap());
}

/// An app build's lane holds no use while it is out of the core ledger, so an install that
/// moves the stores waits for no lane's steps; the lane then sees that the
/// install ran when it writes its run (handed_runs.rs).
#[test]
fn an_install_waits_for_no_app_build_lane() {
    let scratch = Scratch::new("install-gate-lane");
    let places = scratch.places();
    let building = PerConnection::new(
        places.clone(),
        23,
        "app-build demo --lane mac main",
        "10:00:00",
    )
    .unwrap();
    let mut said = Vec::new();
    let say = &mut |line| said.push(line);
    drop(
        begin(&places, say)
            .unwrap()
            .close(false, &|_| (), say)
            .unwrap(),
    );
    assert!(said.is_empty(), "install waited for the lane: {said:?}");
    assert!(building.install_ran().unwrap());
}

/// A use removes its file when it ends, whether it lasts a command's life or
/// one connection.
#[test]
fn a_use_removes_its_file_when_it_ends() {
    let scratch = Scratch::new("install-gate-own-file");
    let places = scratch.places();
    let quiet = &mut |_: &str| {};
    let hook_run = holds(enter_for_life(&places, 31, "checks run", "10:00:00", quiet).unwrap());
    assert_eq!(count(&Kind::Command.uses(&places)), 1);
    drop(hook_run);
    assert_eq!(count(&Kind::Command.uses(&places)), 0);
    let listing = PerConnection::new(places.clone(), 32, "item list", "10:00:01").unwrap();
    let connection = listing.take().unwrap();
    assert_eq!(count(&Kind::Connection.uses(&places)), 1);
    drop(connection);
    assert_eq!(count(&Kind::Connection.uses(&places)), 0);
}

/// An install that waits for no use removes the file of each use whose
/// process died, and leaves the file of each use that is held.
#[test]
fn an_install_that_waits_for_no_use_removes_only_the_files_of_ended_uses() {
    let scratch = Scratch::new("install-gate-ended");
    let places = scratch.places();
    for kind in [Kind::Command, Kind::Connection] {
        std::fs::create_dir_all(kind.uses(&places)).unwrap();
        std::fs::write(
            kind.uses(&places).join("98"),
            "process 98, builds item list, since 09:00:00\n",
        )
        .unwrap();
    }
    let quiet = &mut |_: &str| {};
    let hook_run = holds(enter_for_life(&places, 33, "checks run", "10:00:00", quiet).unwrap());
    let listing = PerConnection::new(places.clone(), 34, "item list", "10:00:01").unwrap();
    let connection = listing.take().unwrap();
    begin(&places, &mut |line| {
        panic!("no install to wait for: {line}")
    })
    .unwrap()
    .remove_ended_uses()
    .unwrap();
    assert!(!Kind::Command.uses(&places).join("98").exists());
    assert!(!Kind::Connection.uses(&places).join("98").exists());
    assert!(holds_use(&places, Kind::Command, 33));
    assert!(holds_use(&places, Kind::Connection, 34));
    drop(connection);
    drop(hook_run);
}

/// A use file's path names the file only while no process removed it or
/// made another file there.
#[test]
fn a_path_names_its_file_until_the_file_is_removed_or_replaced() {
    let scratch = Scratch::new("install-gate-names");
    let path = scratch.dir.join("40");
    let file = open(&path).unwrap();
    assert!(names(&file, &path).unwrap());
    std::fs::remove_file(&path).unwrap();
    assert!(!names(&file, &path).unwrap());
    let again = open(&path).unwrap();
    assert!(!names(&file, &path).unwrap());
    assert!(names(&again, &path).unwrap());
}

/// `waiting` reads nothing while no install runs, then the gate a running
/// install closed and each use it waits for, in turn, without taking a use
/// or holding the install up.
#[test]
fn waiting_names_each_use_a_running_install_waits_for() {
    let scratch = Scratch::new("install-gate-waiting");
    let places = scratch.places();
    assert_eq!(
        waiting(&places).unwrap(),
        InstallRead::Idle,
        "no install ever ran"
    );
    let quiet = &mut |_: &str| {};
    let hook_run = holds(enter_for_life(&places, 11, "checks run", "10:00:00", quiet).unwrap());
    let listing = PerConnection::new(places.clone(), 12, "item list", "10:00:01").unwrap();
    let connection = listing.take().unwrap();
    assert_eq!(
        waiting(&places).unwrap(),
        InstallRead::Idle,
        "no install runs"
    );
    let (closer, install) = closing(&places);
    assert_eq!(
        next(&install),
        said("waiting for process 11, builds checks run, since 10:00:00")
    );
    assert_eq!(
        waiting(&places).unwrap(),
        InstallRead::Active(Waiting {
            installer: std::process::id() as i32,
            held: vec![11],
            blocked: Vec::new(),
        })
    );
    drop(hook_run);
    assert_eq!(
        next(&install),
        said("waiting for process 12, builds item list, since 10:00:01")
    );
    assert_eq!(
        waiting(&places).unwrap(),
        InstallRead::Active(Waiting {
            installer: std::process::id() as i32,
            held: vec![12],
            blocked: Vec::new(),
        })
    );
    drop(connection);
    assert_eq!(next(&install), Event::Done(true));
    let closed = closer.join().unwrap();
    assert_eq!(
        active(&places).held,
        Vec::<i32>::new(),
        "install moves the stores with both gates closed and no use left"
    );
    drop(closed);
    // A child process that another test forks while the locks are held keeps
    // them until it calls exec, so wait for each lock to free before reading.
    drop(begin(&places, &mut |_| {}).unwrap());
    assert!(matches!(
        PerConnection::enter(places.clone(), 16, "item list", "10:00:05", None, quiet).unwrap(),
        Entered::Start(_)
    ));
    drop(holds(
        enter_for_life(&places, 15, "checks run", "10:00:04", quiet).unwrap(),
    ));
    assert_eq!(
        waiting(&places).unwrap(),
        InstallRead::Idle,
        "install ended"
    );
}

#[test]
fn health_can_read_the_lock_holder_while_an_install_prepares_its_gates() {
    let scratch = Scratch::new("install-lock-holder");
    let places = scratch.places();
    let installing = begin(&places, &mut |_| {}).unwrap();
    assert_eq!(active(&places).installer, std::process::id() as i32);
    drop(installing);
    assert_eq!(waiting(&places).unwrap(), InstallRead::Idle);
}

#[test]
fn health_distinguishes_an_install_handoff_from_an_idle_lock() {
    let scratch = Scratch::new("install-lock-handoff");
    let places = scratch.places();
    let path = install_lock(&places);
    let file = open(&path).unwrap();
    lock(&file, libc::LOCK_EX, &path).unwrap();
    assert_eq!(waiting(&places).unwrap(), InstallRead::Handoff);
}

/// An install that runs while an app build waits for its lanes waits for no
/// use of the build, and the lane that starts meanwhile waits at the closed
/// gate until the install ends, then runs on its parent's programs.
#[test]
fn an_app_build_lane_that_starts_during_an_install_waits_for_it_and_runs() {
    let scratch = Scratch::new("install-lane-parent");
    let places = scratch.places();
    let quiet = &mut |_: &str| {};
    let Entered::Start(parent) =
        PerConnection::enter(places.clone(), 21, "app-build", "10:00:00", None, quiet).unwrap()
    else {
        panic!("the connections gate is open");
    };
    let parent_generation = parent.generation;
    // The parent has no connection open while it waits for its lanes.
    let (closer, install) = closing(&places);
    assert_eq!(next(&install), Event::Done(true));
    let closed = closer.join().unwrap();
    let (events, lane) = channel();
    let starter = {
        let places = places.clone();
        std::thread::spawn(move || {
            let entered = PerConnection::enter(
                places,
                22,
                "app-build lane",
                "10:00:01",
                Some(parent_generation),
                &mut |line| events.send(line.to_string()).unwrap(),
            );
            let Ok(Entered::Start(lane)) = entered else {
                panic!("the lane starts");
            };
            lane
        })
    };
    assert_eq!(
        lane.recv_timeout(PATIENCE).unwrap(),
        WAITS_FOR_MOVE,
        "the lane waits for the install"
    );
    drop(closed);
    let lane = starter.join().unwrap();
    assert!(
        lane.install_ran().unwrap(),
        "the lane counts the install that ran since its parent started"
    );
    assert!(lane.take().unwrap().is_some());
}

#[test]
fn a_process_with_a_connection_open_cannot_wait_for_its_lanes() {
    let scratch = Scratch::new("install-lane-no-connection");
    let per_connection = PerConnection::new(scratch.places(), 41, "app-build", "10:00:00").unwrap();
    per_connection.require_no_connection("its lanes").unwrap();
    let connection = per_connection.take().unwrap().unwrap();
    let said = per_connection
        .require_no_connection("its lanes")
        .unwrap_err()
        .text();
    assert!(
        said.contains("store connection open while it waits for its lanes"),
        "{said}"
    );
    drop(connection);
    per_connection.require_no_connection("its lanes").unwrap();
}

#[test]
fn a_stop_signal_ends_a_wait_at_a_closed_gate() {
    let scratch = Scratch::new("install-gate-stopped");
    let places = scratch.places();
    let (closer, install) = closing(&places);
    assert_eq!(next(&install), Event::Done(true));
    let closed = closer.join().unwrap();
    crate::lock::end_on_stop_signals();
    let (events, waiter) = channel();
    let waiting = {
        let places = places.clone();
        std::thread::spawn(move || {
            let listing = PerConnection::new(places, 51, "item list", "10:00:00").unwrap();
            let taken = listing.take_saying(&mut |line| events.send(Ok(line.to_string())).unwrap());
            events
                .send(Err(taken.err().map(|fault| fault.text())))
                .unwrap();
        })
    };
    assert_eq!(
        waiter.recv_timeout(PATIENCE).unwrap(),
        Ok(WAITS_FOR_MOVE.to_string())
    );
    let sent = std::time::Instant::now();
    // kill() sends the signal to the process, as a supervisor's does.
    assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGTERM) }, 0);
    let ended = waiter.recv_timeout(Duration::from_secs(1)).unwrap();
    let said = ended.unwrap_err().expect("the wait fails");
    assert!(
        said.contains("stopped on SIGTERM while it waited for the lock on"),
        "{said}"
    );
    assert!(sent.elapsed() < Duration::from_secs(1));
    waiting.join().unwrap();
    drop(closed);
}

/// A state use fails on a state that an install stamped with another format,
/// so no process reads a stored file in a shape it does not know.
#[test]
fn a_state_use_fails_on_a_state_of_another_format() {
    let scratch = Scratch::new("state-format");
    let places = scratch.places();
    let say = &mut |line: &str| panic!("the gate is open: {line}");
    std::fs::create_dir_all(places.install_dir()).unwrap();
    stamp_this_format(&places).unwrap();
    drop(enter_state(&places, 5, "cargo test", "10:00:00", say).unwrap());
    std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
    let said = enter_state(&places, 5, "cargo test", "10:00:00", say)
        .unwrap_err()
        .text();
    assert!(
        said.contains(&format!(
            "is in format 0, and this builds reads format {FORMAT}"
        )) && said.contains("run the command again"),
        "{said}"
    );
}

/// A host whose state has no stamp counts as the first format, and cannot run
/// a builds command that reads state; `host setup-here` reads none and moves
/// the host through `move_host_state` first.
#[test]
fn a_host_of_the_earlier_format_takes_the_new_builds_through_setup_here() {
    use crate::command::{Command, host};
    assert!(!Command::Host(host::SetupHere).reads_state());
    assert!(Command::Host(host::List).reads_state());
    let scratch = Scratch::new("host-format");
    let places = scratch.places();
    let say = &mut |line: &str| panic!("the gate is open: {line}");
    assert!(enter_state(&places, 5, "cargo test", "10:00:00", say).is_err());
    crate::install::move_host_state(&places, &mut |line| panic!("the host waits: {line}")).unwrap();
    drop(enter_state(&places, 5, "cargo test", "10:00:00", say).unwrap());
    // A host in the new format moves again with no wait.
    crate::install::move_host_state(&places, &mut |line| panic!("the host waits: {line}")).unwrap();
}

/// The use of the app build lane <what> of process <pid>, which starts
/// while the lanes gate is open.
fn lane_use(places: &Places, pid: u32, what: &str) -> Arc<LaneState> {
    match enter_lane(places.clone(), pid, what, "10:00:00").unwrap() {
        StateEntry::Use(lane) => lane,
        StateEntry::Covered(holder) => panic!("process {holder} covers the lane"),
    }
}

/// An install that changes the state's format waits for a lane that runs a
/// step, and for none that waits in its queue for a checkout. The queued lane
/// then fails, asking for the app build again, since its program cannot read
/// the moved state.
#[test]
fn a_format_install_waits_for_a_running_lane_and_not_a_queued_one() {
    let scratch = Scratch::new("install-gate-queued-lane");
    let places = scratch.places();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    stamp_this_format(&places).unwrap();
    let running = lane_use(&places, 31, "app-build demo --lane mac main");
    let queued = lane_use(&places, 32, "app-build demo --lane android main");
    let failed = while_queued(Some(&*queued), |queued| {
        let (events, heard) = channel();
        let installing = places.clone();
        let install = std::thread::spawn(move || {
            let say = &mut |line| events.send(Event::Said(line)).unwrap();
            let woken = std::cell::RefCell::new(Vec::new());
            let wake = |pid| woken.borrow_mut().push(pid);
            let closed = begin(&installing, say)
                .unwrap()
                .close(true, &wake, say)
                .unwrap();
            assert_eq!(
                woken.into_inner(),
                [31],
                "the install wakes the running lane, and the queued one holds no use"
            );
            events.send(Event::Done(true)).unwrap();
            closed
        });
        let mut lines = Vec::new();
        loop {
            match next(&heard) {
                Event::Said(line) if line.contains("process 31") => break,
                Event::Said(line) => lines.push(line),
                Event::Done(_) => panic!("the install waited for no running lane: {lines:?}"),
            }
        }
        drop(running);
        while let Event::Said(line) = next(&heard) {
            lines.push(line);
        }
        assert!(
            lines.iter().all(|line| !line.contains("process 32")),
            "the install waited for the queued lane: {lines:?}"
        );
        // The install moves the state to another format, then opens the gates.
        std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
        drop(install.join().unwrap());
        // The lane's next round of reads, in which it would take a checkout.
        let round = queued.round()?;
        Ok(((), round))
    })
    .unwrap_err()
    .text();
    assert!(
        failed.contains("while this command waited")
            && failed.contains("run `builds app-build demo --lane"),
        "{failed}"
    );
}

/// The round of reads in which a lane takes its checkout's lock is the lane's
/// use from then on: an install that closes the state gate meanwhile waits
/// for the lane, so it never moves the state while the lane holds a checkout
/// and no use.
#[test]
fn a_lane_keeps_the_use_of_the_round_that_took_its_checkout() {
    let scratch = Scratch::new("install-gate-kept-round");
    let places = scratch.places();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    stamp_this_format(&places).unwrap();
    let lane = lane_use(&places, 41, "app-build demo --lane mac main");
    let (events, heard) = channel();
    let install = while_queued(Some(&*lane), |queued| {
        let round = queued.round()?;
        let installing = places.clone();
        let install = std::thread::spawn(move || {
            let say = &mut |line| events.send(Event::Said(line)).unwrap();
            let closed = begin(&installing, say)
                .unwrap()
                .close(true, &|_| (), say)
                .unwrap();
            events.send(Event::Done(true)).unwrap();
            drop(closed);
        });
        assert_eq!(
            next(&heard),
            said("waiting for process 41, builds app-build demo --lane mac main, since 10:00:00")
        );
        Ok((install, round))
    })
    .unwrap();
    assert!(
        heard.try_recv().is_err(),
        "the install went on while the lane held its checkout"
    );
    drop(lane);
    assert_eq!(next(&heard), Event::Done(true));
    install.join().unwrap();
}

/// A builds command that a lane's step starts finds the state gate closed
/// while the lane, its ancestor, holds a state use: it runs under that use
/// and waits for nothing, though a script cleared its environment, since the
/// install waits for the lane.
#[test]
fn a_command_under_a_lane_runs_at_a_closed_state_gate() {
    let scratch = Scratch::new("install-gate-covered");
    let places = scratch.places();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    stamp_this_format(&places).unwrap();
    // The test's parent stands for the lane.
    let lane = unsafe { libc::getppid() } as u32;
    let _lane_use = lane_use(&places, lane, "app-build demo --lane mac main");
    let gate = crate::flock::lock_creating(&Kind::State.gate(&places), libc::LOCK_EX).unwrap();
    let entered = enter_state(
        &places,
        std::process::id(),
        "cargo build",
        "10:01:00",
        &mut |line| panic!("the command waited: {line}"),
    )
    .unwrap();
    assert!(
        matches!(entered, StateEntry::Covered(holder) if holder == lane as i32),
        "{entered:?}"
    );
    drop(gate);
}

/// An install that changes the format waits for a lane that runs a step with
/// only the lanes gate closed: a hook run, a landing's use and a command that
/// reads the state start meanwhile and wait for nothing, and a lane that
/// starts waits. Once the running lane ends, the install waits for those
/// uses, and the lane that waited fails, asking for the app build again.
#[test]
fn a_format_install_holds_no_command_but_a_lane_while_a_lane_runs() {
    let scratch = Scratch::new("install-gate-lanes-first");
    let places = scratch.places();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    stamp_this_format(&places).unwrap();
    let running = lane_use(&places, 51, "app-build demo --lane mac main");
    let (events, heard) = channel();
    let install = {
        let places = places.clone();
        std::thread::spawn(move || {
            let say = &mut |line| events.send(Event::Said(line)).unwrap();
            let closed = begin(&places, say)
                .unwrap()
                .close(true, &|_| (), say)
                .unwrap();
            // The install moves the state to another format.
            std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
            events.send(Event::Done(true)).unwrap();
            drop(closed);
        })
    };
    assert_eq!(
        next(&heard),
        said("waiting for process 51, builds app-build demo --lane mac main, since 10:00:00")
    );
    let quiet = &mut |line: &str| panic!("the command waited: {line}");
    let hook_run = holds(enter_for_life(&places, 52, "checks run", "10:01:00", quiet).unwrap());
    let landing = PerConnection::new(places.clone(), 53, "land", "10:01:01").unwrap();
    let landing_use = landing.hold().unwrap();
    let cargo = match enter_state(&places, 54, "cargo test", "10:01:02", quiet).unwrap() {
        StateEntry::Use(held) => held,
        StateEntry::Covered(holder) => panic!("process {holder} covers the command"),
    };
    // A lane that starts now waits at the lanes gate: the install says no
    // wait for it, and it reads the moved state once the install ends.
    let starter = {
        let places = places.clone();
        std::thread::spawn(move || {
            enter_lane(places, 55, "app-build demo --lane ios main", "10:01:03")
                .map(drop)
                .unwrap_err()
                .text()
        })
    };
    drop(running);
    assert_eq!(
        next(&heard),
        said("waiting for process 52, builds checks run, since 10:01:00")
    );
    drop(hook_run);
    assert_eq!(
        next(&heard),
        said("waiting for process 53, builds land, since 10:01:01")
    );
    drop(landing_use);
    assert_eq!(
        next(&heard),
        said("waiting for process 54, builds cargo test, since 10:01:02")
    );
    drop(cargo);
    assert_eq!(next(&heard), Event::Done(true));
    install.join().unwrap();
    let failed = starter.join().unwrap();
    assert!(
        failed.contains("while this command waited")
            && failed.contains("run `builds app-build demo --lane"),
        "{failed}"
    );
}
