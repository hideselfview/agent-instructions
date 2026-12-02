use super::*;
use crate::host::LOCAL;
use crate::host_band::Band;
use crate::host_memory::{Memory, Pressure};

fn host(name: &str, speed: Option<f64>) -> Host {
    Host {
        band: None,
        name: name.to_string(),
        target: (name != LOCAL).then(|| format!("u@{name}")),
        cores: 10,
        speed,
    }
}

/// A probe of a host with 10 cores whose 5-minute load is <five>, with 1- and
/// 15-minute loads that would judge the host otherwise.
fn loaded(five: f64) -> std::result::Result<Probe, String> {
    Ok(Probe {
        platform: crate::host_platform::Platform::here(),
        memory: crate::host_memory::Memory::at_rest(),
        cores: 10,
        load: [30.0, five, 0.0],
        free_kib: 100,
        cpu_idle_percent: 100.0,
        git_fails: None,
        nextest: crate::cargo_program::Has::Nothing,
        mutants: crate::cargo_program::Has::Nothing,
        node: crate::cargo_program::Has::Nothing,
        processes: crate::proc_limit::ProcessUse {
            count: 100,
            limit: 10_000,
        },
    })
}

/// The load part of a line: <five> on 10 cores, against <band>, with the CPU
/// half idle and memory at rest.
fn load(five: &str, band: &str) -> String {
    format!(
        "its 5-minute load is {five} on 10 cores, against a band of {band}; CPU 50% idle; memory pressure normal, 80% free, swap 0M used"
    )
}

/// <host> with a band of <low> to <high>.
fn banded(mut host: Host, low: f64, high: f64) -> Host {
    host.band = Some(Band { low, high });
    host
}

/// <hosts>, each with its CPU half idle.
fn measured(hosts: &[(Host, std::result::Result<Probe, String>)]) -> Vec<Measured> {
    hosts
        .iter()
        .map(|(host, probe)| Measured {
            host: host.clone(),
            probe: probe.clone(),
            idle: Ok(50.0),
        })
        .collect()
}

/// A queue of <ready> items that can start, and none that run or wait.
fn ready(ready: usize) -> Queue {
    Queue {
        ready,
        ..Queue::default()
    }
}

fn lines(hosts: &[(Host, std::result::Result<Probe, String>)], queue: Queue) -> Vec<String> {
    lines_of(&measured(hosts), queue)
}

fn lines_of(hosts: &[Measured], queue: Queue) -> Vec<String> {
    findings(hosts, queue, 50)
        .iter()
        .map(Advice::line)
        .collect()
}

/// The end of a line for an idle host while the queue holds open work.
const FIND: &str = "find what holds the work back and fix it (builds help workflow, DISPATCH)";

const DEFAULT_BAND: &str = "7.5 to 12.5";

/// A host with no band is under it while its 5-minute load is under three
/// quarters of its cores, and while the queue holds open work health names
/// the host and the queue, and says to find what holds the work back.
#[test]
fn a_host_under_its_band_while_items_are_ready_asks_to_find_what_holds_them() {
    let hosts = [
        (host(LOCAL, Some(1.0)), loaded(2.0)),
        (host("m1", Some(0.8)), loaded(7.4)),
    ];
    assert_eq!(
        lines(&hosts, ready(3)),
        [
            format!(
                "this Mac is under its band while the queue holds 3 open items (3 ready): {}; {FIND}",
                load("2.0", DEFAULT_BAND)
            ),
            format!(
                "host m1 is under its band while the queue holds 3 open items (3 ready): {}; {FIND}",
                load("7.4", DEFAULT_BAND)
            ),
        ]
    );
    assert_eq!(
        lines(&[(host("m1", Some(0.8)), loaded(2.0))], ready(1)),
        [format!(
            "host m1 is under its band while the queue holds 1 open item (1 ready): {}; {FIND}",
            load("2.0", DEFAULT_BAND)
        )]
    );
}

