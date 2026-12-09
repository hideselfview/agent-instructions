//! The settings a Mac needs before XCTest can run UI tests there while nobody
//! is at its screen. Without them, XCTest asks for a password on the Mac's
//! screen, or gives up and prints "Timed out while enabling automation mode"
//! (`automationmodetool` then says the device requires user authentication),
//! and the test class runs no tests.
//!
//! Each setting is a fact about one host, this Mac included: `builds host
//! setup` checks it and turns it on through sudo when a person is at the
//! terminal; `builds fix` reads it (host_installed.rs) and puts a question on the stack for
//! each host that lacks one; and
//! an app build whose step timed out turning on automation mode records the
//! host as refusing mac and ios app builds (host.rs), which setup removes once the
//! settings are in place.

use crate::fail;
use crate::fail::Result;
use crate::host::{self, Host, Refused, Ssh};
use crate::places::Places;

/// What XCTest prints, within a line, when it could not turn on automation
/// mode for a UI test because the host asked for a password.
pub const AUTOMATION_TIMED_OUT: &str = "Timed out while enabling automation mode";

/// One setting that UI tests need on a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Automation Mode turns on without asking for a password.
    AutomationMode,
    /// Developer mode (`DevToolsSecurity`) is on, so a member of _developer
    /// may debug and control other processes without a password.
    DeveloperMode,
    /// The user that runs builds there is a member of the _developer group.
    DeveloperGroup,
}

impl Setting {
    pub const ALL: [Setting; 3] = [
        Setting::AutomationMode,
        Setting::DeveloperMode,
        Setting::DeveloperGroup,
    ];

    /// The setting in words, for <user>.
    pub fn what(self, user: &str) -> String {
        match self {
            Setting::AutomationMode => "Automation Mode without a password".to_string(),
            Setting::DeveloperMode => "developer mode".to_string(),
            Setting::DeveloperGroup => format!("{user} in the _developer group"),
        }
    }

    /// The command that turns the setting on for <user>.
    pub fn command(self, user: &str) -> String {
        match self {
            Setting::AutomationMode => {
                "sudo automationmodetool enable-automationmode-without-authentication".to_string()
            }
            Setting::DeveloperMode => "sudo DevToolsSecurity -enable".to_string(),
            Setting::DeveloperGroup => {
                format!("sudo dseditgroup -o edit -a {user} -t user _developer")
            }
        }
    }

    /// The key of the line `SCRIPT` prints for the setting.
    pub fn key(self) -> &'static str {
        match self {
            Setting::AutomationMode => "ui_automation",
            Setting::DeveloperMode => "ui_developer_mode",
            Setting::DeveloperGroup => "ui_developer_group",
        }
    }

    /// Whether <said>, the line `SCRIPT` printed for the setting, says the
    /// setting is on. Anything else, a tool that is not there included,
    /// counts as off.
    pub fn on_in(self, said: &str) -> bool {
        match self {
            Setting::AutomationMode => said.contains("DOES NOT REQUIRE user authentication"),
            Setting::DeveloperMode => said.contains("enabled") && !said.contains("disabled"),
            Setting::DeveloperGroup => said.starts_with("yes "),
        }
    }
}

/// What a host said about its settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiTestSettings {
    /// The user that runs builds there, which setup adds to the _developer
    /// group.
    pub user: String,
    /// The settings that are off, in `Setting::ALL`'s order.
    pub missing: Vec<Setting>,
}

impl UiTestSettings {
    /// The settings that are off, in words.
    fn whats(&self) -> String {
        self.missing
            .iter()
            .map(|setting| setting.what(&self.user))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The commands that turn on the settings that are off.
    fn commands(&self) -> Vec<String> {
        self.missing
            .iter()
            .map(|setting| setting.command(&self.user))
            .collect()
    }
}

/// The lines a Mac runs to print `ui_automation=`, what `automationmodetool`
/// says about Automation Mode (`Setting::AutomationMode`), or `failed: <what
/// the shell said>` when it cannot run the tool. The display
/// reading (host_display.rs) prints it too.
macro_rules! automation_script {
    () => {
        r#"said=$(automationmodetool 2>&1); status=$?
if [ $status -ge 126 ]; then echo "ui_automation=failed: $(printf '%s\n' "$said" | head -n 1)"; else echo "ui_automation=$(printf '%s\n' "$said" | tr '\n' ' ')"; fi"#
    };
}
pub(crate) use automation_script;

/// Runs on a host, and on this Mac, to print what `parse` reads: the user,
/// then one line per setting that holds all its tool printed. Each tool only
/// reads.
pub const SCRIPT: &str = concat!(
    r#"echo "ui_user=$(id -un)"
"#,
    automation_script!(),
    r#"
echo "ui_developer_mode=$(/usr/sbin/DevToolsSecurity -status 2>&1 | tr '\n' ' ')"
echo "ui_developer_group=$(/usr/sbin/dseditgroup -o checkmember -m "$(id -un)" _developer 2>&1 | tr '\n' ' ')""#
);

/// Reads what `SCRIPT` printed, among other lines.
pub fn parse(text: &str) -> Result<UiTestSettings> {
    let value = |key: &str| crate::host::answer_value(text, key);
    let user = match value("ui_user") {
        Some(user)
            if !user.is_empty()
                && user
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) =>
        {
            user.to_string()
        }
        _ => fail!("the host's answer has no user name builds can use: {text:?}"),
    };
    let mut missing = Vec::new();
    for setting in Setting::ALL {
        let Some(said) = value(setting.key()) else {
            fail!("the host's answer has no {} line: {text:?}", setting.key());
        };
        if !setting.on_in(said) {
            missing.push(setting);
        }
    }
    Ok(UiTestSettings { user, missing })
}

/// Asks <host> for its settings.
pub fn read(places: &Places, ssh: &Ssh, host: &Host) -> Result<UiTestSettings> {
    let transport = crate::remote::Transport { places, ssh, host };
    parse(&transport.capture(SCRIPT, "checking the settings that UI tests need")?)
}

/// `builds host setup`'s step for these settings: checks them on <host>, and
/// when some are off, turns them on there through sudo (`host::sudo_step`),
/// which fails with no one at this terminal to type the password. Once all
/// are on, it removes the host's record of UI tests timing out, so mac app
/// builds use the host again. Returns what it says about the host.
pub fn set_up(places: &Places, ssh: &Ssh, host: &Host, at_terminal: bool) -> Result<String> {
    set_up_with(
        places,
        &host.name,
        at_terminal,
        read(places, ssh, host)?,
        &mut |script| host::run_at_terminal(ssh, host, script),
    )
}

/// `set_up`, with <settings> as the host said them and <run> running a
/// script there at this terminal.
fn set_up_with(
    places: &Places,
    name: &str,
    at_terminal: bool,
    settings: UiTestSettings,
    run: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<String> {
    let said = if settings.missing.is_empty() {
        "has the settings that UI tests need".to_string()
    } else {
        host::sudo_step(
            name,
            at_terminal,
            &format!(
                "{} lacks settings that UI tests need ({})",
                host::place(name),
                settings.whats()
            ),
            &settings.commands(),
            run,
        )?;
        format!("turned on {}", settings.whats())
    };
    host::clear_refusal(
        places,
        Refused::AppBuilds(crate::host::AppFault::UiAutomation),
        name,
    )?;
    Ok(said)
}

/// <text> with its first letter a capital, to start a sentence.
pub fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
#[path = "ui_test_settings_tests.rs"]
mod tests;
