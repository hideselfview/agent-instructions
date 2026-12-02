use super::*;
use std::cell::RefCell;

fn alert(name: &str, pid: i32) -> Alert {
    Alert {
        name: name.to_string(),
        pid,
    }
}

/// Each wave of alerts ends and the command looks again after the host
/// settles, until a reading finds none: the second wave appears only after the
/// first ends.
#[test]
fn it_ends_each_wave_and_looks_again_until_none_runs() {
    let waves = RefCell::new(
        vec![
            vec![
                alert("UserNotificationCenter", 1),
                alert("SecurityAgent", 2),
            ],
            vec![alert("UserNotificationCenter", 3)],
            vec![],
        ]
        .into_iter(),
    );
    let sent = RefCell::new(Vec::new());
    let settled = RefCell::new(0);
    let said = RefCell::new(Vec::new());
    let ended = end_all(
        &|| Ok(waves.borrow_mut().next().unwrap()),
        &|alert, signal| {
            sent.borrow_mut().push((alert.pid, signal));
            Ok(())
        },
        &|alert| format!("alert {}", alert.pid),
        &|| *settled.borrow_mut() += 1,
        &|line| said.borrow_mut().push(line.to_string()),
    )
    .unwrap();
    assert_eq!(ended, 3);
    assert_eq!(
        *sent.borrow(),
        [(1, Signal::Term), (2, Signal::Term), (3, Signal::Term)]
    );
    assert_eq!(*settled.borrow(), 2, "once after each wave");
    assert_eq!(
        *said.borrow(),
        [
            "round 1: ending UserNotificationCenter (pid 1), SecurityAgent (pid 2)",
            "UserNotificationCenter (pid 1) is alert 1",
            "SecurityAgent (pid 2) is alert 2",
            "round 2: ending UserNotificationCenter (pid 3)",
            "UserNotificationCenter (pid 3) is alert 3",
        ]
    );
}

/// A host with no alert gets no signal and no wait.
#[test]
fn it_sends_nothing_when_no_alert_runs() {
    let ended = end_all(
        &|| Ok(vec![]),
        &|_, _| panic!("no alert to end"),
        &|_| panic!("no alert to describe"),
        &|| panic!("nothing to settle"),
        &|_| {},
    )
    .unwrap();
    assert_eq!(ended, 0);
}

/// An alert that outlasts a TERM gets a KILL, and one that outlasts that
/// fails the command, naming it and what the KILL said.
#[test]
fn it_names_the_alert_it_cannot_end() {
    let sent = RefCell::new(Vec::new());
    let error = end_all(
        &|| Ok(vec![alert("SecurityAgent", 9)]),
        &|alert, signal| {
            sent.borrow_mut().push((alert.pid, signal));
            Err("Operation not permitted".to_string())
        },
        &|_| String::new(),
        &|| {},
        &|_| {},
    )
    .unwrap_err();
    assert_eq!(*sent.borrow(), [(9, Signal::Term), (9, Signal::Kill)]);
    assert_eq!(
        error.text(),
        "cannot end SecurityAgent (pid 9): it still runs after a TERM and a KILL, and kill said: Operation not permitted"
    );
}

/// A host that keeps showing new alerts fails the command after its readings
/// run out, instead of looping.
#[test]
fn it_stops_when_alerts_keep_coming() {
    let pid = RefCell::new(0);
    let error = end_all(
        &|| {
            *pid.borrow_mut() += 1;
            Ok(vec![alert("UserNotificationCenter", *pid.borrow())])
        },
        &|_, _| Ok(()),
        &|_| String::new(),
        &|| {},
        &|_| {},
    )
    .unwrap_err();
    let text = error.text();
    assert!(text.starts_with("system alerts keep coming"), "{text}");
}

/// The alerts line lists every running alert as `<name>:<pid>`.
#[test]
fn the_alerts_line_names_each_alert_with_its_pid() {
    assert_eq!(parse_alerts("").unwrap(), []);
    assert_eq!(
        parse_alerts("UserNotificationCenter:71009 SecurityAgent:90 ").unwrap(),
        [
            alert("UserNotificationCenter", 71009),
            alert("SecurityAgent", 90)
        ]
    );
    assert!(
        parse_alerts("SecurityAgent")
            .unwrap_err()
            .contains("no pid")
    );
}