/// Items that run or wait leave the hosts' cores as much to do as items that
/// are ready: an idle host while the queue holds any of them is a fault, and
/// its line counts each kind that the queue holds.
#[test]
fn a_host_under_its_band_while_items_run_or_wait_asks_to_find_what_holds_them() {
    let hosts = [(host("m1", Some(0.8)), loaded(2.0))];
    let running = Queue {
        running: 3,
        ..Queue::default()
    };
    assert_eq!(
        lines(&hosts, running),
        [format!(
            "host m1 is under its band while the queue holds 3 open items (3 running): {}; {FIND}",
            load("2.0", DEFAULT_BAND)
        )]
    );
    let mixed = Queue {
        running: 2,
        ready: 0,
        waiting: 1,
    };
    assert_eq!(
        lines(&hosts, mixed),
        [format!(
            "host m1 is under its band while the queue holds 3 open items (2 running, 1 waiting): {}; {FIND}",
            load("2.0", DEFAULT_BAND)
        )]
    );
}

/// An empty queue needs nothing, and a host loaded inside its band needs
/// nothing either.
#[test]
fn a_host_under_its_band_with_an_empty_queue_or_inside_it_needs_nothing() {
    assert!(lines(&[(host(LOCAL, Some(1.0)), loaded(0.0))], ready(0)).is_empty());
    let busy = [
        (host(LOCAL, Some(1.0)), loaded(7.5)),
        (host("m1", Some(0.8)), loaded(12.5)),
    ];
    assert!(lines(&busy, ready(4)).is_empty());
}

/// A host whose 5-minute load is over its band is over it, whether or not
/// the queue holds work, and holds the queue back when no other host that takes
/// cargo work is under its band.
#[test]
fn a_host_over_its_band_asks_to_start_nothing_new() {
    let hosts = [
        (host(LOCAL, Some(1.0)), loaded(12.6)),
        (host("m1", Some(0.8)), loaded(9.0)),
    ];
    let said = format!(
        "this Mac is over its band: {}; start nothing new, except builds items, which this does not hold back",
        load("12.6", DEFAULT_BAND)
    );
    assert_eq!(lines(&hosts, ready(2)), std::slice::from_ref(&said));
    assert_eq!(lines(&hosts, ready(0)), [said]);
}

/// This Mac over its band while m1 is under its own: builds cargo sends the
/// work to m1, so health names m1's idle cores and does not hold the
/// queue.
#[test]
fn a_host_over_its_band_holds_nothing_back_while_another_host_is_under_its_band() {
    let hosts = [
        (host(LOCAL, Some(1.0)), loaded(12.6)),
        (host("m1", Some(0.8)), loaded(2.0)),
    ];
    assert_eq!(
        lines(&hosts, ready(2)),
        [
            format!(
                "this Mac is over its band: {}; builds cargo sends its work to host m1, which is under its band, so this holds nothing back",
                load("12.6", DEFAULT_BAND)
            ),
            format!(
                "host m1 is under its band while the queue holds 2 open items (2 ready): {}; {FIND}",
                load("2.0", DEFAULT_BAND)
            ),
        ]
    );
    // An idle host that takes no cargo work gives the other no room.
    let hosts = [
        (host(LOCAL, Some(1.0)), loaded(12.6)),
        (host("m1", None), loaded(2.0)),
    ];
    assert!(lines(&hosts, ready(0))[0].contains("start nothing new"));
}

