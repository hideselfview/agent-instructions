use super::*;
use crate::health_hosts::tests::facts;
use crate::host_memory::Pressure;

fn answered(facts: Facts) -> Reading {
    Reading::Answered(facts)
}

fn work(ready: &[&str], waiting_builds: usize, backlog: usize) -> Work {
    Work {
        ready: ready.iter().map(|item| item.to_string()).collect(),
        waiting_builds,
        backlog,
        unread: Vec::new(),
    }
}

#[test]
fn the_verdict_names_each_mac_with_room_and_the_work_that_could_fill_it() {
    let readings = [
        answered(facts("local", 13.9, 50, Pressure::Normal)),
        answered(facts("m1", 8.0, 50, Pressure::Normal)),
    ];
    assert_eq!(
        verdict(&readings, &work(&["#4", "#5", "#6", "#7"], 1, 0)),
        "room: m1 has room (6.0 cores, 16.0 GiB free); could take 4 ready items (#4, #5, #6, ...) and 1 waiting build"
    );
}

#[test]
fn the_verdict_says_when_no_mac_has_room() {
    let readings = [answered(facts("local", 13.9, 50, Pressure::Normal))];
    assert_eq!(
        verdict(&readings, &work(&["#4"], 0, 0)),
        "room: no Mac has room"
    );
}

#[test]
fn a_mac_with_room_beside_ready_work_is_a_line_that_names_the_mac_and_the_items() {
    let mut mac = facts("m1", 8.0, 50, Pressure::Normal);
    mac.boot_waits = 0;
    mac.cpu = Some((90, 28));
    let found: Vec<String> = findings(&[answered(mac)], &work(&["#4", "#5"], 1, 7))
        .iter()
        .map(|finding| finding.advice.line())
        .collect();
    assert_eq!(
        found,
        [
            "m1 has room (6.0 cores, 16.0 GiB free): start ready work there; 2 ready items (#4, #5) and 1 waiting build could fill it"
        ]
    );
}

#[test]
fn a_mac_with_room_and_no_ready_work_says_the_queue_is_empty_and_how_many_wait_in_the_backlog() {
    let mut mac = facts("m1", 8.0, 50, Pressure::Normal);
    mac.boot_waits = 0;
    let found: Vec<String> = findings(&[answered(mac)], &work(&[], 0, 7))
        .iter()
        .map(|finding| finding.advice.line())
        .collect();
    assert_eq!(
        found,
        [
            "m1 has room (6.0 cores, 16.0 GiB free): the queue is empty and the backlog holds 7 items for you to start"
        ]
    );
}

#[test]
fn cpu_under_the_target_or_a_boot_wait_is_a_line_only_while_work_waits() {
    let mut mac = facts("local", 13.9, 50, Pressure::Normal);
    mac.cpu = Some((41, 28));
    let waiting = findings(&[answered(mac.clone())], &work(&["#4"], 0, 0));
    let lines: Vec<String> = waiting
        .iter()
        .map(|finding| finding.advice.line())
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with(
        "local: CPU use 41% over the last 15 minutes (28 samples), under the 70% target, while 1 ready item (#4) and 0 waiting builds wait"
    ));
    assert!(lines[1].starts_with(
        "local: 1 step waited on a simulator boot in the last 15 minutes, while 1 ready item (#4)"
    ));
    assert!(findings(&[answered(mac)], &work(&[], 0, 0)).is_empty());
}

#[test]
fn a_mac_at_the_cpu_target_with_no_boot_wait_is_no_line() {
    let mut mac = facts("local", 13.9, 50, Pressure::Normal);
    mac.cpu = Some((70, 28));
    mac.boot_waits = 0;
    assert!(findings(&[answered(mac)], &work(&["#4"], 2, 0)).is_empty());
}

#[test]
fn a_mac_with_room_and_lists_builds_could_not_read_does_not_say_the_queue_is_empty() {
    let mut mac = facts("m1", 8.0, 50, Pressure::Normal);
    mac.boot_waits = 0;
    let mut unread = work(&[], 0, 0);
    unread.unread.push("bae: the store is damaged".to_string());
    let found: Vec<String> = findings(&[answered(mac)], &unread)
        .iter()
        .map(|finding| finding.advice.line())
        .collect();
    assert_eq!(
        found,
        [
            "m1 has room (6.0 cores, 16.0 GiB free): builds could not read the lists (bae: the store is damaged), so it cannot tell what could fill it"
        ]
    );
}
