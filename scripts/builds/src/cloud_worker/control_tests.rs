use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::*;
use crate::fail::Fail;
use crate::testing::Scratch;

const NOW: i64 = 1_800_000_000;
const MINUTE: i64 = 60;

/// AWS with a volume for each box, whose launches have room only for
/// `room`'s types, in an account whose spot quota covers each box at 32
/// vCPUs.
struct Aws {
    volumes: Vec<Volume>,
    instances: RefCell<Vec<Instance>>,
    room: Vec<(String, String)>,
    /// The account's spot vCPU quota.
    quota: u64,
    calls: RefCell<Vec<String>>,
}

fn zone(number: usize) -> String {
    format!("zone-{number}")
}

impl Aws {
    fn with(boxes: usize) -> Aws {
        Aws {
            volumes: (1..=boxes)
                .map(|number| Volume {
                    number,
                    id: format!("vol-{number}"),
                    zone: zone(number),
                    available: true,
                })
                .collect(),
            instances: RefCell::default(),
            room: (1..=boxes)
                .map(|number| (zone(number), "c7g.8xlarge".to_string()))
                .collect(),
            quota: 32 * boxes as u64,
            calls: RefCell::default(),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

impl Cloud for Aws {
    fn volumes(&self) -> Result<Vec<Volume>> {
        Ok(self.volumes.clone())
    }

    fn instances(&self) -> Result<Vec<Instance>> {
        Ok(self.instances.borrow().clone())
    }

    fn launch(&self, number: usize, zone: &str, kind: &str) -> Result<Option<String>> {
        self.calls
            .borrow_mut()
            .push(format!("launch {number} {kind}"));
        if !self.room.contains(&(zone.to_string(), kind.to_string())) {
            return Ok(None);
        }
        let mut instances = self.instances.borrow_mut();
        let id = format!("i-{}", instances.len() + 1);
        instances.push(Instance {
            id: id.clone(),
            number,
            life: Life::Running,
            kind: kind.to_string(),
            ip: Some("203.0.113.1".to_string()),
            launched: id.clone(),
        });
        Ok(Some(id))
    }

    fn attach(&self, volume: &str, instance: &str) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(format!("attach {volume} {instance}"));
        Ok(())
    }

    fn terminate(&self, instance: &str) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(format!("terminate {instance}"));
        for known in self.instances.borrow_mut().iter_mut() {
            if known.id == instance {
                known.life = Life::Ended;
            }
        }
        Ok(())
    }

    fn spot_quota(&self) -> Result<u64> {
        Ok(self.quota)
    }

    fn spot_price(&self, _: &str, _: &str, _: i64) -> Result<Option<String>> {
        Err(Fail::Message("the control reads no price".to_string()))
    }
}

/// The run job's control with the scheduler's answers and the clock.
struct Job {
    control: Control,
    aws: Aws,
    now: i64,
    /// How long each waiting step has waited, in seconds.
    waits: Vec<i64>,
    /// The connected boxes, each with its running actions.
    connected: BTreeMap<usize, u64>,
    scratch: Scratch,
}

impl Job {
    fn with(boxes: usize) -> Job {
        Job {
            control: Control::default(),
            aws: Aws::with(boxes),
            now: NOW,
            waits: Vec::new(),
            connected: BTreeMap::new(),
            scratch: Scratch::new("cloud-worker"),
        }
    }

    fn log(&self) -> PathBuf {
        self.scratch.dir.join("logs/cloud/starts.log")
    }

    fn lines(&self) -> Vec<String> {
        std::fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(|line| line.split_once(' ').unwrap().1.to_string())
            .collect()
    }

    /// One tick; returns each box's state.
    fn tick(&mut self) -> Vec<BoxState> {
        // The steps wait for a Mac until a box runs, then for the box.
        let os = if self
            .aws
            .instances()
            .unwrap()
            .iter()
            .any(|i| i.life.is_live())
        {
            "linux"
        } else {
            "macos"
        };
        let queued: Vec<Queued> = self
            .waits
            .iter()
            .map(|wait| step(os, self.now - wait))
            .collect();
        let workers: Vec<Worker> = self
            .connected
            .iter()
            .map(|(number, running)| worker(*number, *running))
            .collect();
        let volumes = self.aws.volumes().unwrap();
        let instances = self.aws.instances().unwrap();
        let set_up: BTreeSet<usize> = volumes.iter().map(|volume| volume.number).collect();
        let tick = self
            .control
            .tick(
                &Inputs {
                    now: self.now,
                    queued: &queued,
                    workers: &workers,
                    volumes: &volumes,
                    instances: &instances,
                    set_up: &set_up,
                    ran: &BTreeSet::new(),
                },
                &self.aws,
                &self.log(),
            )
            .unwrap();
        assert_eq!(tick.failed, Vec::<String>::new());
        tick.boxes.into_iter().map(|report| report.state).collect()
    }

    fn launches(&self) -> Vec<String> {
        self.aws
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("launch"))
            .collect()
    }
}

