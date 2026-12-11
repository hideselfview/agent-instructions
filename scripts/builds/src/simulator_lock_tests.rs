use super::*;

/// What a host answers a round: its devices, builds-1 and builds-2 booted or
/// not. Records each command it ran.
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

fn host_named(name: &str) -> crate::host::Host {
    crate::host::Host {
        name: name.to_string(),
        target: None,
        cores: 4,
    }
}

fn shut_down_any(ran: &[String]) -> bool {
    ran.iter().any(|script| script.contains("simctl shutdown"))
}

fn booted_any(ran: &[String]) -> bool {
    ran.iter().any(|script| script.contains("bootstatus"))
}

/// With the kept count of devices booted, the round does nothing.
#[test]
fn a_round_with_the_kept_devices_booted_does_nothing() {
    let scratch = crate::testing::Scratch::new("simulator-round-nothing");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("m1"),
        1,
        &mut host((true, false), &mut ran),
    )
    .unwrap();
    assert!(!shut_down_any(&ran) && !booted_any(&ran), "{ran:?}");
}

/// A host with none of builds' devices booted and a count of 1 boots the
/// first, and only it.
#[test]
fn a_host_with_no_device_booted_boots_the_first_one() {
    let scratch = crate::testing::Scratch::new("simulator-boot-first");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("local"),
        1,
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

/// A higher count boots the devices below it that are shut down, at once.
#[test]
fn a_higher_count_boots_the_second_device() {
    let scratch = crate::testing::Scratch::new("simulator-boot-second");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("local"),
        2,
        &mut host((true, false), &mut ran),
    )
    .unwrap();
    assert!(
        ran.iter().any(|script| script.contains("bootstatus 'A2'")),
        "{ran:?}"
    );
    assert!(
        !ran.iter().any(|script| script.contains("bootstatus 'A1'")),
        "{ran:?}"
    );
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
        &host_named("local"),
        1,
        &mut host((false, false), &mut ran),
    )
    .unwrap();
    assert!(!booted_any(&ran), "{ran:?}");
}

/// A lower count shuts down the idle device above it at once, however
/// recently a run used it, and the devices within the count stay booted.
#[test]
fn a_lower_count_shuts_down_the_idle_device_above_it() {
    let scratch = crate::testing::Scratch::new("simulator-lower-count");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("local"),
        1,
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

/// A device above the count that a run leases stays booted until the run
/// ends, however long ago the run started.
#[test]
fn a_leased_device_above_the_count_stays_booted() {
    let scratch = crate::testing::Scratch::new("simulator-lower-leased");
    let places = scratch.places();
    let _lease = try_take(&places, "local", "builds-2", "a test", LeaseFor::Run)
        .unwrap()
        .unwrap();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("local"),
        1,
        &mut host((true, true), &mut ran),
    )
    .unwrap();
    assert!(!shut_down_any(&ran), "{ran:?}");
}

/// No wait boots a device or shuts one down: with the count booted and
/// jobs in use, a round does nothing.
#[test]
fn a_round_with_the_count_booted_does_nothing_however_long_runs_wait() {
    let scratch = crate::testing::Scratch::new("simulator-no-scaling");
    let places = scratch.places();
    let _lease = try_take(&places, "local", "builds-1", "a test", LeaseFor::Run)
        .unwrap()
        .unwrap();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("local"),
        1,
        &mut host((true, false), &mut ran),
    )
    .unwrap();
    assert!(!booted_any(&ran) && !shut_down_any(&ran), "{ran:?}");
}

/// A host that keeps no simulator devices has a count of 0: each free device
/// shuts down, the last booted one too.
#[test]
fn a_host_that_keeps_no_devices_shuts_every_free_one_down() {
    let scratch = crate::testing::Scratch::new("simulator-keeps-none");
    let places = scratch.places();
    let mut ran = Vec::new();
    keep_devices(
        &places,
        &host_named("m1"),
        0,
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

/// A device that another run leases is waited for.
#[test]
fn a_lease_waits_for_a_device_that_another_run_leases() {
    let scratch = crate::testing::Scratch::new("simulator-lease-wait");
    let places = scratch.places();
    let held = try_take(&places, "local", "builds-1", "a run", LeaseFor::Look)
        .unwrap()
        .ok()
        .unwrap();
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| lease(&places, 1, "another run").unwrap().device());
        drop(held);
        assert_eq!(waits.join().unwrap(), "builds-1");
    });
}

#[test]
fn a_mac_with_no_device_refuses_a_lease() {
    let scratch = crate::testing::Scratch::new("simulator-lease-none");
    let error = lease(&scratch.places(), 0, "a run").err().unwrap().text();
    assert!(error.contains("keeps no simulator devices"), "{error}");
}
