use super::*;

#[test]
fn the_launchd_job_runs_cleanup_on_a_timer_and_never_keeps_alive() {
    let text = &plist(
        Path::new("/h/.local/bin/builds"),
        Path::new("/h/Library/Logs/builds-cleanup.log"),
    );
    assert!(text.contains("<string>/h/.local/bin/builds</string>"));
    assert!(text.contains("<string>cleanup</string>\n  </array>"));
    assert!(!text.contains("StartInterval</key>"), "{text}");
    let hours: Vec<&str> = text
        .split("<key>Hour</key>\n      <integer>")
        .skip(1)
        .map(|rest| rest.split('<').next().unwrap())
        .collect();
    assert_eq!(hours, ["0", "6", "12", "18"], "{text}");
    assert!(!text.contains("KeepAlive"));
}
