use super::*;
use crate::testing::Scratch;
use std::sync::mpsc::channel;
use std::time::Duration;

#[test]
fn a_second_simulator_run_on_one_host_waits_for_the_first_and_names_it() {
    let scratch = Scratch::new("simulator-one-host");
    let places = scratch.places();
    let first = take(&places, "m1", "demo's ios-1, step test", &|_| (), &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(
        lock_of(&places, "m1").holder().unwrap().unwrap(),
        "demo's ios-1, step test"
    );
    let (announced, waiting) = channel();
    let (took, taken) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let second = take(
                &places,
                "m1",
                "other's ios-2, step shots",
                &|words| announced.send(words.to_string()).unwrap(),
                &|| false,
            )
            .unwrap()
            .unwrap();
            took.send(()).unwrap();
            drop(second);
        });
        let words = waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            words,
            "waiting for demo's ios-1, step test to release m1's simulator"
        );
        assert!(
            taken.recv_timeout(Duration::from_millis(300)).is_err(),
            "the second run took the simulator while the first held it"
        );
        drop(first);
        taken.recv_timeout(Duration::from_secs(10)).unwrap();
    });
    assert_eq!(lock_of(&places, "m1").holder().unwrap(), None);
}

#[test]
fn runs_on_two_hosts_hold_their_own_simulators() {
    let scratch = Scratch::new("simulator-two-hosts");
    let places = scratch.places();
    let _m1 = take(&places, "m1", "a", &|_| (), &|| false)
        .unwrap()
        .unwrap();
    let _local = take(&places, "local", "b", &|_| panic!("waited"), &|| false)
        .unwrap()
        .unwrap();
}
