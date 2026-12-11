use super::*;

/// A Mac at normal pressure takes the action. One above it takes none and
/// says why, and reads nothing of its screen.
#[test]
fn a_mac_takes_an_action_only_at_normal_memory_pressure() {
    let unread = || panic!("the screen is read only at normal pressure");
    assert_eq!(refusal(Ok(Pressure::Normal), None), None);
    for (pressure, word) in [
        (Pressure::Warning, "warning"),
        (Pressure::Critical, "critical"),
    ] {
        assert_eq!(
            refusal(Ok(pressure), Some(&unread)),
            Some(format!("this Mac's memory pressure is {word}"))
        );
    }
    assert_eq!(
        refusal(
            Err(crate::fail::Fail::Message("no sysctl".to_string())),
            None
        ),
        Some("no sysctl".to_string())
    );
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
