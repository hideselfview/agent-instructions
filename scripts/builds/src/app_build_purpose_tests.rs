use super::*;

/// What the process <command> starts reads as its build's purpose.
fn told(command: &Command) -> Purpose {
    let setting = command
        .get_envs()
        .find(|(name, _)| *name == PICTURE_BUILD)
        .and_then(|(_, value)| value);
    Purpose::of_setting(setting)
}

#[test]
fn the_lane_of_a_picture_build_reads_that_it_makes_a_picture() {
    let mut command = Command::new("builds");
    Purpose::Picture.pass_to(&mut command);
    assert_eq!(told(&command), Purpose::Picture);
}

#[test]
fn the_lane_of_a_check_inherits_no_picture_setting() {
    let mut command = Command::new("builds");
    command.env(PICTURE_BUILD, "1");
    Purpose::Check.pass_to(&mut command);
    assert_eq!(told(&command), Purpose::Check);
}
