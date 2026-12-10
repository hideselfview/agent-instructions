use super::*;
use crate::testing::Scratch;

/// What the first step of these tests' builds asks its host for: no thing
/// of its host.
const STEP: crate::reservations::Things = crate::reservations::Things {
    simulator: false,
    gradle: false,
    window: None,
};

/// A program in place of ssh that answers a host probe with <load> on one
/// core and runs nothing else.
fn ssh_with_load(dir: &std::path::Path, load: &str) -> Ssh {
    let ssh = crate::testing::ssh_program(dir, &crate::testing::probe_answer(load));
    crate::testing::stand_in_top(dir);
    ssh
}

/// The places of a scratch machine that knows the host m1.
fn places_with_host(scratch: &Scratch) -> Places {
    let places = scratch.places();
    // This Mac's free disk is read from its home.
    std::fs::create_dir_all(&places.home).unwrap();
    let ssh = ssh_with_load(&scratch.dir.join("add"), "0.00");
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    places
}

fn takes(places: &Places, allowed: Where) -> Takes {
    Takes {
        allowed,
        rule: crate::testing::live_rule(places),
        windows: Default::default(),
        need: STEP,
        floor_kib: 0,
    }
}

/// The host a build that is not the person's picks, but for those in
/// <left>.
fn pick(hosts: &mut Hosts, left: &[String]) -> Result<(String, Vec<String>)> {
    hosts.pick(
        left,
        ((&crate::token_place::new_name(), 1_000, "build"), false),
        &|_| Ok(crate::token_place::Extra::default()),
        &|_| {},
    )
}

#[test]
fn a_build_that_must_run_here_goes_to_this_mac_and_to_no_other() {
    let scratch = Scratch::new("place-here");
    let places = places_with_host(&scratch);
    let ssh = ssh_with_load(&scratch.dir.join("ssh"), "0.00");
    let here = takes(&places, Where::Here);
    let mut hosts = Hosts::new(&places, &ssh, Lane::ANDROID, &here);
    assert_eq!(pick(&mut hosts, &[]).unwrap().0, host::LOCAL);
    let Err(error) = pick(&mut hosts, &[host::LOCAL.to_string()]) else {
        panic!("a build that left this Mac has no other Mac it may run on");
    };
    let text = error.text();
    assert!(text.contains("no other Mac"), "{text}");
}

/// With no token pool to tell the Macs apart, this Mac goes first while the
/// first step starts on both, and a build that left it goes to the other.
#[test]
fn a_build_goes_to_this_mac_on_a_tie_and_to_the_other_once_it_left_this_one() {
    let scratch = Scratch::new("place-tie");
    let places = places_with_host(&scratch);
    let ssh = ssh_with_load(&scratch.dir.join("ssh"), "0.00");
    let anywhere = takes(&places, Where::Anywhere);
    let mut hosts = Hosts::new(&places, &ssh, Lane::ANDROID, &anywhere);
    assert_eq!(pick(&mut hosts, &[]).unwrap().0, host::LOCAL);
    assert_eq!(
        pick(&mut hosts, &[host::LOCAL.to_string()]).unwrap().0,
        "m1"
    );
}

#[test]
fn a_host_that_does_not_answer_is_passed_over_and_named_when_it_was_the_only_one() {
    let scratch = Scratch::new("place-unreachable");
    let places = places_with_host(&scratch);
    let dir = scratch.dir.join("down");
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("ssh");
    crate::testing::executable(
        &program,
        "#!/bin/sh\necho 'ssh: connect to host m1 port 22: Connection refused' >&2\nexit 255\n",
    );
    let down = crate::testing::ssh_at(&program);
    let only_m1 = takes(&places, Where::on_host("m1"));
    let mut hosts = Hosts::new(&places, &down, Lane::ANDROID, &only_m1);
    let Err(error) = pick(&mut hosts, &[]) else {
        panic!("the only Mac the build may run on is down");
    };
    let text = error.text();
    assert!(
        text.contains("m1") && text.contains("Connection refused"),
        "{text}"
    );
}
