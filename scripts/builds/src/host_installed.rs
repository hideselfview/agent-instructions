//! What each host, this Mac included, has set up for UI tests: the settings
//! that UI tests need (ui_test_settings.rs). `fix` reads them every 5 minutes
//! and puts a question on the stack for each Mac that lacks one
//! (host_setting_stack.rs).

use crate::checkout::parallel_map;
use crate::fail::Result;
use crate::host::{Host, Ssh};
use crate::places::Places;
use crate::remote::Transport;

/// What a host has set up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The settings that UI tests need on this host, which `builds host
    /// setup` turns on.
    pub ui_tests: crate::ui_test_settings::UiTestSettings,
}

/// Runs on a host, and on this Mac, to print what `parse_installed` reads:
/// the host's platform and the settings that UI tests need.
fn installed_script() -> String {
    format!(
        "{}\n{}",
        crate::host_platform::SCRIPT,
        crate::ui_test_settings::SCRIPT
    )
}

/// Reads what `installed_script` printed.
fn parse_installed(text: &str) -> Result<Installed> {
    crate::host_platform::Platform::parse(text)?;
    Ok(Installed {
        ui_tests: crate::ui_test_settings::parse(text)?,
    })
}

/// Asks <host> what it has installed; for this Mac, <places>' home holds
/// what it has. The error says what went wrong asking.
pub fn read_installed(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
) -> std::result::Result<Installed, String> {
    let transport = Transport { places, ssh, host };
    let printed = transport
        .ask(
            &format!("{}{}", crate::remote::root_script(host), installed_script()),
            "asking what it has installed",
        )
        .map_err(|fail| fail.text())??;
    parse_installed(&printed).map_err(|fail| fail.text())
}

/// What one host said it has installed, or why asking failed.
pub struct HostInstalled {
    pub host: String,
    pub read: std::result::Result<Installed, String>,
}

/// Asks every host in <hosts>, this Mac included, at the same time.
pub fn read_all_installed(places: &Places, ssh: &Ssh, hosts: &[Host]) -> Vec<HostInstalled> {
    parallel_map(hosts, |host| HostInstalled {
        host: host.name.clone(),
        read: read_installed(places, ssh, host),
    })
}

#[cfg(test)]
#[path = "host_installed_tests.rs"]
mod tests;
