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
