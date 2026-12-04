use super::*;
use crate::testing::Scratch;

/// The record of the running session <name> in the scratch folder, a file of
/// its own that names this test's process, as Claude Code writes one.
fn session_file(scratch: &Scratch, name: &str) -> std::path::PathBuf {
    scratch
        .places()
        .claude_sessions()
        .join(format!("{}-{name}.json", std::process::id()))
}

/// An owner whose session runs, in the scratch folder.
pub fn owner_in(scratch: &Scratch, name: &str) -> Owner {
    let worktree = scratch.places().root.join(format!("{name}-worktree"));
    let session = format!("{name}-session");
    let file = session_file(scratch, name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let me = std::process::id();
    let started = crate::job_claim::now_nanos() / 1_000_000;
    std::fs::write(
        &file,
        format!(r#"{{"pid":{me},"sessionId":"{session}","startedAt":{started}}}"#),
    )
    .unwrap();
    Owner { worktree, session }
}

/// Ends <owner>'s session, which <owner_in> started as <name>.
pub fn end_session(scratch: &Scratch, name: &str) {
    std::fs::remove_file(session_file(scratch, name)).unwrap();
}

#[test]
fn an_owner_has_one_checkout_on_each_host_and_no_other_owner_has_it() {
    let scratch = Scratch::new("owner-give");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let first = owner_in(&scratch, "one");
    let second = owner_in(&scratch, "two");
    give(&places, "demo", Lane::MAC, &first, "app-1").unwrap();
    give(&places, "demo", Lane::MAC, &second, "app-2").unwrap();
    let owners = read(&places, "demo", Lane::MAC).unwrap();
    assert_eq!(owners.checkouts_of(&first), vec!["app-1"]);
    assert_eq!(owners.checkouts_of(&second), vec!["app-2"]);
    assert_eq!(owners.owner_of("app-1"), Some(&first));
    assert!(owners.reserves("app-2") && !owners.reserves("app-3"));
    assert_eq!(
        read(&places, "demo", Lane::ANDROID).unwrap(),
        Owners::default()
    );
    assert!(
        give(&places, "demo", Lane::MAC, &first, "app-3")
            .unwrap_err()
            .text()
            .contains("already has app-1")
    );
    give(&places, "demo", Lane::MAC, &first, "m1:app-4").unwrap();
    let owners = read(&places, "demo", Lane::MAC).unwrap();
    assert_eq!(owners.checkouts_of(&first), vec!["app-1", "m1:app-4"]);
    assert_eq!(owners.checkout_on(&first, "m1"), Some("m1:app-4"));
    assert_eq!(owners.checkout_on(&second, "m1"), None);
}

#[test]
fn a_checkout_is_nobodys_once_its_owners_session_has_ended() {
    let scratch = Scratch::new("owner-session-ended");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let owner = owner_in(&scratch, "one");
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    end_session(&scratch, "one");
    let owners = read(&places, "demo", Lane::MAC).unwrap();
    assert!(!owners.reserves("app-1"));
    // The next write drops the record.
    let next = owner_in(&scratch, "two");
    give(&places, "demo", Lane::MAC, &next, "app-2").unwrap();
    let text = std::fs::read_to_string(places.root.join("demo").join(Lane::MAC.owners_file_name()))
        .unwrap();
    assert!(!text.contains("app-1"), "{text}");
}

#[test]
fn an_owner_hears_once_that_builds_took_its_checkout() {
    let scratch = Scratch::new("owner-lost");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let owner = owner_in(&scratch, "one");
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    let took = take_from_owner(&places, "demo", Lane::MAC, "app-1", "disk was low").unwrap();
    assert_eq!(took, Some(owner.clone()));
    assert!(!read(&places, "demo", Lane::MAC).unwrap().reserves("app-1"));
    let said = take_notice(&places, "demo", Lane::MAC, &owner)
        .unwrap()
        .unwrap();
    assert!(
        said.contains("app-1") && said.contains("disk was low"),
        "{said}"
    );
    assert_eq!(
        take_notice(&places, "demo", Lane::MAC, &owner).unwrap(),
        None
    );
    // A checkout nobody owns has no one to tell.
    assert_eq!(
        take_from_owner(&places, "demo", Lane::MAC, "app-2", "disk was low").unwrap(),
        None
    );
}

#[test]
fn the_checkouts_of_a_worktree_are_found_in_every_lane_of_its_repo() {
    let scratch = Scratch::new("owner-worktree");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let worktree = places.root.join("dev/demo-worktrees/side-3");
    let owner = Owner {
        worktree: worktree.clone(),
        ..owner_in(&scratch, "agent-x")
    };
    give(&places, "demo", Lane::MAC, &owner, "mac-1").unwrap();
    give(
        &places,
        "demo",
        Lane::ANDROID,
        &owner,
        "m1:builds-android-2",
    )
    .unwrap();
    let found = checkouts_of_worktree(&places, worktree.to_str().unwrap()).unwrap();
    assert_eq!(
        found,
        [
            (Lane::MAC, "mac-1".to_string()),
            (Lane::ANDROID, "m1:builds-android-2".to_string())
        ]
    );
    assert_eq!(
        checkouts_of_worktree(&places, "/elsewhere/demo-worktrees/side-9").unwrap(),
        []
    );
    assert_eq!(checkouts_of_worktree(&places, "/w/side-1").unwrap(), []);
    let words = owner.words();
    assert!(
        words.contains("agent-x") && words.contains("side-3"),
        "{words}"
    );
}

#[test]
fn a_record_of_sessions_that_cannot_be_read_is_an_error_and_not_an_ended_agent() {
    let scratch = Scratch::new("owner-sessions-unreadable");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let owner = owner_in(&scratch, "one");
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    let broken = places.claude_sessions().join("broken.json");
    std::fs::write(&broken, "{").unwrap();
    let read_error = read(&places, "demo", Lane::MAC);
    assert!(
        read_error
            .unwrap_err()
            .text()
            .contains("reading the running Claude Code sessions"),
        "the record was read as an agent that ended"
    );
    // The record is still there once the sessions can be read.
    std::fs::remove_file(&broken).unwrap();
    assert!(read(&places, "demo", Lane::MAC).unwrap().reserves("app-1"));
}

#[test]
fn an_owner_whose_checkout_builds_took_is_one_that_lost_it_until_it_gets_another() {
    let scratch = Scratch::new("owner-took");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let owner = owner_in(&scratch, "one");
    let lent_to = owner_in(&scratch, "two");
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    give(&places, "demo", Lane::MAC, &lent_to, "app-2").unwrap();
    assert!(!took_checkout_from(&places, "demo", Lane::MAC, &owner).unwrap());
    lend(
        &places,
        "demo",
        Lane::MAC,
        "app-2",
        std::process::id() as i32,
    )
    .unwrap();
    assert!(!took_checkout_from(&places, "demo", Lane::MAC, &lent_to).unwrap());
    take_from_owner(&places, "demo", Lane::MAC, "app-1", "disk was low").unwrap();
    assert!(took_checkout_from(&places, "demo", Lane::MAC, &owner).unwrap());
    // Hearing of the loss does not end it.
    take_notice(&places, "demo", Lane::MAC, &owner).unwrap();
    assert!(took_checkout_from(&places, "demo", Lane::MAC, &owner).unwrap());
    give(&places, "demo", Lane::MAC, &owner, "app-3").unwrap();
    assert!(!took_checkout_from(&places, "demo", Lane::MAC, &owner).unwrap());
}
