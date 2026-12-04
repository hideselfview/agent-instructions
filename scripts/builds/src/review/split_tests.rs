use super::*;

fn file(path: &str, text: &str) -> FileDiff {
    FileDiff {
        path: path.to_string(),
        renamed_from: None,
        text: text.to_string(),
    }
}

fn paths(parts: &[Vec<FileDiff>]) -> Vec<Vec<&str>> {
    parts
        .iter()
        .map(|part| part.iter().map(|file| file.path.as_str()).collect())
        .collect()
}

#[test]
fn files_that_fit_are_one_part() {
    let parts = by_file(vec![file("a", "aa"), file("b", "bb")], 10);
    assert_eq!(paths(&parts), [["a", "b"]]);
}

#[test]
fn a_file_that_passes_the_room_starts_the_next_part() {
    let files = vec![file("a", "aaaa"), file("b", "bbbb"), file("c", "cc")];
    assert_eq!(paths(&by_file(files, 8)), [vec!["a", "b"], vec!["c"]]);
}

#[test]
fn a_file_longer_than_the_room_is_a_part_of_its_own() {
    let files = vec![file("a", "a"), file("b", "bbbbbb"), file("c", "c")];
    assert_eq!(paths(&by_file(files, 3)), [["a"], ["b"], ["c"]]);
}

#[test]
fn no_files_make_no_parts() {
    assert!(by_file(Vec::new(), 5).is_empty());
}

#[test]
fn the_limit_is_half_the_context_at_two_bytes_a_token() {
    assert_eq!(prompt_limit(1_000_000), 1_000_000);
}
