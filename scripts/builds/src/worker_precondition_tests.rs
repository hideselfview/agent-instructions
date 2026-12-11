use super::*;

fn unread() -> Option<String> {
    panic!("the screen is not read above normal pressure")
}

#[test]
fn a_mac_at_normal_pressure_takes_the_action() {
    assert_eq!(refusal(Ok(Pressure::Normal), None), None);
}

#[test]
fn a_mac_at_warning_pressure_takes_no_action_and_says_why() {
    assert_eq!(
        refusal(Ok(Pressure::Warning), Some(&unread)),
        Some("this Mac's memory pressure is warning".to_string())
    );
}

#[test]
fn a_mac_at_critical_pressure_takes_no_action_and_says_why() {
    assert_eq!(
        refusal(Ok(Pressure::Critical), Some(&unread)),
        Some("this Mac's memory pressure is critical".to_string())
    );
}

/// The action runs, and `builds worker-action` fails it with the error.
#[test]
fn a_mac_whose_pressure_cannot_be_read_refuses_nothing() {
    let error = crate::fail::Fail::Message("no sysctl".to_string());
    assert_eq!(refusal(Err(error), None), None);
}

/// A worker whose actions show windows also takes one only while the Mac can
/// show them.
#[test]
fn a_worker_whose_actions_show_windows_also_reads_the_screen() {
    let locked = || Some("this Mac cannot show windows: its screen is locked".to_string());
    let shows = || None;
    assert_eq!(refusal(Ok(Pressure::Normal), Some(&locked)), locked());
    assert_eq!(refusal(Ok(Pressure::Normal), Some(&shows)), None);
}
