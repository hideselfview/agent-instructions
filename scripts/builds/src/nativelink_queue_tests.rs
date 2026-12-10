use super::*;

/// What the 1.9.4 scheduler's admin endpoint answered on 2026-12-10 while a
/// genrule that asks for a display waited, with no worker offering one, and
/// three other actions of the queue's 100: two at the person's priority, and
/// one that named no cpu_count.
pub const ANSWER: &str = include_str!("../nativelink/admin-demand.json");

/// The recorded answer reads as four queued actions, one of which asks for a
/// display.
#[test]
fn reads_the_recorded_queue() {
    let queued = parse(ANSWER).unwrap();
    assert_eq!(queued.len(), 4);
    let display: Vec<&Queued> = queued
        .iter()
        .filter(|action| action.asks_for_display())
        .collect();
    let [display] = display.as_slice() else {
        panic!("one action asks for a display: {queued:?}");
    };
    assert_eq!(display.operation_id, "7c8d8dfd-f0fe-4bed-86f6-b873643f36e1");
    assert_eq!(display.queued_since_ms, 1796930064469);
    assert_eq!(display.platform_properties["cpu_count"], "1");
}

/// An action asks for a display only with a count above 0.
#[test]
fn a_display_of_0_asks_for_none() {
    let action = |display: &str| Queued {
        operation_id: "a".to_string(),
        queued_since_ms: 0,
        priority: 0,
        platform_properties: BTreeMap::from([("display".to_string(), display.to_string())]),
    };
    assert!(action("1").asks_for_display());
    assert!(action("2").asks_for_display());
    assert!(!action("0").asks_for_display());
    assert!(!action("").asks_for_display());
}
