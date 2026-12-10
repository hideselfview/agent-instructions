use super::*;

/// Only a 200 answer with a body is an endpoint's answer.
#[test]
fn reads_only_a_whole_answer() {
    let path = "/admin/scheduler/MAIN/workers";
    assert_eq!(
        body("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]", path).unwrap(),
        "[]"
    );
    let missing = body(
        "HTTP/1.1 404 Not Found\r\n\r\nNo scheduler named 'main'",
        path,
    )
    .unwrap_err()
    .text();
    assert!(missing.contains("No scheduler named 'main'"), "{missing}");
    assert!(body("HTTP/1.1 200 OK\r\n", path).is_err());
}
