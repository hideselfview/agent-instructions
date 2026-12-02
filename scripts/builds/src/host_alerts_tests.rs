use super::*;
use std::cell::RefCell;

fn alert(name: &str, pid: i32) -> Alert {
    Alert {
        name: name.to_string(),
        pid,
    }
}

/// Each wave of alerts is killed and the command lists again, until a
/// listing finds none: the second wave appears only after the first ends.
#[test]
fn it_ends_each_wave_and_lists_again_until_none_runs() {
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
    let killed = RefCell::new(Vec::new());
    let said = RefCell::new(Vec::new());
    let ended = end_all(
        &|| Ok(waves.borrow_mut().next().unwrap()),
        &|alert| {
            killed.borrow_mut().push(alert.pid);
            Ok(())
        },
        &|alert| format!("alert {}", alert.pid),
        &|line| said.borrow_mut().push(line.to_string()),
    )
    .unwrap();
    assert_eq!(ended, 3);
    assert_eq!(*killed.borrow(), [1, 2, 3]);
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

/// A host with no alert gets no kill.
#[test]
fn it_kills_nothing_when_no_alert_runs() {
    let ended = end_all(
        &|| Ok(vec![]),
        &|_| panic!("no alert to end"),
        &|_| panic!("no alert to describe"),
        &|_| {},
    )
    .unwrap();
    assert_eq!(ended, 0);
}

/// An alert that a listing still names after two kills fails the command,
/// naming it and what the last kill said.
#[test]
fn it_names_the_alert_it_cannot_end() {
    let killed = RefCell::new(0);
    let error = end_all(
        &|| Ok(vec![alert("SecurityAgent", 9)]),
        &|_| {
            *killed.borrow_mut() += 1;
            Err("Operation not permitted".to_string())
        },
        &|_| String::new(),
        &|_| {},
    )
    .unwrap_err();
    assert_eq!(*killed.borrow(), 2);
    assert_eq!(
        error.text(),
        "cannot end SecurityAgent (pid 9): it still runs after two kills, and kill said: Operation not permitted"
    );
}

/// A host that keeps showing new alerts fails the command after its listings
/// run out, instead of looping.
#[test]
fn it_stops_when_alerts_keep_coming() {
    let pid = RefCell::new(0);
    let error = end_all(
        &|| {
            *pid.borrow_mut() += 1;
            Ok(vec![alert("UserNotificationCenter", *pid.borrow())])
        },
        &|_| Ok(()),
        &|_| String::new(),
        &|_| {},
    )
    .unwrap_err();
    let text = error.text();
    assert!(text.starts_with("system alerts keep coming"), "{text}");
}

/// A listing that fails fails the command with what it said.
#[test]
fn a_failed_listing_fails_the_command() {
    let error = end_all(
        &|| Err("pgrep said: boom".to_string()),
        &|_| panic!("nothing listed"),
        &|_| panic!("nothing listed"),
        &|_| {},
    )
    .unwrap_err();
    assert_eq!(error.text(), "pgrep said: boom");
}

/// The alerts line lists every running alert as `<name>:<pid>`, and a pgrep
/// that failed makes it an error, not an empty list.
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
    assert!(
        parse_alerts("failed: pgrep: sysctl error")
            .unwrap_err()
            .contains("pgrep said")
    );
}
