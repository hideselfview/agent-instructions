use super::*;

#[test]
fn files_that_fit_are_one_part() {
    assert_eq!(by_file(&["aa", "bb"], 10), ["aabb"]);
}

#[test]
fn a_file_that_passes_the_room_starts_the_next_part() {
    assert_eq!(by_file(&["aaaa", "bbbb", "cc"], 8), ["aaaabbbb", "cc"]);
}

#[test]
fn a_file_longer_than_the_room_is_a_part_of_its_own() {
    assert_eq!(by_file(&["a", "bbbbbb", "c"], 3), ["a", "bbbbbb", "c"]);
}

#[test]
fn no_files_make_no_parts() {
    assert!(by_file(&[], 5).is_empty());
}
