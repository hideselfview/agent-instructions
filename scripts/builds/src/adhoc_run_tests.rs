use super::*;

#[test]
fn a_command_is_named_for_its_program_unless_named() {
    assert_eq!(default_name("python3"), "python3");
    assert_eq!(default_name("/usr/bin/find"), "find");
}
