use super::*;

fn build(gradle: bool, checkouts: &[&str]) -> LaneBuild {
    LaneBuild {
        uses: Uses { gradle },
        checkouts: checkouts.iter().map(|entry| entry.to_string()).collect(),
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
