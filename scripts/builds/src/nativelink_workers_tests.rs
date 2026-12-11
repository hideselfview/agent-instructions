use super::*;
use crate::nativelink_service::Role;

/// What the 1.9.4 scheduler's admin endpoint answered on 2026-12-10, with the
/// workers of this Mac and m1 connected (their old names, `this-mac-`).
const ANSWER: &str = include_str!("../nativelink/admin-workers.json");

/// The recorded answer reads as two workers with their slots and counted
/// properties.
#[test]
fn reads_the_recorded_answer() {
    let workers = parse(ANSWER).unwrap();
    assert_eq!(workers.len(), 2);
    let m1 = workers.iter().find(|worker| worker.is_of("m1")).unwrap();
    assert_eq!(m1.max_inflight_tasks, 9);
    assert_eq!(m1.running_actions, 0);
    assert!(!m1.is_draining);
    assert_eq!(m1.platform_properties.count("simulator"), Some(0));
    assert_eq!(
        line(Role::Worker, "m1", &workers),
        "worker m1: connected, 0 of 9 slots running, cpu_count 9, simulator 0, display 0"
    );
    assert_eq!(
        line(Role::Worker, "this-mac", &workers),
        "worker this-mac: connected, 0 of 12 slots running, cpu_count 12, simulator 1, display 1"
    );
}

/// A host's worker is the one whose id is the host's name, a dash and a
/// uuid: neither a longer host name nor another host's worker counts.
#[test]
fn a_worker_belongs_to_the_host_its_id_names() {
    let workers = parse(ANSWER).unwrap();
    assert_eq!(
        line(Role::Worker, "local", &workers),
        "worker local: not connected to the scheduler"
    );
    let worker = |id: &str| Worker {
        id: id.to_string(),
        running_actions: 0,
        max_inflight_tasks: 1,
        is_draining: false,
        platform_properties: Properties::default(),
        available_platform_properties: Properties::default(),
    };
    assert!(worker("m1-1f1f4bd9-1256-65e8-9064-1ab3111e5356").is_of("m1"));
    assert!(!worker("m1-mini-1f1f4bd9-1256-65e8-9064-1ab3111e5356").is_of("m1"));
    assert!(worker("m1-mini-1f1f4bd9-1256-65e8-9064-1ab3111e5356").is_of("m1-mini"));
    assert!(!worker("m1-").is_of("m1"));
}

/// A draining worker says so, and a missing counted property says none.
#[test]
fn a_draining_worker_says_so() {
    let mut worker = parse(ANSWER).unwrap().remove(0);
    worker.is_draining = true;
    worker.running_actions = 3;
    worker.platform_properties = Properties::of(&[("cpu_count", "9"), ("simulator", "0")]);
    assert_eq!(
        line(Role::Worker, "m1", &[worker]),
        "worker m1: connected, 3 of 9 slots running, draining, cpu_count 9, simulator 0, display none"
    );
}

/// A Mac's display worker is the one named `<host>-display-`, which is not
/// the Mac's worker, and its line says so.
#[test]
fn the_display_worker_has_a_line_of_its_own() {
    let worker = |id: &str, display: &str| Worker {
        id: id.to_string(),
        running_actions: 0,
        max_inflight_tasks: 1,
        is_draining: false,
        platform_properties: Properties::of(&[
            ("cpu_count", "4"),
            ("simulator", "0"),
            ("display", display),
        ]),
        available_platform_properties: Properties::default(),
    };
    let display = worker("m1-display-1f1f4bd9-1256-65e8-9064-1ab3111e5356", "1");
    assert!(!display.is_of("m1"));
    assert!(display.is_of("m1-display"));
    let workers = [
        worker("m1-1f1f4bd9-1256-65e8-9064-1ab3111e5357", "0"),
        display,
    ];
    assert_eq!(
        line(Role::DisplayWorker, "m1", &workers),
        "display worker m1: connected, 0 of 1 slots running, cpu_count 4, simulator 0, display 1"
    );
    assert_eq!(
        line(Role::Worker, "m1", &workers),
        "worker m1: connected, 0 of 1 slots running, cpu_count 4, simulator 0, display 0"
    );
    assert_eq!(
        line(Role::DisplayWorker, "local", &workers),
        "display worker local: not connected to the scheduler"
    );
}

fn worker(id: &str, is_draining: bool) -> Worker {
    Worker {
        id: format!("{id}-00000000-0000-0000-0000-000000000000"),
        running_actions: 0,
        max_inflight_tasks: 1,
        is_draining,
        platform_properties: Properties::default(),
        available_platform_properties: Properties::default(),
    }
}

#[test]
fn the_boxes_are_the_cloud_workers_that_take_actions() {
    let workers = [
        worker("m1", false),
        worker("cloud-2", false),
        worker("cloud-1", true),
        worker("cloud-10", false),
        worker("cloud-x", false),
    ];
    assert_eq!(boxes(&workers, None), ["cloud-10", "cloud-2"]);
}

#[test]
fn the_boxes_asked_for_by_cpu_are_those_that_state_it() {
    let with_cpu = |id: &str, cpu: &str| {
        let mut worker = worker(id, false);
        worker
            .platform_properties
            .insert("cpu_arch".to_string(), cpu.to_string());
        worker
    };
    let workers = [
        with_cpu("cloud-1", "arm64"),
        with_cpu("cloud-2", "x86_64"),
        worker("cloud-3", false),
    ];
    assert_eq!(boxes(&workers, Some("x86_64")), ["cloud-2"]);
    assert_eq!(boxes(&workers, Some("arm64")), ["cloud-1"]);
}

/// A counted property that is no number is not what the scheduler lists, so
/// the answer is refused.
#[test]
fn refuses_a_count_that_is_no_number() {
    let answer = r#"[{"id":"m1-1f1f4bd9-1256-65e8-9064-1ab3111e5356","running_actions":0,"max_inflight_tasks":1,"is_draining":false,"platform_properties":{"cpu_count":"many"},"available_platform_properties":{}}]"#;
    let error = parse(answer).unwrap_err().text();
    assert!(
        error.contains("cpu_count has the value \"many\""),
        "{error}"
    );
}
