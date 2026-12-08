use super::*;
use crate::testing::Scratch;

#[test]
fn a_master_takes_the_host_limit_less_what_builds_leaves_for_git() {
    assert_eq!(capacity(10), 8);
    assert_eq!(capacity(2), 1);
    assert_eq!(capacity(1), 1);
    assert_eq!(master_of(7, 8), 0);
    assert_eq!(master_of(8, 8), 1);
    assert_eq!(master_of(31, 8), 3);
}

#[test]
fn each_master_has_a_socket_of_its_own() {
    let folder = Path::new("/b/.builds-ssh");
    assert_eq!(control_path(folder, 0), "/b/.builds-ssh/%C");
    assert_eq!(control_path(folder, 2), "/b/.builds-ssh/%C-2");
}

#[test]
fn the_limit_is_the_maxsessions_line_of_sshd_t() {
    assert_eq!(
        parse_limit("port 22\nmaxsessions 4\nmaxstartups 10:30:100\n"),
        Some(4)
    );
    assert_eq!(parse_limit("port 22\n"), None);
    assert_eq!(parse_limit("maxsessions many\n"), None);
}

#[test]
fn the_ninth_session_of_a_host_goes_to_a_second_master_and_a_freed_slot_is_used_again() {
    let scratch = Scratch::new("ssh-sessions-claim");
    let held: Vec<Slot> = (0..9)
        .map(|_| claim(&scratch.dir, "u@m1", 10).unwrap())
        .collect();
    let masters: Vec<usize> = held.iter().map(|slot| slot.master).collect();
    assert_eq!(masters, [0, 0, 0, 0, 0, 0, 0, 0, 1]);
    // Another host counts apart.
    assert_eq!(claim(&scratch.dir, "u@m2", 10).unwrap().master, 0);
    let mut held = held;
    held.remove(3);
    assert_eq!(claim(&scratch.dir, "u@m1", 10).unwrap().master, 0);
}

#[test]
fn a_command_keeps_its_slot_until_its_process_exits() {
    let scratch = Scratch::new("ssh-sessions-keep");
    let mut sleeping = Command::new("sleep");
    sleeping.arg("30");
    claim(&scratch.dir, "u@m1", 3)
        .unwrap()
        .keep_for(&mut sleeping);
    // This builds process dropped its copy with the command: the child alone
    // holds the slot.
    let mut child = sleeping.spawn().unwrap();
    drop(sleeping);
    // A limit of 3 leaves one session on a master, and it stays taken, so the next claim moves on.
    assert_eq!(claim(&scratch.dir, "u@m1", 3).unwrap().master, 1);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(claim(&scratch.dir, "u@m1", 3).unwrap().master, 0);
}

#[test]
fn the_limit_read_from_a_host_is_recorded_whole() {
    let scratch = Scratch::new("ssh-sessions-limit");
    assert_eq!(recorded_limit(&scratch.dir, "u@m1"), None);
    record_limit(&scratch.dir, "u@m1", 6).unwrap();
    assert_eq!(recorded_limit(&scratch.dir, "u@m1"), Some(6));
    assert_eq!(recorded_limit(&scratch.dir, "u@m2"), None);
}
