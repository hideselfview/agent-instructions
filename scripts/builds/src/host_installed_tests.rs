use super::*;

/// What `ui_test_settings::SCRIPT` prints on a Mac with every setting on.
const UI_TESTS: &str = "ui_user=u
ui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode.
ui_developer_mode=Developer mode is currently enabled.
ui_developer_group=yes u is a member of _developer
";

/// A Mac says what the settings that UI tests need are, and a Linux host
/// says nothing of them.
#[test]
fn reads_what_a_host_has_installed() {
    let mac = parse_installed(&format!("os=Darwin\narch=arm64\n{UI_TESTS}")).unwrap();
    assert_eq!(
        mac,
        Installed {
            mac: Some(MacInstalled {
                ui_tests: crate::ui_test_settings::UiTestSettings {
                    user: "u".to_string(),
                    missing: Vec::new(),
                }
            })
        }
    );
    assert_eq!(
        parse_installed("os=Linux\narch=x86_64\n").unwrap(),
        Installed { mac: None }
    );
    assert!(parse_installed("os=Darwin\narch=arm64\n").is_err());
    assert!(parse_installed("").is_err());
}
