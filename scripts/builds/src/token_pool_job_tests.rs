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

/// The token a builds process takes for its command leaves the FIFO and
/// goes back when the process lets it go.
#[test]
fn an_implicit_token_goes_back_to_the_fifo() {
    let scratch = crate::testing::Scratch::new("tp-implicit");
    let fifo = scratch.dir.join("fifo");
    crate::testing::fifo(&fifo);
    let keeper = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    let mut pool = crate::token_pool::Fifo::open(&fifo).unwrap();
    std::io::Write::write_all(&mut &keeper, b"+").unwrap();
    let token = Implicit::take(&fifo).unwrap();
    assert_eq!(crate::token_pool::Pipe::drain(&mut pool).unwrap(), 0);
    drop(token);
    assert_eq!(crate::token_pool::Pipe::drain(&mut pool).unwrap(), 1);
}
