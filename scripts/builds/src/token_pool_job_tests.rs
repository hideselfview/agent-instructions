use super::*;

/// A job's commands get its FIFO as `BUILDS_TOKENS` and as make's
/// jobserver, for make and for cargo.
#[test]
fn the_variables_name_the_fifo_for_builds_make_and_cargo() {
    assert_eq!(
        variables_of(Path::new("/v/.token-pool/jobs/7.0")),
        [
            ("BUILDS_TOKENS", "/v/.token-pool/jobs/7.0".to_string()),
            (
                "MAKEFLAGS",
                "--jobserver-auth=fifo:/v/.token-pool/jobs/7.0".to_string()
            ),
            (
                "CARGO_MAKEFLAGS",
                "-j --jobserver-auth=fifo:/v/.token-pool/jobs/7.0".to_string()
            ),
        ]
    );
}

/// A job that finds `builds install` replacing the pool does not join the
/// pool that ends its jobs, and does not fail: it waits for the install.
#[test]
fn a_job_waits_while_an_install_replaces_the_pool() {
    let dir = crate::testing::test_dir("job-replacing");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = crate::token_pool::socket(&dir);
    let line = crate::token_pool_serve::join_line(1, 2, &dir.join("jobs/2.0"), "job");
    let replacing =
        crate::flock::lock_creating(&crate::token_pool::replacing_file(&dir), libc::LOCK_EX)
            .unwrap();
    match try_join(&socket, &line).unwrap() {
        Again::Replacing(why) => assert!(why.contains("replaces the token pool"), "{why}"),
        _ => panic!("the job joined, or failed, instead of waiting for the install"),
    }
    drop(replacing);
    assert!(
        matches!(try_join(&socket, &line).unwrap(), Again::NotYet(_)),
        "with the lock released, the job asks the pool, which is not there"
    );
}