/// The instance <instance> of the type <kind>.
fn live(kind: &str, instance: &str) -> Live {
    Live {
        kind: kind.to_string(),
        instance: instance.to_string(),
    }
}

fn step(os: &str, queued_at: i64) -> Queued {
    Queued {
        operation_id: "step".to_string(),
        queued_since_ms: queued_at as u64 * 1000,
        priority: 0,
        platform_properties: BTreeMap::from([("OSFamily".to_string(), os.to_string())]),
    }
}

fn worker(number: usize, running_actions: u64) -> Worker {
    Worker {
        id: format!("cloud-{number}-00000000-0000-0000-0000-000000000000"),
        running_actions,
        max_inflight_tasks: 92,
        is_draining: false,
        platform_properties: BTreeMap::new(),
        available_platform_properties: BTreeMap::new(),
    }
}

#[test]
fn with_no_box_the_wait_counts_the_macs_and_linux_steps() {
    let queued = [
        step("linux", NOW - 60),
        step("macos", NOW - 600),
        step("linux", NOW - 30),
    ];
    assert_eq!(
        Waiting::calling(&queued, NOW, false),
        Waiting {
            wait_ms: 690_000,
            steps: 3
        }
    );
}

#[test]
fn with_a_box_the_wait_counts_only_linux_steps() {
    let queued = [
        step("linux", NOW - 60),
        step("macos", NOW - 600),
        step("linux", NOW - 30),
    ];
    assert_eq!(
        Waiting::calling(&queued, NOW, true),
        Waiting {
            wait_ms: 90_000,
            steps: 2
        }
    );
}

/// What the first tick launches with steps that have waited <waits> seconds.
fn launched_for(waits: Vec<i64>) -> Vec<String> {
    let mut job = Job::with(2);
    job.waits = waits;
    job.tick();
    job.launches()
}

#[test]
fn one_step_waiting_14_minutes_starts_no_box() {
    assert_eq!(launched_for(vec![14 * MINUTE]), [""; 0]);
}

#[test]
fn one_step_waiting_15_minutes_starts_a_box() {
    assert_eq!(launched_for(vec![15 * MINUTE]), ["launch 1 c7g.8xlarge"]);
}

#[test]
fn steps_29_waiting_30_seconds_each_start_no_box() {
    assert_eq!(launched_for(vec![30; 29]), [""; 0]);
}

#[test]
fn steps_30_waiting_30_seconds_each_start_a_box() {
    assert_eq!(launched_for(vec![30; 30]), ["launch 1 c7g.8xlarge"]);
}

#[test]
fn each_next_box_waits_for_the_last_to_connect_and_the_wait_to_grow() {
    let mut job = Job::with(2);
    job.waits = vec![20 * MINUTE];
    job.tick();
    assert_eq!(job.launches(), ["launch 1 c7g.8xlarge"]);

    // Not connected yet, however long the wait grows.
    job.waits = vec![40 * MINUTE];
    job.tick();
    assert_eq!(job.launches(), [""; 0]);

    job.connected.insert(1, 1);
    job.tick();
    assert_eq!(job.launches(), [""; 0]);
    // The wait is not higher than when the box connected.
    job.tick();
    assert_eq!(job.launches(), [""; 0]);
    // Higher than then, and still under the limit.
    job.waits = vec![10 * MINUTE];
    job.tick();
    assert_eq!(job.launches(), [""; 0]);

    job.waits = vec![41 * MINUTE];
    job.tick();
    assert_eq!(job.launches(), ["launch 2 c7g.8xlarge"]);

    job.connected.insert(2, 1);
    job.tick();
    job.waits = vec![80 * MINUTE];
    job.tick();
    assert_eq!(job.launches(), [""; 0]);
}

#[test]
fn a_start_tries_each_type_then_the_next_box_and_waits_10_minutes_for_room() {
    let mut job = Job::with(2);
    job.aws.quota = 16;
    job.aws.room.clear();
    job.waits = vec![15 * MINUTE];
    let unavailable = BoxState::Unavailable {
        why: NO_ROOM.to_string(),
    };
    assert_eq!(job.tick(), [unavailable.clone(), unavailable.clone()]);
    assert_eq!(
        job.launches(),
        [
            "launch 1 c8g.4xlarge",
            "launch 1 c7g.4xlarge",
            "launch 2 c8g.4xlarge",
            "launch 2 c7g.4xlarge",
        ]
    );

    job.now += 10 * MINUTE - 1;
    assert_eq!(job.tick(), [unavailable.clone(), unavailable]);
    assert_eq!(job.launches(), [""; 0]);

    job.aws.room = vec![(zone(2), "c7g.4xlarge".to_string())];
    job.now += 1;
    assert_eq!(
        job.tick(),
        [
            BoxState::Off,
            BoxState::Starting(live("c7g.4xlarge", "i-1"))
        ]
    );
    assert_eq!(job.launches().len(), 4);
}

