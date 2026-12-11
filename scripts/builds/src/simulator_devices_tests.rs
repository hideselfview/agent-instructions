use super::*;

#[test]
fn the_first_devices_up_to_the_count_boot_when_shut_down() {
    assert_eq!(to_boot(3, &[2]), [1, 3]);
    assert_eq!(to_boot(1, &[1, 4]), Vec::<usize>::new());
}

#[test]
fn the_idle_devices_above_the_count_shut_down_highest_first() {
    assert_eq!(to_shut_down(1, &[1, 2, 3]), [3, 2]);
    assert_eq!(to_shut_down(3, &[1, 3]), Vec::<usize>::new());
    assert_eq!(to_shut_down(0, &[1]), [1]);
}

#[test]
fn setting_the_count_writes_it_and_a_missing_file_means_one() {
    let scratch = crate::testing::Scratch::new("simulator-devices-set");
    let places = scratch.places();
    assert_eq!(count(&places).unwrap(), 1);
    set_count(&places, 2).unwrap();
    assert_eq!(count(&places).unwrap(), 2);
    assert_eq!(kept_on(&places, "local").unwrap(), 2);
}

#[test]
fn a_file_that_names_no_count_fails_naming_the_file() {
    let scratch = crate::testing::Scratch::new("simulator-devices-bad");
    let places = scratch.places();
    let file = places.live_rule_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "devices-0\n").unwrap();
    let error = count(&places).unwrap_err().text();
    assert!(error.contains(&file.display().to_string()), "{error}");
}

#[test]
fn the_figure_counts_the_queued_actions_that_ask_for_a_simulator() {
    let scratch = crate::testing::Scratch::new("simulator-devices-figure");
    let places = scratch.places();
    let queued = crate::nativelink_queue::parse(
        r#"[{"operation_id": "a", "queued_since_ms": 1, "priority": 0, "platform_properties": {"simulator": "1"}},
            {"operation_id": "b", "queued_since_ms": 1, "priority": 0, "platform_properties": {"display": "1"}}]"#,
    )
    .unwrap();
    assert_eq!(figures(&places, Some(&queued)).unwrap()[0].waiting, Some(1));
    assert_eq!(figures(&places, None).unwrap()[0].waiting, None);
}
