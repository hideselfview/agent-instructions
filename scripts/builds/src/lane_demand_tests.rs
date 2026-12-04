use super::*;

fn build(device: bool, gradle: bool, checkouts: &[&str]) -> LaneBuild {
    LaneBuild {
        uses: Uses { device, gradle },
        checkouts: checkouts.iter().map(|entry| entry.to_string()).collect(),
        waits: None,
    }
}

fn keeps_all(_: &str) -> Result<bool> {
    Ok(true)
}

#[test]
fn a_build_that_holds_a_checkout_uses_a_device_on_its_host() {
    let demand = demand_of(&[build(true, false, &["m1:builds-ios-1"])], &keeps_all).unwrap();
    assert_eq!(
        demand,
        BTreeMap::from([(
            "m1".to_string(),
            Demand {
                devices: 1,
                gradle: false
            }
        )])
    );
}

#[test]
fn a_waiting_build_counts_once_on_each_host_it_may_use() {
    let demand = demand_of(
        &[build(
            true,
            false,
            &["builds-ios-1", "builds-ios-2", "m1:builds-ios-1"],
        )],
        &keeps_all,
    )
    .unwrap();
    assert!(!demand.contains_key("local"));
    assert_eq!(demand["m1"].devices, 1);
}

#[test]
fn no_device_counts_on_this_mac_or_on_a_host_that_keeps_none() {
    let demand = demand_of(
        &[
            build(true, false, &["m1:builds-ios-1"]),
            build(true, false, &["builds-ios-1"]),
        ],
        &|host| Ok(host != "m1"),
    )
    .unwrap();
    assert_eq!(demand, BTreeMap::new());
}

#[test]
fn a_gradle_build_keeps_its_hosts_daemons() {
    let demand = demand_of(&[build(false, true, &["m1:builds-android-1"])], &keeps_all).unwrap();
    assert_eq!(
        demand["m1"],
        Demand {
            devices: 0,
            gradle: true
        }
    );
}

#[test]
fn a_waiting_build_counts_its_first_steps_cores_once_on_each_host_it_may_take_and_a_holder_on_none()
{
    let waiting = LaneBuild {
        waits: Some(6),
        ..build(
            false,
            false,
            &["m1:builds-mac-1", "m1:builds-mac-2", "builds-mac-1"],
        )
    };
    let other = LaneBuild {
        waits: Some(2),
        ..build(false, false, &["m1:builds-ios-1"])
    };
    let holding = build(false, false, &["m1:builds-mac-3"]);
    assert_eq!(
        queued_of(&[waiting, other, holding]),
        BTreeMap::from([
            ("local".to_string(), vec![6]),
            ("m1".to_string(), vec![6, 2])
        ])
    );
}

/// A ticket and a wait record of a builds from before an install changed
/// the state's format, whose names and text this builds cannot read, fail
/// no reading of the lane: their builds fail when they next read the line.
#[test]
fn an_earlier_builds_ticket_and_wait_fail_no_reading_of_the_lane() {
    let scratch = crate::testing::Scratch::new("lane-demand-earlier");
    let places = scratch.places();
    let queue = crate::queue::Queue::of(&places, "demo", Lane::MAC);
    std::fs::create_dir_all(queue.ticket_path("x").parent().unwrap()).unwrap();
    let pid = std::process::id();
    let _ticket = crate::queue::tests::plant_live_named(&queue, format!("{pid}-1-anywhere"));
    std::fs::write(queue.owned_wait_file(pid, 2), "builds-mac-1").unwrap();
    assert_eq!(lane_builds(&places, "demo", Lane::MAC).unwrap(), []);
}