#[test]
fn a_box_ends_after_30_minutes_with_no_step() {
    let mut job = Job::with(1);
    job.waits = vec![15 * MINUTE];
    job.tick();
    job.waits.clear();
    job.connected.insert(1, 1);
    job.now += 20 * MINUTE;
    assert_eq!(job.tick(), [BoxState::Running(live("c7g.8xlarge", "i-1"))]);

    job.connected.insert(1, 0);
    job.now += 30 * MINUTE - 1;
    job.tick();
    assert!(!job.aws.calls().contains(&"terminate i-1".to_string()));

    job.now += 1;
    assert_eq!(job.tick(), [BoxState::Stopping]);
    assert!(job.aws.calls().contains(&"terminate i-1".to_string()));
    job.connected.clear();
    assert_eq!(job.tick(), [BoxState::Off]);
    assert_eq!(
        job.lines(),
        [
            "box=1 start type=c7g.8xlarge wait_min=15.0 steps=1",
            "box=1 end type=c7g.8xlarge wait_min=0.0 steps=0",
        ]
    );
}

#[test]
fn an_instance_that_aws_ends_leaves_its_box_off() {
    let mut job = Job::with(1);
    job.waits = vec![15 * MINUTE];
    job.tick();
    job.waits.clear();
    job.tick();

    job.aws.instances.borrow_mut()[0].life = Life::Reclaimed;
    assert_eq!(job.tick(), [BoxState::Off]);
    job.tick();
    assert_eq!(
        job.lines()[1..],
        ["box=1 reclaimed type=c7g.8xlarge wait_min=0.0 steps=0"]
    );
}

#[test]
fn a_type_with_no_room_has_its_line() {
    let mut job = Job::with(1);
    job.aws.room = vec![(zone(1), "r8g.8xlarge".to_string())];
    job.waits = vec![15 * MINUTE];
    job.tick();
    assert_eq!(
        job.lines(),
        [
            "box=1 no-room type=c7g.8xlarge wait_min=15.0 steps=1",
            "box=1 no-room type=c8g.8xlarge wait_min=15.0 steps=1",
            "box=1 no-room type=m8g.8xlarge wait_min=15.0 steps=1",
            "box=1 no-room type=m7g.8xlarge wait_min=15.0 steps=1",
            "box=1 start type=r8g.8xlarge wait_min=15.0 steps=1",
        ]
    );
}

#[test]
fn a_running_box_gets_its_volume() {
    let mut job = Job::with(1);
    job.waits = vec![15 * MINUTE];
    job.tick();
    job.aws.calls();
    job.tick();
    assert_eq!(job.aws.calls(), ["attach vol-1 i-1"]);
}

/// The job reads AWS again before a tick that may start a box, the tick on
/// which a hold ends included.
#[test]
fn a_hold_that_ends_no_longer_stops_a_call_for_a_box() {
    let mut job = Job::with(1);
    job.aws.room.clear();
    job.waits = vec![15 * MINUTE];
    job.tick();
    let waiting = Waiting {
        wait_ms: 15 * 60 * 1000,
        steps: 1,
    };
    assert!(!job.control.calls_for_a_box(waiting, NOW + 10 * MINUTE - 1));
    assert!(job.control.calls_for_a_box(waiting, NOW + 10 * MINUTE));
}

fn unavailable(why: &str) -> BoxState {
    BoxState::Unavailable {
        why: why.to_string(),
    }
}

#[test]
fn a_quota_that_covers_no_type_is_why_no_box_starts() {
    let mut job = Job::with(1);
    job.aws.quota = 8;
    job.waits = vec![15 * MINUTE];
    assert_eq!(job.tick(), [unavailable("no spot quota")]);
    assert_eq!(job.launches(), [""; 0]);
}

/// A job whose first box, of <kind>, runs and is connected, with the wait
/// grown since, in an account with a quota of <quota> vCPUs.
fn with_a_running_box(quota: u64, kind: &str) -> Job {
    let mut job = Job::with(2);
    job.aws.quota = quota;
    job.aws.room = vec![(zone(1), kind.to_string())];
    job.waits = vec![15 * MINUTE];
    job.tick();
    job.connected.insert(1, 1);
    job.tick();
    job.aws.calls();
    job.waits = vec![20 * MINUTE];
    job
}

#[test]
fn the_next_box_asks_for_what_the_running_boxes_leave_of_the_quota() {
    let mut job = with_a_running_box(48, "c7g.8xlarge");
    job.tick();
    assert_eq!(
        job.launches(),
        ["launch 2 c8g.4xlarge", "launch 2 c7g.4xlarge"]
    );
}

#[test]
fn running_boxes_that_use_the_whole_quota_are_why_the_next_does_not_start() {
    let mut job = with_a_running_box(32, "c7g.8xlarge");
    let states = job.tick();
    assert_eq!(states[1], unavailable("no spot quota"));
    assert_eq!(job.launches(), [""; 0]);
}
