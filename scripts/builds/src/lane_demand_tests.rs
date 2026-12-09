use super::*;

fn build(gradle: bool, checkouts: &[&str]) -> LaneBuild {
    LaneBuild {
        uses: Uses { gradle },
        checkouts: checkouts.iter().map(|entry| entry.to_string()).collect(),
        waits: None,
    }
}

#[test]
fn a_gradle_build_keeps_its_hosts_daemons() {
    let demand = demand_of(&[build(true, &["m1:builds-android-1"])]);
    assert_eq!(demand["m1"], Demand { gradle: true });
}

#[test]
fn a_waiting_gradle_build_counts_on_each_host_it_may_use() {
    let demand = demand_of(&[build(
        true,
        &[
            "builds-android-1",
            "builds-android-2",
            "m1:builds-android-1",
        ],
    )]);
    assert_eq!(demand["local"], Demand { gradle: true });
    assert_eq!(demand["m1"], Demand { gradle: true });
}

#[test]
fn a_build_that_uses_no_daemons_counts_nowhere() {
    let demand = demand_of(&[build(false, &["m1:builds-ios-1"])]);
    assert_eq!(demand, BTreeMap::new());
}

#[test]
fn a_waiting_build_counts_its_first_steps_cores_once_on_each_host_it_may_take_and_a_holder_on_none()
{
    let waiting = LaneBuild {
        waits: Some(6),
        ..build(
            false,
            &["m1:builds-mac-1", "m1:builds-mac-2", "builds-mac-1"],
        )
    };
    let other = LaneBuild {
        waits: Some(2),
        ..build(false, &["m1:builds-ios-1"])
    };
    let holding = build(false, &["m1:builds-mac-3"]);
    assert_eq!(
        queued_of(&[waiting, other, holding]),
        BTreeMap::from([
            ("local".to_string(), vec![6]),
            ("m1".to_string(), vec![6, 2])
        ])
    );
}
