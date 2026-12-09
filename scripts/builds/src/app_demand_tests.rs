use super::*;
use crate::lane::Lane;

fn running(lane: Lane, host: &str) -> Running {
    Running {
        pid: 1,
        repo: "demo".to_string(),
        lane,
        host: host.to_string(),
        tree: "side-1".to_string(),
        worktree: None,
        step: None,
        gradle: lane == Lane::ANDROID,
    }
}

#[test]
fn a_gradle_build_keeps_its_hosts_daemons() {
    let demand = demand_of(&[running(Lane::ANDROID, "m1")]);
    assert_eq!(demand["m1"], Demand { gradle: true });
    assert!(!demand.contains_key("local"));
}

#[test]
fn a_build_that_uses_no_daemons_counts_nowhere() {
    let demand = demand_of(&[running(Lane::IOS, "m1")]);
    assert_eq!(demand, BTreeMap::new());
}
