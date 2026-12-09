use super::*;

/// A run's lease marks the device's last use as it starts and as it ends,
/// and a look leaves that mark as it was.
#[test]
fn a_runs_lease_marks_the_devices_last_use_and_a_look_does_not() {
    let scratch = crate::testing::Scratch::new("simulator-idle-since");
    let places = scratch.places();
    let since = |places: &Places| idle_since(places, "local", "builds-1").unwrap();
    assert_eq!(since(&places), None, "no run has leased it");
    let take = |lease_for| {
        try_take(&places, "local", "builds-1", "a test", lease_for)
            .unwrap()
            .unwrap()
    };
    let before = std::time::SystemTime::now();
    let run = take(LeaseFor::Run);
    let started = since(&places).unwrap();
    assert!(started >= before, "the run's start marks it");
    drop(run);
    let ended = since(&places).unwrap();
    assert!(ended >= started, "the run's end marks it");
    drop(take(LeaseFor::Look));
    assert_eq!(since(&places), Some(ended), "a look leaves the mark");
}

/// What a host answers a stop: its devices, builds-1 and builds-2 booted or
/// not, and no daemon of builds. Records each command it ran.
fn host(
    (first_booted, second_booted): (bool, bool),
    ran: &mut Vec<String>,
) -> impl FnMut(&str, &str) -> Result<String> {
    let state = |booted| if booted { "Booted" } else { "Shutdown" };
    let devices = format!(
        r#"{{"devices": {{"rt": [
            {{"udid": "A1", "name": "builds-1", "deviceTypeIdentifier": "phone", "state": "{}"}},
            {{"udid": "A2", "name": "builds-2", "deviceTypeIdentifier": "phone", "state": "{}"}}]}}}}"#,
        state(first_booted),
        state(second_booted)
    );
    move |script: &str, what: &str| {
        ran.push(script.to_string());
        Ok(if what.contains("simulator devices") {
            devices.clone()
        } else {
            String::new()
        })
    }
}

fn rule() -> crate::reservations::Rule {
    crate::reservations::Rule::named("devices-2+device-idle-600s").unwrap()
}

fn ledger_written(places: &Places) -> bool {
    crate::reservations::dir_of(places).exists()
}

fn shut_down_any(ran: &[String]) -> bool {
    ran.iter().any(|script| script.contains("simctl shutdown"))
}

fn booted_any(ran: &[String]) -> bool {
    ran.iter().any(|script| script.contains("bootstatus"))
}

/// With one device booted and no daemon of builds running, the stop holds
/// nothing: a hold changes the ledger, which wakes every job that waits.
#[test]
fn a_stop_with_one_device_booted_holds_nothing() {
    let scratch = crate::testing::Scratch::new("simulator-stop-nothing");
    let places = scratch.places();
    let mut ran = Vec::new();
    let mut run = host((false, true), &mut ran);
    keep_devices(&places, "m1", (true, &rule()), &mut run).unwrap();
    stop_unused_daemons(&places, "m1", &mut run).unwrap();
    drop(run);
    assert!(!ledger_written(&places), "the stop wrote to the ledger");
    assert!(!shut_down_any(&ran) && !booted_any(&ran), "{ran:?}");
}

/// A host with none of builds' devices booted boots the first, and only it.
#[test]
fn a_host_with_no_device_booted_boots_the_first_one() {
    let scratch = crate::testing::Scratch::new("simulator-boot-first");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        "local",
        (true, &rule()),
        &mut host((false, false), &mut ran),
    )
    .unwrap();
    assert!(
        ran.iter().any(|script| script.contains("bootstatus 'A1'")),
        "{ran:?}"
    );
    assert!(
        !ran.iter().any(|script| script.contains("bootstatus 'A2'")),
        "{ran:?}"
    );
    assert!(!shut_down_any(&ran), "{ran:?}");
}

/// A run that leases a shut down device boots it, so the round boots none.
#[test]
fn a_leased_device_is_left_to_the_run_that_boots_it() {
    let scratch = crate::testing::Scratch::new("simulator-boot-leased");
    let places = scratch.places();
    let _lease = try_take(&places, "local", "builds-1", "a test", LeaseFor::Run)
        .unwrap()
        .unwrap();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        "local",
        (true, &rule()),
        &mut host((false, false), &mut ran),
    )
    .unwrap();
    assert!(!booted_any(&ran), "{ran:?}");
}

/// A second device that no run has used for the idle time shuts down, and
/// the first stays booted.
#[test]
fn an_idle_second_device_shuts_down_and_the_first_stays() {
    let scratch = crate::testing::Scratch::new("simulator-idle-shut");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        "local",
        (true, &rule()),
        &mut host((true, true), &mut ran),
    )
    .unwrap();
    assert!(
        ran.iter()
            .any(|script| script == "xcrun simctl shutdown 'A2'"),
        "{ran:?}"
    );
    assert!(
        !ran.iter()
            .any(|script| script == "xcrun simctl shutdown 'A1'"),
        "{ran:?}"
    );
}

/// A second device that a run used within the idle time stays booted, and
/// the stop holds nothing.
#[test]
fn a_recently_used_second_device_stays_booted() {
    let scratch = crate::testing::Scratch::new("simulator-idle-recent");
    let places = scratch.places();
    for device in ["builds-1", "builds-2"] {
        drop(
            try_take(&places, "local", device, "a test", LeaseFor::Run)
                .unwrap()
                .unwrap(),
        );
    }
    let mut ran = Vec::new();
    keep_devices(
        &places,
        "local",
        (true, &rule()),
        &mut host((true, true), &mut ran),
    )
    .unwrap();
    assert!(!shut_down_any(&ran), "{ran:?}");
    assert!(!ledger_written(&places), "the stop wrote to the ledger");
}

/// A device that a run leases stays booted, however long ago the run started.
#[test]
fn a_leased_second_device_stays_booted() {
    let scratch = crate::testing::Scratch::new("simulator-idle-leased");
    let places = scratch.places();
    let _leases = ["builds-1", "builds-2"].map(|device| {
        try_take(&places, "local", device, "a test", LeaseFor::Run)
            .unwrap()
            .unwrap()
    });
    let mut ran = Vec::new();
    keep_devices(
        &places,
        "local",
        (true, &rule()),
        &mut host((true, true), &mut ran),
    )
    .unwrap();
    assert!(!shut_down_any(&ran), "{ran:?}");
}

/// A host that keeps no simulator devices has each free device shut down,
/// the last booted one too.
#[test]
fn a_host_that_keeps_no_devices_shuts_every_free_one_down() {
    let scratch = crate::testing::Scratch::new("simulator-keeps-none");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        "m1",
        (false, &rule()),
        &mut host((true, true), &mut ran),
    )
    .unwrap();
    for udid in ["A1", "A2"] {
        assert!(
            ran.iter()
                .any(|script| *script == format!("xcrun simctl shutdown '{udid}'")),
            "{ran:?}"
        );
    }
}
