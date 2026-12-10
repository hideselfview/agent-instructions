use super::*;

#[test]
fn a_stored_line_names_inputs_outputs_env_or_deps() {
    let mut stored = Stored::default();
    stored.add("inputs", vec!["src".into()]).unwrap();
    assert_eq!(stored.lacks(), Some("outputs"));
    stored.add("outputs", vec!["out".into()]).unwrap();
    assert_eq!(stored.lacks(), None);
    assert!(stored.add("files", vec!["x".into()]).is_err());
    assert!(stored.add("env", vec![]).is_err());
    let wrapped = stored.wrap("bridge", &["./make.sh".to_string()]);
    assert_eq!(wrapped[..3], ["builds", COMMAND, "bridge"]);
    assert_eq!(wrapped[4..], ["--", "./make.sh"]);
}
