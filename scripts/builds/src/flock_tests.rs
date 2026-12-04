use super::*;
use crate::testing::Scratch;
use std::sync::mpsc;

#[test]
fn a_wait_for_another_job_says_again_while_it_lasts() {
    let scratch = Scratch::new("flock-wait-says");
    let path = scratch.dir.join("1.100.1.prepare.lock");
    let held = try_lock_creating(&path, libc::LOCK_EX)
        .unwrap()
        .expect("the lock is free");
    let (said, heard) = mpsc::channel();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            wait_for_saying_every(
                &path,
                libc::LOCK_EX,
                "adds to Rust toolchain 1.100.1",
                &move |words| {
                    let _ = said.send(words);
                },
                std::time::Duration::from_millis(50),
            )
        });
        for _ in 0..3 {
            assert_eq!(
                heard.recv().unwrap(),
                "builds waits while another builds job adds to Rust toolchain 1.100.1"
            );
        }
        drop(held);
        waiter.join().unwrap().unwrap();
    });
}
