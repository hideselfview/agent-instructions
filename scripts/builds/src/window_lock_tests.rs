use super::*;
use crate::places::Places;
use crate::reservations::{Job, Reservation, Things};
use crate::testing::Scratch;
use std::sync::mpsc::channel;
use std::time::Duration;

const SETTLE: Duration = Duration::from_millis(300);

/// The reservation of a job <what> that uses <host>'s windows with
/// <access>, waiting in line while it lacks them:
/// <announce> hears each line that says it waits.
fn window(
    places: &Places,
    host: &str,
    (what, access): (&str, Access),
    announce: &dyn Fn(String),
) -> Reservation {
    crate::reservations::reserve(
        places,
        &crate::reservations::Ask {
            request: crate::reservations::Request {
                job: Job::Xcodebuild,
                things: Things {
                    window: Some(access),
                    ..Things::default()
                },
                standing: crate::reservations::Standing::waits(
                    crate::reservations::Priority::Normal,
                ),
                hosts: &[crate::reservations::Capacity {
                    host: host.to_string(),
                    cores: 4,
                }],
                preferred: None,
            },
            what,
            worktree: None,
            rule: crate::reservations::Rule::named(crate::reservations::Rule::DEFAULT_NAME)
                .unwrap(),
        },
        announce,
    )
    .unwrap()
}

#[test]
fn two_shot_captures_share_a_host_and_a_focus_run_waits_for_both() {
    let scratch = Scratch::new("window-shared-display");
    let places = scratch.places();
    let shared = || {
        window(&places, "m1", ("window shots", Access::Shared), &|said| {
            panic!("{said}")
        })
    };
    let first = shared();
    let second = shared();
    let (waiting, announced) = channel();
    let (acquired, held) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _focus = window(&places, "m1", ("focus shots", Access::Exclusive), &|_| {
                waiting.send(()).unwrap()
            });
            acquired.send(()).unwrap();
        });
        announced.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(first);
        assert!(
            crate::flock::try_lock_creating(&places.app_window_lock_file("m1"), libc::LOCK_EX)
                .unwrap()
                .is_none(),
            "an exclusive run cannot take the display while a shared capture holds it"
        );
        assert!(held.try_recv().is_err(), "the focus run still waits");
        drop(second);
        held.recv_timeout(Duration::from_secs(10)).unwrap();
    });
}

/// Runs the case both tests below name on <host>.
fn runs_take_the_display_in_the_order_they_began_to_wait(host: &str) {
    let scratch = Scratch::new("window-order");
    let places = scratch.places();
    let first = window(&places, host, ("shots", Access::Shared), &|_| ());
    let (taken, order) = channel();
    std::thread::scope(|scope| {
        for (name, access) in [("ui tests", Access::Exclusive), ("shots", Access::Shared)] {
            let (announced, waiting) = channel();
            let taken = taken.clone();
            let places = &places;
            scope.spawn(move || {
                let held = window(places, host, (name, access), &|_| {
                    announced.send(()).unwrap()
                });
                taken.send(name).unwrap();
                drop(held);
            });
            // The run joined the line and found the display held before the
            // next one begins to wait.
            waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        assert!(
            order.recv_timeout(SETTLE).is_err(),
            "a run took the display while the first capture held it"
        );
        drop(first);
        let names: Vec<&str> = (0..2)
            .map(|_| order.recv_timeout(Duration::from_secs(10)).unwrap())
            .collect();
        assert_eq!(names, ["ui tests", "shots"], "on {host}");
    });
}

/// A shared capture holds the display, an exclusive run begins to wait, and
/// then a second shared capture begins to wait: the second takes the display
/// only after the exclusive run has had it, on a remote host.
#[test]
fn runs_take_a_remote_hosts_display_in_the_order_they_began_to_wait() {
    runs_take_the_display_in_the_order_they_began_to_wait("m1");
}

/// The same order on this Mac.
#[test]
fn runs_take_this_macs_display_in_the_order_they_began_to_wait() {
    runs_take_the_display_in_the_order_they_began_to_wait(crate::host::LOCAL);
}
