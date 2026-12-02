use super::*;
use crate::testing::Scratch;

/// An owner whose claim exists, in the scratch folder.
pub fn owner_in(scratch: &Scratch, name: &str) -> Owner {
    let worktree = scratch.places().root.join(format!("{name}-worktree"));
    let claim = scratch.places().root.join(format!("{name}-claim"));
    std::fs::write(&claim, "agent-x\t2026-11-30 22:54\n").unwrap();
    Owner { worktree, claim }
}

#[test]
fn an_owner_has_the_checkout_it_was_given_and_no_other_does() {
    let scratch = Scratch::new("owner-give");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let first = owner_in(&scratch, "one");
    let second = owner_in(&scratch, "two");
    give(&places, "demo", Lane::MAC, &first, "app-1").unwrap();
    give(&places, "demo", Lane::MAC, &second, "app-2").unwrap();
    let owners = read(&places, "demo", Lane::MAC).unwrap();
    assert_eq!(owners.checkout_of(&first), Some("app-1"));
    assert_eq!(owners.checkout_of(&second), Some("app-2"));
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
}

#[test]
fn a_checkout_is_nobodys_once_its_owners_claim_is_gone() {
    let scratch = Scratch::new("owner-claim-gone");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let owner = owner_in(&scratch, "one");
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    std::fs::remove_file(&owner.claim).unwrap();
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
    let claim = places.root.join("claim");
    std::fs::write(&claim, "agent-x\t2026-11-30 22:54\n").unwrap();
    let worktree = places.root.join("dev/demo-worktrees/side-3");
    let owner = Owner {
        worktree: worktree.clone(),
        claim: claim.clone(),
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
    let words = owner.words().unwrap();
    assert!(
        words.contains("agent-x") && words.contains("side-3"),
        "{words}"
    );
}

#[test]
fn a_claim_that_cannot_be_looked_for_is_an_error_and_not_an_ended_agent() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("owner-stat-error");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let closed = places.root.join("closed");
    std::fs::create_dir_all(&closed).unwrap();
    let claim = closed.join("claim");
    std::fs::write(&claim, "agent-x\t2026-11-30 22:54\n").unwrap();
    let owner = Owner {
        worktree: places.root.join("side-3"),
        claim,
    };
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let read_error = read(&places, "demo", Lane::MAC);
    let lives_error = owner.lives();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        read_error.unwrap_err().text().contains("looking for"),
        "the record was read as an agent that ended"
    );
    assert!(lives_error.is_err());
    // The record is still there once the claim can be looked for.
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

#[test]
fn an_owner_builds_in_its_own_checkout_unless_a_build_of_another_agent_has_it_lent() {
    let scratch = Scratch::new("owner-in-its-own");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    let owner = owner_in(&scratch, "one");
    let stranger = owner_in(&scratch, "two");
    assert!(
        !read(&places, "demo", Lane::MAC)
            .unwrap()
            .builds_in_its_own(&owner)
    );
    give(&places, "demo", Lane::MAC, &owner, "app-1").unwrap();
    assert!(
        read(&places, "demo", Lane::MAC)
            .unwrap()
            .builds_in_its_own(&owner)
    );
    assert!(
        !read(&places, "demo", Lane::MAC)
            .unwrap()
            .builds_in_its_own(&stranger)
    );
    lend(
        &places,
        "demo",
        Lane::MAC,
        "app-1",
        std::process::id() as i32,
    )
    .unwrap();
    assert!(
        !read(&places, "demo", Lane::MAC)
            .unwrap()
            .builds_in_its_own(&owner)
    );
}