/// A host's own band replaces the shares of its cores: this Mac aims for 25
/// to 30 and m1 for 20 to 25, whatever their cores.
#[test]
fn a_hosts_band_sets_where_it_is_under_and_over() {
    let hosts = |local: f64, m1: f64| {
        [
            (banded(host(LOCAL, Some(1.0)), 25.0, 30.0), loaded(local)),
            (banded(host("m1", Some(0.8)), 20.0, 25.0), loaded(m1)),
        ]
    };
    // Inside both bands, and exactly on their edges: nothing to say.
    assert!(lines(&hosts(25.0, 20.0), ready(3)).is_empty());
    assert!(lines(&hosts(30.0, 25.0), ready(3)).is_empty());
    // A load that the default shares would call over is under this band.
    assert_eq!(
        lines(&hosts(24.9, 25.0), ready(1)),
        [format!(
            "this Mac is under its band while the queue holds 1 open item (1 ready): {}; {FIND}",
            load("24.9", "25 to 30")
        )]
    );
    // Over the high end of m1's band while this Mac has room: nothing new
    // waits on m1.
    assert_eq!(
        lines(&hosts(27.0, 25.1), ready(0)),
        [format!(
            "host m1 is over its band: {}; start nothing new, except builds items, which this does not hold back",
            load("25.1", "20 to 25")
        )]
    );
}

/// A host under memory pressure is over its band whatever its load, and its
/// line says why. Swap in use alone is not pressure.
/// Another host under its band takes the work, as for a host over by load.
#[test]
fn a_host_under_memory_pressure_is_over_its_band_whatever_its_load() {
    let swapping = |five: f64| {
        let mut probe = loaded(five).unwrap();
        probe.memory = Memory {
            free_percent: 4,
            swap_used_mib: 2048.0,
            pressure: Pressure::Warning,
            swap_grew_mib: None,
        };
        Ok(probe)
    };
    let memory = "memory pressure warning, 4% free, swap 2048M used";
    assert_eq!(
        lines(&[(host(LOCAL, Some(1.0)), swapping(9.0))], ready(0)),
        [format!(
            "this Mac is under memory pressure, which puts it over its band whatever its load: its 5-minute load is 9.0 on 10 cores, against a band of {DEFAULT_BAND}; CPU 50% idle; {memory}; start nothing new, except builds items, which this does not hold back"
        )]
    );
    // A load over the band says so first.
    assert!(
        lines(&[(host(LOCAL, Some(1.0)), swapping(13.0))], ready(0))[0]
            .starts_with("this Mac is over its band: ")
    );
    // A host with swap in use but normal pressure is judged by its load.
    let mut calm = loaded(1.0).unwrap();
    calm.memory.swap_used_mib = 2400.0;
    assert!(lines(&[(host(LOCAL, Some(1.0)), Ok(calm))], ready(0)).is_empty());
    // A host under pressure is never idle, however low its load.
    let hosts = [
        (host(LOCAL, Some(1.0)), swapping(1.0)),
        (host("m1", Some(0.8)), loaded(9.0)),
    ];
    let said = lines(&hosts, ready(2));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("this Mac is under memory pressure"),
        "{said:?}"
    );
}

/// A host whose CPU sits under 5% idle has no room while the queue holds open
/// work, though its load is under its band: the line says so in place of
/// what to find, and the host gives no room to another over its band. Inside
/// its band, or with an empty queue, it needs nothing. An idle share health could
/// not read leaves the host judged by its load, and the line says why.
#[test]
fn a_host_whose_cpu_sits_idle_under_5_percent_has_no_room() {
    let m1 = |idle| Measured {
        host: banded(host("m1", Some(0.8)), 20.0, 25.0),
        probe: loaded(17.9),
        idle,
    };
    let saturated = "host m1 is under its band by load, but its CPU sits under 5% idle, so it has no room while the queue holds 3 open items (3 ready): its 5-minute load is 17.9 on 10 cores, against a band of 20 to 25; CPU 0% idle; memory pressure normal, 80% free, swap 0M used";
    assert_eq!(
        lines_of(&[m1(Ok(0.4))], ready(3)),
        [format!(
            "{saturated}; start nothing new, except builds items, which this does not hold back"
        )]
    );
    assert!(lines_of(&[m1(Ok(0.4))], ready(0)).is_empty());
    let over_here = Measured {
        host: host(LOCAL, Some(1.0)),
        probe: loaded(12.6),
        idle: Ok(30.0),
    };
    let said = lines_of(&[over_here, m1(Ok(0.4))], ready(3));
    assert!(
        said[0].ends_with("start nothing new, except builds items, which this does not hold back"),
        "{said:?}"
    );
    assert!(said[1].starts_with(saturated), "{said:?}");
    let unknown = lines_of(&[m1(Err("top failed".to_string()))], ready(3));
    assert_eq!(
        unknown,
        [format!(
            "host m1 is under its band while the queue holds 3 open items (3 ready): its 5-minute load is 17.9 on 10 cores, against a band of 20 to 25; CPU idle share unknown (top failed); memory pressure normal, 80% free, swap 0M used; {FIND}"
        )]
    );
    let inside = Measured {
        probe: loaded(22.0),
        ..m1(Ok(0.0))
    };
    assert!(lines_of(&[inside], ready(3)).is_empty());
}

