use super::*;

fn names(files: &[&str]) -> Vec<String> {
    files.iter().map(|file| file.to_string()).collect()
}

const ENTRY: &str = "Before: agents re-read each changed section. Now: they read one line.";

#[test]
fn a_change_of_the_workflow_help_with_no_entry_is_refused() {
    let why = refusal(&names(&[ACKNOWLEDGED[0]]), &[]).expect("refused");
    assert!(why.contains("adds no entry"), "{why}");
    assert!(why.contains(ACKNOWLEDGED[0]), "{why}");
}

#[test]
fn a_change_of_the_lists_overview_with_no_entry_is_refused() {
    assert!(refusal(&names(&[ACKNOWLEDGED[1]]), &[]).is_some());
}

#[test]
fn a_change_with_an_entry_passes() {
    let staged = names(&[ACKNOWLEDGED[0], CHANGELOG]);
    assert_eq!(refusal(&staged, &[ENTRY.to_string()]), None);
}

#[test]
fn blank_added_lines_are_no_entry() {
    assert!(refusal(&names(&[ACKNOWLEDGED[0]]), &["  ".to_string()]).is_some());
}

#[test]
fn a_commit_that_changes_neither_page_needs_no_entry() {
    assert_eq!(refusal(&names(&["scripts/builds/src/help.txt"]), &[]), None);
}

#[test]
fn an_added_line_that_is_no_entry_is_refused() {
    let staged = names(&[ACKNOWLEDGED[0], CHANGELOG]);
    let why = refusal(&staged, &["Reworded the opening.".to_string()]).expect("refused");
    assert!(why.contains("Reworded the opening."), "{why}");
}

#[test]
fn an_entry_names_what_agents_did_and_what_they_do_now() {
    assert!(is_entry(ENTRY));
    assert!(!is_entry("Before: . Now: they read one line."));
    assert!(!is_entry("Before: agents re-read. Now: "));
    assert!(!is_entry("Now: x. Before: y."));
}

#[test]
fn every_line_of_the_help_changelog_is_an_entry() {
    for line in crate::help::HELP_CHANGELOG
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        assert!(is_entry(line), "{line}");
    }
}
