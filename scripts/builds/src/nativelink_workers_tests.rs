use super::*;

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
    assert_eq!(m1.platform_properties["simulator"], "0");
    assert!(workers.iter().any(|worker| worker.is_of("this-mac")));
}

/// A host's worker is the one whose id is the host's name, a dash and a
/// uuid: neither a longer host name nor another host's worker counts.
#[test]
fn a_worker_belongs_to_the_host_its_id_names() {
    let workers = parse(ANSWER).unwrap();
    assert!(!workers.iter().any(|worker| worker.is_of("local")));
    let worker = |id: &str| Worker {
        id: id.to_string(),
        running_actions: 0,
        max_inflight_tasks: 1,
        is_draining: false,
        platform_properties: BTreeMap::new(),
    };
    assert!(worker("m1-1f1f4bd9-1256-65e8-9064-1ab3111e5356").is_of("m1"));
    assert!(!worker("m1-mini-1f1f4bd9-1256-65e8-9064-1ab3111e5356").is_of("m1"));
    assert!(worker("m1-mini-1f1f4bd9-1256-65e8-9064-1ab3111e5356").is_of("m1-mini"));
    assert!(!worker("m1-").is_of("m1"));
}

/// Only a 200 answer with a body is the list.
#[test]
fn reads_only_a_whole_answer() {
    assert_eq!(
        body("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]").unwrap(),
        "[]"
    );
    let missing = body("HTTP/1.1 404 Not Found\r\n\r\nNo scheduler named 'main'")
        .unwrap_err()
        .text();
    assert!(missing.contains("No scheduler named 'main'"), "{missing}");
    assert!(body("HTTP/1.1 200 OK\r\n").is_err());
}
