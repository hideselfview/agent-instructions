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
fn the_rule_name_gets_the_count_and_keeps_its_other_words() {
    assert_eq!(
        rule_name_with("apps-local+devices-1+checkouts-mac-2", 3),
        "apps-local+devices-3+checkouts-mac-2"
    );
    assert_eq!(rule_name_with("apps-local", 2), "apps-local+devices-2");
    assert_eq!(rule_name_with("", 2), "devices-2");
}

#[test]
fn setting_the_count_rewrites_the_live_rule_and_keeps_other_lines() {
    let scratch = crate::testing::Scratch::new("simulator-devices-set");
    let places = scratch.places();
    let file = places.live_rule_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "before-2026-12-08+devices-1\nset by hand\n").unwrap();
    set_count(&places, 2).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "before-2026-12-08+devices-2\nset by hand\n"
    );
    assert_eq!(Rule::live(&places).unwrap().devices_max, 2);
}

#[test]
fn a_host_that_keeps_no_devices_keeps_none_booted() {
    let scratch = crate::testing::Scratch::new("simulator-devices-kept");
    let places = scratch.places();
    let rule = Rule::named("devices-2").unwrap();
    assert_eq!(kept_on(&places, "local", &rule).unwrap(), 2);
}
