use super::*;

/// With no record this Mac runs the server; a recorded host runs it until
/// `local` removes the record.
#[test]
fn the_record_names_the_server_mac() {
    let scratch = crate::testing::Scratch::new("nativelink-server");
    let places = scratch.places();
    assert_eq!(host(&places).unwrap(), "local");
    record(&places, "m1").unwrap();
    assert_eq!(host(&places).unwrap(), "m1");
    record(&places, "local").unwrap();
    assert_eq!(host(&places).unwrap(), "local");
    assert!(!file(&places).exists());
}
