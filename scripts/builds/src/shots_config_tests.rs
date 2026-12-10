use super::*;

#[test]
fn the_apps_of_a_shots_file_are_those_its_app_and_declared_lines_name() {
    let text = "app windows web\n\
        shots-declared android android/Shots\n\
        shots-declared mac mac/Shots\n\
        shots-preview .row .name .cell\n";
    let words: Vec<String> = lanes(text)
        .unwrap()
        .iter()
        .map(|lane| lane.word().to_string())
        .collect();
    assert_eq!(words, ["mac", "android", "windows"]);
}

#[test]
fn a_declared_line_of_an_app_no_line_gives_is_refused() {
    assert!(lanes("shots-declared tv tv/Shots\n").is_err());
}

#[test]
fn a_simulator_line_names_one_device_type_id() {
    let phone = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";
    let text = format!("simulator ios {phone}\nsimulator pad {phone}\n");
    assert_eq!(simulator_types(&text).unwrap(), [phone]);
    assert!(simulator_types("simulator ios iPhone 17\n").is_err());
}

#[test]
fn a_prefix_starts_with_the_app_whose_shots_it_selects() {
    let lanes = [Lane::MAC, Lane::ANDROID];
    assert_eq!(lane_of(&lanes, "android.seek.").unwrap(), Lane::ANDROID);
}

#[test]
fn a_prefix_of_an_app_the_repo_gives_no_shots_is_refused() {
    assert!(lane_of(&[Lane::MAC], "ios.seek.").is_err());
}
