use super::*;

#[test]
fn the_launchd_job_runs_cleanup_on_a_timer_and_never_keeps_alive() {
    let files = job_files(
        manager(Os::Mac),
        Path::new("/h/.local/bin/builds"),
        Path::new("/h"),
    );
    assert_eq!(files.len(), 1);
    let text = &files[0].text;
    assert_eq!(
        files[0].path,
        "Library/LaunchAgents/local.builds-cleanup.plist"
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

#[test]
fn the_systemd_job_is_a_oneshot_service_with_a_timer() {
    let files = job_files(
        manager(Os::Linux),
        Path::new("/h/.local/bin/builds"),
        Path::new("/h"),
    );
    assert_eq!(files.len(), 2);
    assert!(
        files[0]
            .text
            .contains("Type=oneshot\nExecStart=/h/.local/bin/builds cleanup\n")
    );
    assert!(
        files[1]
            .text
            .contains("OnCalendar=*-*-* 00/6:00:00\nPersistent=true\n")
    );
    assert!(!files[1].text.contains("OnUnitActiveSec"));
    assert!(files[1].text.contains("Unit=local.builds-cleanup.service"));
}