/// Idle cores that `builds cargo` never uses ask for no work. Health says
/// why `builds cargo` passes the host over and what fixes it: a host under the
/// free-disk floor, one whose git fails, and one with no measured core speed.
#[test]
fn a_host_that_takes_no_cargo_job_says_why_and_how_to_fix_it() {
    let roomy = Probe {
        free_kib: 100 * 1024 * 1024,
        cpu_idle_percent: 100.0,
        ..loaded(0.0).unwrap()
    };
    let refusing = Ok(Probe {
        git_fails: Some("no license".to_string()),
        nextest: crate::cargo_program::Has::Nothing,
        mutants: crate::cargo_program::Has::Nothing,
        node: crate::cargo_program::Has::Nothing,
        ..roomy.clone()
    });
    let full = Ok(Probe {
        free_kib: 29 * 1024 * 1024,
        cpu_idle_percent: 100.0,
        ..loaded(0.0).unwrap()
    });
    let hosts = [
        (host("refusing", Some(1.0)), refusing),
        (host("full", Some(1.0)), full),
        (host("new", None), Ok(roomy)),
    ];
    let floor_kib = 30 * 1024 * 1024;
    let lines: Vec<String> = findings(&measured(&hosts), ready(5), floor_kib)
        .iter()
        .map(Advice::line)
        .collect();
    assert_eq!(
        lines,
        [
            "host refusing is under its band while the queue holds 5 open items (5 ready), but builds cargo passes it over: refusing refuses jobs (git fails there: no license). Fix git on refusing",
            "host full is under its band while the queue holds 5 open items (5 ready), but builds cargo passes it over: full has 29.0G free, under the floor of 30.0G. Free disk there (builds help, DISK), starting with `builds prune`",
            "host new is under its band while the queue holds 5 open items (5 ready), but builds cargo passes it over: new has no measured core speed (`builds host setup new`)",
        ]
    );
}

/// A host `builds cargo` passes over gets no line while it is busy or while
/// the queue is empty, as for any other host.
#[test]
fn a_host_that_takes_no_cargo_job_needs_nothing_unless_idle_with_open_work() {
    let full = |five| {
        Ok(Probe {
            free_kib: 10,
            cpu_idle_percent: 100.0,
            ..loaded(five).unwrap()
        })
    };
    assert!(lines(&[(host("full", Some(1.0)), full(0.0))], ready(0)).is_empty());
    assert!(lines(&[(host("full", Some(1.0)), full(8.0))], ready(5)).is_empty());
}

/// A host that does not say its load is a finding that names the host and
/// what went wrong, since health cannot tell whether its cores are idle or
/// over.
#[test]
fn a_host_whose_probe_fails_is_named_with_the_error() {
    let hosts = [
        (host(LOCAL, Some(1.0)), loaded(9.0)),
        (host("m1", Some(0.8)), Err("ssh to u@m1 failed".to_string())),
    ];
    assert_eq!(
        lines(&hosts, ready(0)),
        [
            "host m1 did not say its load, so health cannot tell whether it is under or over its band: ssh to u@m1 failed"
        ]
    );
}

/// The queue counts each coordinator item by what it does now, in every
/// project whose store loads: an item an agent runs, one that can start, and
/// one that waits. A backlog item and a design session's item give a
/// coordinator nothing to start, so neither counts.
#[test]
fn the_queue_counts_the_coordinators_open_items_by_state() {
    use crate::lists::fixtures::{NOON, db, item, question, read, set_audience, stamp};
    use crate::lists::{Audience, Running, Wait};
    let db = db();
    let asked = question(&db);
    item(&db, vec![]);
    item(&db, vec![Wait::Question(asked)]);
    let running = item(&db, vec![]);
    crate::lists::running::start(
        &db,
        &[running],
        &[Running {
            worktree: "/d/bae-worktrees/side-1".into(),
            branch: "b".into(),
            brief: "p".into(),
            since: stamp(NOON),
            tier: crate::model_tier::Tier::Implementation,
        }],
    )
    .unwrap();
    let later = item(&db, vec![]);
    crate::lists::item::move_to_backlog(&db, &[(later, "later".to_string())], &stamp(NOON))
        .unwrap();
    let drawn = item(&db, vec![]);
    set_audience(&db, drawn, Audience::DesignSession);
    let store = |project: &str| Loaded {
        project: project.into(),
        lists: Ok(read(&db)),
    };
    let broken = Loaded {
        project: "broken".into(),
        lists: Err("unreadable".into()),
    };
    assert_eq!(
        queue(&Ok(vec![store("alpha"), store("beta"), broken])),
        Queue {
            running: 2,
            ready: 2,
            waiting: 2,
        }
    );
    assert_eq!(queue(&Err("no lists".into())), Queue::default());
}

#[test]
fn app_builds_that_queue_on_a_full_host_while_this_mac_has_room_name_the_disk_as_the_cause() {
    let free = |load: f64, five: f64, free_kib: u64| {
        let mut probe = loaded(five).unwrap();
        probe.load[0] = load;
        probe.cpu_idle_percent = (100.0 - 10.0 * load).max(0.0);
        probe.free_kib = free_kib;
        Ok(probe)
    };
    let waiting = |on_this_mac| {
        vec![LaneWait {
            repo: "bae".into(),
            lane: crate::lane::Lane::IOS,
            waiting: 2,
            on_this_mac,
        }]
    };
    let gib = 1024 * 1024;
    let band = |h| banded(h, 20.0, 25.0);
    let hosts = |this_mac_free| {
        measured(&[
            (band(host(LOCAL, Some(1.0))), free(2.0, 2.0, this_mac_free)),
            (band(host("m1", Some(1.0))), free(38.0, 38.0, 90 * gib)),
        ])
    };
    // 33 GiB free is under the 30 GiB floor plus an ios checkout's 26 GiB.
    let found = app_imbalance(&hosts(33 * gib), &waiting(0), 30 * gib);
    assert_eq!(found.len(), 1);
    let line = found[0].line();
    assert!(
        line.contains("2 builds of bae's ios lane wait in line while this Mac has 8.0 cores free")
            && line.contains("33.0G free, under the floor of 30.0G plus the 26.2G")
            && line.ends_with("`builds prune`"),
        "{line}"
    );
    // With the disk there, the next waiting build adds a checkout here.
    let found = app_imbalance(&hosts(90 * gib), &waiting(0), 30 * gib);
    assert!(found[0].line().contains("adds a checkout here"));
    // No line while m1 has room, or no build waits.
    let roomy = measured(&[
        (band(host(LOCAL, Some(1.0))), free(2.0, 2.0, 90 * gib)),
        (band(host("m1", Some(1.0))), free(2.0, 2.0, 90 * gib)),
    ]);
    assert!(app_imbalance(&roomy, &waiting(0), 30 * gib).is_empty());
    assert!(app_imbalance(&hosts(33 * gib), &[], 30 * gib).is_empty());
}
