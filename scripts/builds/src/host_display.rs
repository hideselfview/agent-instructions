//! Whether a Mac host can show the windows of a step, and what builds does
//! when it cannot. One script reads the host's display (`SCRIPT`): its lid and
//! displays, its screen lock and the app in front. `Reason` names each reason
//! a host cannot run a step that opens windows, the ones this reading finds
//! and the ones a step's own failure finds (Chrome, Xcode, UI automation),
//! by what builds does about it:
//!
//! - `WaitReason`: the person fixes it at the Mac, so builds holds the step
//!   and waits, naming the reason, unless another host can run the step and
//!   has room, which the build then leaves for (`Outcome::Leaves`): a locked screen, a system alert in front,
//!   a dialog of loginwindow on the screen, a closed lid with no display when
//!   no host left can draw, an Automation Mode that asks for a password when
//!   no host left has it off, and a Chrome that cannot start.
//! - `MoveReason`: builds records the host and runs the lane on another
//!   host: an Xcode that cannot start, and UI tests that time out turning on
//!   automation mode (host.rs `Refused`).
//!
//! Before each window step of a Mac app's build, the build reads the host
//! once (`read`) and holds the step while the reading gives a reason
//! (`hold`), this Mac included, and leaves for another host that can run the
//! step (app_job.rs `AppJob::hold_display`); `builds web picture` holds its
//! drawing the same way (web_picture.rs). The step itself holds a display
//! assertion on the host while it runs (app_remote.rs `keeping_display_on`),
//! so the display does not sleep during it. A build that draws window scenes
//! also reads each host before it picks one, and picks a host that can draw
//! when one can (app_place.rs). Every host's scan runs the same script
//! (host_scan.rs). While a host holds a step, the build records the hold
//! (`Wait`, app_jobs.rs), which the dashboard's daemon reads to name the
//! builds a dialog holds (host_dialog.rs).

use std::ops::ControlFlow;

use serde::{Deserialize, Serialize};

use crate::fail::{Fail, Result};
use crate::host::{Host, Ssh, Terminal, answer_value, command_at, output_at, place};
use crate::host_hold::Hold;

/// The apps that show macOS's system alerts: notifications that ask for an
/// answer, password prompts and the alerts of the Finder's services, such as
/// the one that asks whether to open an app downloaded from the internet.
const SYSTEM_ALERTS: [&str; 3] = [
    "UserNotificationCenter",
    "SecurityAgent",
    "CoreServicesUIAgent",
];

/// The lines of `ALERTS_SCRIPT`, which `SCRIPT` ends with. A pgrep that fails
/// (exit 2 or more; exit 1 means no match) makes the line `alerts=failed:
/// <what it said>`, as the other lines do.
macro_rules! alerts_script {
    () => {
        r#"alerts=
for app in UserNotificationCenter SecurityAgent CoreServicesUIAgent; do
  pids=$(pgrep -x "$app" 2>&1); status=$?
  case $status in
  0) for pid in $pids; do alerts="$alerts$app:$pid "; done;;
  1) ;;
  *) alerts="failed: $(printf '%s\n' "$pids" | head -n 1)"; break;;
  esac
done
echo "alerts=$alerts""#
    };
}

/// The lines a Mac runs to print `alerts=`, each running process of an app of
/// `SYSTEM_ALERTS` as `<name>:<pid>`, separated by spaces (`parse_alerts`),
/// whether it is in front or not: alerts come in waves, and the ones behind
/// the first appear as it closes.
pub const ALERTS_SCRIPT: &str = alerts_script!();

/// The lines a Mac runs to print `login_dialogs=`, each on-screen window of
/// loginwindow as `<width>x<height>+<x>+<y>`, separated by spaces
/// (`parse_login_dialogs`). loginwindow always runs and has no window on the
/// screen of a Mac with no dialog; when it asks something (its low-memory
/// panel, a logout or restart prompt), it puts a window there that covers
/// the apps, which no process list shows. The window list is the one program
/// that tells it over ssh: it gives the owner and bounds of each window, not
/// its title or text. An osascript that fails makes the line
/// `login_dialogs=failed: <what it said>`.
macro_rules! login_dialogs_script {
    () => {
        r#"if said=$(osascript -l JavaScript -e 'ObjC.import("CoreGraphics"); ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(1, 0))).filter(function (w) { return w.kCGWindowOwnerName === "loginwindow" && w.kCGWindowAlpha > 0; }).map(function (w) { var b = w.kCGWindowBounds; return b.Width + "x" + b.Height + "+" + b.X + "+" + b.Y; }).join(" ")' 2>&1); then
  echo "login_dialogs=$said"
else
  echo "login_dialogs=failed: $(printf '%s\n' "$said" | head -n 1)"
fi
"#
    };
}

/// The lines a Mac runs to print what `parse` reads, each `<key>=<value>`,
/// with the programs of the system table (system.rs):
///
/// - `lid=closed` with `screens=<n>`, how many displays `system_profiler`
///   lists with a resolution, `lid=open`, or `lid=none` for a Mac with no lid
///   (`ioreg` lists no clamshell state). A Mac whose lid is closed makes no
///   virtual display for the shot renderer unless another display is
///   attached.
/// - `screen_locked=`, the lines of `ioreg`'s root entry that say whether the
///   console is locked (`"IOConsoleLocked" = Yes`) and whether the console
///   user's session has its screen locked (`"CGSSessionScreenIsLocked"=Yes`),
///   on one line.
/// - `front_app=`, lsappinfo's name and pid of the front app, on one line.
/// - `login_dialogs=`, every on-screen window of loginwindow
///   (`login_dialogs_script!`).
/// - `ui_automation=`, what `automationmodetool` says about Automation Mode
///   (ui_test_settings.rs).
/// - `alerts=`, every running system alert (`ALERTS_SCRIPT`).
///
/// A program that fails makes its line say so, `<key>=failed: <what it
/// said>`, and `parse` fails on it; the script goes on to its next line, so
/// that the scan that runs it (host_scan.rs) reads its other lines.
pub const SCRIPT: &str = concat!(
    r#"if said=$(ioreg -r -k AppleClamshellState -d 1 2>&1); then
  case "$said" in
  *'"AppleClamshellState" = Yes'*)
    if displays=$(system_profiler SPDisplaysDataType 2>&1); then
      echo lid=closed
      echo "screens=$(printf '%s\n' "$displays" | grep -c 'Resolution:')"
    else
      echo "lid=failed: $(printf '%s\n' "$displays" | head -n 1)"
    fi;;
  *'"AppleClamshellState" = No'*) echo lid=open;;
  *) echo lid=none;;
  esac
else
  echo "lid=failed: $(printf '%s\n' "$said" | head -n 1)"
fi
if said=$(ioreg -n Root -d1 2>&1); then echo "screen_locked=$(printf '%s\n' "$said" | tr ',' '\n' | grep -E 'IOConsoleLocked|CGSSessionScreenIsLocked' | tr '\n' ' ')"; else echo "screen_locked=failed: $(printf '%s\n' "$said" | head -n 1)"; fi
echo "front_app=$(lsappinfo info -only name,pid "$(lsappinfo front)" 2>&1 | tr '\n' ' ')"
"#,
    login_dialogs_script!(),
    crate::ui_test_settings::automation_script!(),
    "\n",
    alerts_script!()
);

/// A Mac's lid, as `SCRIPT` reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lid {
    Open,
    /// A Mac with no lid.
    None,
    /// Closed, with <screens> displays attached.
    Closed {
        screens: u32,
    },
}

/// The app that holds the focus on a Mac, as `lsappinfo` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontApp {
    /// Its name, or None when lsappinfo names none.
    pub name: Option<String>,
    pub pid: i32,
}

/// A running system alert: the process of an app of `SYSTEM_ALERTS`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub name: String,
    pub pid: i32,
}

impl Alert {
    /// `UserNotificationCenter (pid 812)`.
    pub fn words(&self) -> String {
        format!("{} (pid {})", self.name, self.pid)
    }
}

/// A window of loginwindow on the screen, as the window list gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginDialog {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
}

impl LoginDialog {
    /// `392 x 458 points at 261, 433`.
    pub fn words(&self) -> String {
        format!(
            "{} x {} points at {}, {}",
            self.width, self.height, self.x, self.y
        )
    }
}

/// What a Mac's display reading (`SCRIPT`) says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    pub lid: Lid,
    pub locked: bool,
    pub front: FrontApp,
    /// Every window of loginwindow on the screen.
    pub login_dialogs: Vec<LoginDialog>,
    /// Every running system alert, in front or not.
    pub alerts: Vec<Alert>,
    /// Whether Automation Mode turns on without asking for a password. When
    /// it does not, the first UI test of a run makes macOS ask for one on the
    /// screen, and the run waits for it.
    pub automation: bool,
}

/// What a step does with the host's windows, which decides the reasons the
/// host gives for not running it (`Display::reasons`). The default step
/// opens none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Windows {
    /// It draws window scenes, which need a display.
    pub draws: bool,
    /// It drives the UI through XCTest, which needs Automation Mode without a
    /// password.
    pub drives_ui: bool,
}

impl Windows {
    /// What the step needs of a host's reading, which is another host than
    /// this Mac when <remote>: this Mac has a display, so only another host
    /// needs one to draw.
    pub fn on(self, remote: bool) -> Windows {
        Windows {
            draws: self.draws && remote,
            ..self
        }
    }
}

/// A reason a host holds a step that opens windows until the person fixes
/// it at the Mac.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitReason {
    /// Its screen is locked, which keeps every window from rendering.
    ScreenLocked,
    /// A system alert in front of every app keeps the focus from every window
    /// a step brings forward. <behind> lists each other running system alert,
    /// which takes the front once <front> ends.
    SystemAlert { front: Alert, behind: Vec<Alert> },
    /// loginwindow shows a dialog over the apps while the screen is unlocked
    /// (its low-memory panel, a logout or restart prompt). Every click of a
    /// UI test that lands inside it misses the app. <dialog> is its window,
    /// the first of the ones loginwindow shows.
    LoginWindowDialog { dialog: LoginDialog },
    /// Its lid is closed and it lists no other display, so macOS makes no
    /// display for the shot renderer to draw window scenes on.
    LidClosed,
    /// Automation Mode asks for a password there, so XCTest shows a password
    /// prompt on the screen and the step waits for it.
    AutomationNeedsPassword,
    /// Chrome, which draws the boards a shots run compares, cannot start
    /// there: on a Mac, its window server does not answer (host_chrome.rs).
    /// <why> is what `builds shots chrome` said.
    ChromeCannotStart { why: String },
}

/// A reason builds runs the lanes that build with Xcode (mac, ios) on
/// another host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveReason {
    /// Its Xcode cannot start, so every xcodebuild run there fails.
    XcodeCannotStart,
    /// Its UI tests time out turning on automation mode
    /// (ui_test_settings.rs).
    UiAutomationTimesOut,
}

impl WaitReason {
    /// The words that name each of <reasons>, joined: "its screen is locked,
    /// and its lid is closed ...".
    pub fn join_words(reasons: &[WaitReason]) -> String {
        reasons
            .iter()
            .map(WaitReason::words)
            .collect::<Vec<_>>()
            .join(", and ")
    }

    /// The words that name the reason, after the host's name: "its screen is
    /// locked".
    pub fn words(&self) -> String {
        match self {
            WaitReason::ScreenLocked => "its screen is locked".to_string(),
            WaitReason::SystemAlert { front, behind } if behind.is_empty() => {
                format!(
                    "the system alert {} is in front of every app",
                    front.words()
                )
            }
            WaitReason::SystemAlert { front, behind } => format!(
                "the system alert {} is in front of every app, and these run behind it: {}",
                front.words(),
                behind
                    .iter()
                    .map(Alert::words)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            WaitReason::LoginWindowDialog { dialog } => format!(
                "a dialog of loginwindow ({}) covers the apps",
                dialog.words()
            ),
            WaitReason::LidClosed => "its lid is closed and it lists no other display".to_string(),
            WaitReason::AutomationNeedsPassword => {
                "Automation Mode asks it for a password".to_string()
            }
            WaitReason::ChromeCannotStart { why } => {
                format!("Chrome cannot start there, since the window server does not answer: {why}")
            }
        }
    }
}

impl MoveReason {
    /// The words that name the reason, after the host's name: "its Xcode
    /// cannot start".
    pub fn words(self) -> String {
        match self {
            MoveReason::XcodeCannotStart => "its Xcode cannot start".to_string(),
            MoveReason::UiAutomationTimesOut => {
                "its UI tests time out turning on automation mode".to_string()
            }
        }
    }
}

/// A step that a host holds before it starts: the host and the reasons it
/// gives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub host: String,
    pub reasons: Vec<WaitReason>,
}

impl Wait {
    pub fn on(host: &Host, reasons: Vec<WaitReason>) -> Wait {
        Wait {
            host: host.name.clone(),
            reasons,
        }
    }
}

impl Display {
    /// The reasons the host cannot run a step that opens windows. A closed
    /// lid counts only when the step draws window scenes (`Windows`), which
    /// need a display, and a password for Automation Mode only when it drives
    /// the UI.
    pub fn reasons(&self, windows: Windows) -> Vec<WaitReason> {
        let mut reasons = Vec::new();
        if self.locked {
            reasons.push(WaitReason::ScreenLocked);
        }
        if let Some(name) = self
            .front
            .name
            .as_deref()
            .filter(|name| SYSTEM_ALERTS.contains(name))
        {
            let front = Alert {
                name: name.to_string(),
                pid: self.front.pid,
            };
            let behind = self
                .alerts
                .iter()
                .filter(|alert| alert.pid != front.pid)
                .cloned()
                .collect();
            reasons.push(WaitReason::SystemAlert { front, behind });
        }
        // A locked screen is loginwindow's own window, which `ScreenLocked`
        // already names.
        if !self.locked
            && let Some(dialog) = self.login_dialogs.first()
        {
            reasons.push(WaitReason::LoginWindowDialog {
                dialog: dialog.clone(),
            });
        }
        if windows.draws && self.lid == (Lid::Closed { screens: 0 }) {
            reasons.push(WaitReason::LidClosed);
        }
        if windows.drives_ui && !self.automation {
            reasons.push(WaitReason::AutomationNeedsPassword);
        }
        reasons
    }
}

/// Reads the lines `SCRIPT` printed in <text>: None when it printed none of
/// them, as a host that is no Mac prints none, and an error that quotes the
/// line it cannot read.
pub fn parse(text: &str) -> std::result::Result<Option<Display>, String> {
    let lid = answer_value(text, "lid");
    let locked = answer_value(text, "screen_locked");
    let front = answer_value(text, "front_app");
    let alerts = answer_value(text, "alerts");
    let login_dialogs = answer_value(text, "login_dialogs");
    let automation_key = crate::ui_test_settings::Setting::AutomationMode.key();
    let automation = answer_value(text, automation_key);
    if lid.is_none() && locked.is_none() && front.is_none() {
        return Ok(None);
    }
    let missing = |key: &str| format!("the display reading has no {key} line: {text:?}");
    Ok(Some(Display {
        lid: parse_lid(
            lid.ok_or_else(|| missing("lid"))?,
            answer_value(text, "screens"),
        )?,
        locked: parse_lock(locked.ok_or_else(|| missing("screen_locked"))?)?,
        front: parse_front_app(front.ok_or_else(|| missing("front_app"))?)?,
        login_dialogs: parse_login_dialogs(login_dialogs.ok_or_else(|| missing("login_dialogs"))?)?,
        alerts: parse_alerts(alerts.ok_or_else(|| missing("alerts"))?)?,
        automation: parse_automation(automation.ok_or_else(|| missing(automation_key))?)?,
    }))
}

/// Whether the `ui_automation` line <line> says Automation Mode turns on
/// without a password; an error that quotes the line when the shell could not
/// run the tool.
fn parse_automation(line: &str) -> std::result::Result<bool, String> {
    if line.starts_with("failed:") {
        return Err(format!("automationmodetool said: {line:?}"));
    }
    Ok(crate::ui_test_settings::Setting::AutomationMode.on_in(line))
}

/// The windows that the `login_dialogs` line <line> names, each
/// `<width>x<height>+<x>+<y>`; an error that quotes the entry it cannot
/// read.
pub fn parse_login_dialogs(line: &str) -> std::result::Result<Vec<LoginDialog>, String> {
    if line.starts_with("failed:") {
        return Err(format!("osascript said: {line:?}"));
    }
    line.split_whitespace()
        .map(|entry| {
            let unread = || format!("the login_dialogs line has an unreadable entry: {entry:?}");
            let (size, at) = entry.split_once('+').ok_or_else(unread)?;
            let (width, height) = size.split_once('x').ok_or_else(unread)?;
            let (x, y) = at.split_once('+').ok_or_else(unread)?;
            Ok(LoginDialog {
                width: width.parse().map_err(|_| unread())?,
                height: height.parse().map_err(|_| unread())?,
                x: x.parse().map_err(|_| unread())?,
                y: y.parse().map_err(|_| unread())?,
            })
        })
        .collect()
}

/// The alerts that the `alerts` line <line> names, each `<name>:<pid>`; an
/// error that quotes the entry it cannot read.
pub fn parse_alerts(line: &str) -> std::result::Result<Vec<Alert>, String> {
    if line.starts_with("failed:") {
        return Err(format!("pgrep said: {line:?}"));
    }
    line.split_whitespace()
        .map(|entry| {
            let (name, pid) = entry
                .split_once(':')
                .and_then(|(name, pid)| Some((name, pid.parse().ok()?)))
                .ok_or_else(|| format!("the alerts line has an entry with no pid: {entry:?}"))?;
            Ok(Alert {
                name: name.to_string(),
                pid,
            })
        })
        .collect()
}

/// The lid that the `lid` line <line> and the `screens` line <screens> name.
fn parse_lid(line: &str, screens: Option<&str>) -> std::result::Result<Lid, String> {
    match line {
        "open" => Ok(Lid::Open),
        "none" => Ok(Lid::None),
        "closed" => match screens.and_then(|count| count.parse().ok()) {
            Some(screens) => Ok(Lid::Closed { screens }),
            None => Err(format!(
                "the display reading has no screens count for a closed lid: {screens:?}"
            )),
        },
        other => Err(format!("ioreg named no lid state: {other:?}")),
    }
}

/// Whether the `screen_locked` line <line> says the screen is locked; an
/// error that quotes the line when it holds no `IOConsoleLocked` value.
fn parse_lock(line: &str) -> std::result::Result<bool, String> {
    let squeezed: String = line.split_whitespace().collect();
    if squeezed.contains("\"IOConsoleLocked\"=Yes")
        || squeezed.contains("\"CGSSessionScreenIsLocked\"=Yes")
    {
        Ok(true)
    } else if squeezed.contains("\"IOConsoleLocked\"=No") {
        Ok(false)
    } else {
        Err(format!("ioreg named no console lock state: {line:?}"))
    }
}

/// The app that the `front_app` line <line> names; an error that quotes the
/// line when it names no pid.
///
/// lsappinfo prints the fields one of two ways, by macOS version: macOS 26
/// prints each as `"<key>"=<value>` (`"LSDisplayName"="bae" "pid"=93913`),
/// and macOS 27 describes the app, its name in quotes first and its pid
/// after `pid =` (`"Terminal" ASN:0x0-0x66066: (in front) ... pid = 43839`).
fn parse_front_app(line: &str) -> std::result::Result<FrontApp, String> {
    let unread = || format!("lsappinfo named no front app: {line:?}");
    let (name, pid) = match line.split_once(r#""pid"="#) {
        Some((_, after_pid)) => (
            line.split_once(r#""LSDisplayName"=""#)
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(name, _)| name),
            after_pid,
        ),
        None => (
            line.trim_start()
                .strip_prefix('"')
                .and_then(|rest| rest.split_once('"'))
                .map(|(name, _)| name),
            line.split_once("pid = ").ok_or_else(unread)?.1,
        ),
    };
    let pid = pid
        .split_whitespace()
        .next()
        .and_then(|pid| pid.parse().ok())
        .ok_or_else(unread)?;
    Ok(FrontApp {
        name: name.map(str::to_string),
        pid,
    })
}

/// One reading of a Mac's display: what it says, and what the script
/// printed, which the wait compares later readings with (`wait_script`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub display: Display,
    printed: String,
}

/// Reads <host>'s display; fails when the host does not say, or prints no
/// display reading, as a host that is no Mac does.
pub fn read(ssh: &Ssh, host: &Host) -> std::result::Result<Reading, String> {
    let what = format!("reading the display of {}", place(&host.name));
    reading_of(output_at(ssh, host, SCRIPT, &what)?, &what)
}

/// The reading that `SCRIPT` printed in <printed>, read for <what>.
fn reading_of(printed: String, what: &str) -> std::result::Result<Reading, String> {
    let display = parse(&printed)
        .map_err(|why| format!("{what}: {why}"))?
        .ok_or_else(|| format!("{what}: it printed no display reading: {printed:?}"))?;
    Ok(Reading { display, printed })
}

/// What the display worker of a Mac needs of its screen
/// (nativelink_service.rs): a display to draw its windows on, and
/// Automation Mode without a password for the tests that drive the UI.
pub const DISPLAY_WORKER: Windows = Windows {
    draws: true,
    drives_ui: true,
};

/// The answer of `builds host can-show-windows`, which the display worker of
/// a Mac runs as NativeLink's precondition before it takes each action: the
/// exit status, 0 when the Mac can show windows now, 1 when its reading
/// gives a reason it cannot and 2 when it could not be read, and the line
/// it prints on stderr, which says why.
pub fn can_show_windows(reading: std::result::Result<&Display, &str>) -> (u8, Option<String>) {
    match reading {
        Ok(display) => {
            let reasons = display.reasons(DISPLAY_WORKER);
            if reasons.is_empty() {
                (0, None)
            } else {
                (
                    1,
                    Some(format!(
                        "this Mac cannot show windows: {}",
                        WaitReason::join_words(&reasons)
                    )),
                )
            }
        }
        Err(why) => (2, Some(format!("this Mac's screen cannot be read: {why}"))),
    }
}

/// `builds host can-show-windows`: reads this Mac's display with <system>'s
/// programs and answers as `can_show_windows` says. main.rs runs it before
/// the rest of builds' start-up: NativeLink runs it before every action the
/// display worker is offered, with no environment.
pub fn cmd_can_show_windows(system: &crate::system::System) -> u8 {
    let what = "reading this Mac's display";
    let reading = crate::host::output_of(system.sh(SCRIPT), what)
        .and_then(|printed| reading_of(printed, what));
    let (status, said) = can_show_windows(
        reading
            .as_ref()
            .map(|reading| &reading.display)
            .map_err(String::as_str),
    );
    if let Some(said) = said {
        crate::output::note(said);
    }
    status
}

/// The exit status of a waiter that a signal ended: 128 and SIGTERM.
const WAITER_KILLED: i32 = 143;

/// How often the wait script reads the display.
const POLL_SECONDS: u32 = 15;

/// How long the wait script goes on while the display is as it was, in
/// seconds: past it, the script returns and the lane reads the display
/// again, so whatever watches a hold (`hold`) runs at least this often.
const WAIT_SECONDS: u32 = 60;

/// The script the lane runs on a Mac whose display gives a reason: it reads
/// the display (`SCRIPT`) every <poll_seconds> and returns once the reading
/// differs from <seen>, the lane's last reading, and the lane reads the
/// display again. The host
/// sends a process started over ssh no event for a change of its display
/// (the `com.apple.screenIsUnlocked` notification did not reach waiters
/// there), so the reading is how the script learns the state. The script
/// leaves no process behind: a signal to it kills its sleep and it exits 143,
/// and it returns once its parent is gone, as when its ssh connection ends.
pub fn wait_script(poll_seconds: u32, seen: &Reading) -> String {
    // The shell's `$(...)` drops the reading's last newlines.
    let seen = crate::host::sh_quote(seen.printed.trim_end_matches('\n'));
    format!(
        r#"parent=$PPID
sleeper=
trap 'kill $sleeper 2>/dev/null' EXIT
trap 'exit 143' HUP INT TERM
reading() {{
{SCRIPT}
}}
waited=0
while [ "$(reading)" = {seen} ] && [ $waited -lt {WAIT_SECONDS} ]; do
  kill -0 $parent 2>/dev/null || exit 0
  sleep {poll_seconds} &
  sleeper=$!
  wait $sleeper
  waited=$((waited + {poll_seconds}))
done"#
    )
}

/// Blocks until <host>'s display reading differs from <seen>
/// (`wait_script`); stops early when an install wakes the build
/// (group_run.rs `wait_for_display`).
pub fn wait(ssh: &Ssh, host: &Host, seen: &Reading) -> Result<()> {
    crate::group_run::wait_for_display(
        command_at(ssh, host, &wait_script(POLL_SECONDS, seen), Terminal::None)?,
        "waiting for the display to change",
    )
}

/// How a hold of a step for a host's display ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The host shows windows.
    Shows,
    /// The build leaves this host: another host can run the step. The hold
    /// announced why.
    Leaves,
}

/// What a hold asks, once a reading gives reasons, to know whether the build
/// leaves its host: in words, why, or None when it stays.
pub type Leave<'a> = &'a dyn Fn() -> std::result::Result<Option<String>, String>;

/// Holds a step while <read> gives <host> a reason it cannot show the
/// step's windows, and returns `Shows` once it gives none. Between readings
/// it blocks in <wait>, which returns when the host's display changed or a
/// signal ended the waiter (the next reading says what holds). Each
/// reading that gives reasons first asks <leave>, which says in words why
/// the build leaves its host when it does, such as when another host can
/// run the step now: the hold then ends with `Leaves` (<announce> gets the
/// words), and <watch> sees no reading of a host the build leaves. <watch> gets the reasons of each other
/// reading, the one that ends the hold included, and its failure fails the
/// hold. Each reading whose reasons differ from the last gives <announce>
/// the words that name the host and the reasons, and <record> the hold with
/// the time it began; the end of the hold gives <announce> one line more and
/// <record> None.
pub fn wait_until_ready_or_leave(
    host: &Host,
    read: &dyn Fn() -> std::result::Result<Vec<WaitReason>, String>,
    leave: Leave,
    watch: &dyn Fn(&[WaitReason]) -> Result<()>,
    announce: &dyn Fn(&str),
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
    wait: &dyn Fn() -> Result<()>,
) -> Result<Outcome> {
    let name = &host.name;
    crate::host_hold::hold_until_ready(
        &format!("{}'s display", place(name)),
        &|| {
            let reasons = read().map_err(Fail::Message)?;
            if !reasons.is_empty()
                && let Some(words) = leave().map_err(Fail::Message)?
            {
                announce(&words);
                return Ok(ControlFlow::Break(Outcome::Leaves));
            }
            watch(&reasons)?;
            Ok(if reasons.is_empty() {
                ControlFlow::Break(Outcome::Shows)
            } else {
                ControlFlow::Continue(reasons)
            })
        },
        &|reasons| {
            format!(
                "waiting for {} to show windows, since {}; fix it on that Mac",
                place(name),
                WaitReason::join_words(reasons)
            )
        },
        announce,
        &|holds| {
            record(holds.map(|hold| Hold {
                what: Wait::on(host, hold.what.clone()),
                since: hold.since,
            }))
        },
        &|ended| (*ended == Outcome::Shows).then(|| format!("{} shows windows again", place(name))),
        &|| match wait() {
            Err(Fail::Exit(WAITER_KILLED)) => {
                announce(&format!(
                    "the wait for {}'s display was killed (exit {WAITER_KILLED}); reading the display again",
                    place(name)
                ));
                Ok(())
            }
            ended => ended,
        },
    )
}

/// `wait_until_ready_or_leave` with <host>'s own display: holds a step while
/// the reading (`read`) gives a reason, waiting between readings for the
/// display to change, or `WAIT_SECONDS` seconds to pass (`wait`). <windows>
/// says which reasons count (`Display::reasons`). <leave> and <watch> run
/// at least every `WAIT_SECONDS` seconds while the hold lasts.
pub fn hold(
    ssh: &Ssh,
    host: &Host,
    windows: Windows,
    leave: Leave,
    watch: &dyn Fn(&[WaitReason]) -> Result<()>,
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
) -> Result<Outcome> {
    let seen = std::cell::RefCell::new(None);
    wait_until_ready_or_leave(
        host,
        &|| {
            let reading = read(ssh, host)?;
            let reasons = reading.display.reasons(windows);
            *seen.borrow_mut() = Some(reading);
            Ok(reasons)
        },
        leave,
        watch,
        &|words| crate::output::note(words),
        record,
        &|| {
            let seen = seen.borrow();
            let seen = seen
                .as_ref()
                .expect("the display is read before a wait for it");
            wait(ssh, host, seen)
        },
    )
}

/// What the person does on host <name> about <reason>, and the command that does it when one does.
pub fn fix(name: &str, reason: &WaitReason) -> (String, Option<String>) {
    let at = place(name);
    match reason {
        WaitReason::ScreenLocked => (format!("Unlock the screen on {at}."), None),
        WaitReason::SystemAlert { .. } => (
            format!(
                "Answer or close the alerts on {at}, or end every one, and any that follow, with"
            ),
            Some(format!("builds host alerts end {name}")),
        ),
        WaitReason::LoginWindowDialog { .. } => (
            format!(
                "Answer or close the dialog on {at}. builds cannot read its text over ssh; loginwindow's log names `LowMemoryPanel` when the dialog is the low-memory panel. No builds command ends it, since ending loginwindow logs the user out."
            ),
            None,
        ),
        WaitReason::LidClosed => (
            format!("Open the lid of {at}, or attach a display to it."),
            None,
        ),
        WaitReason::AutomationNeedsPassword => (
            format!(
                "Turn Automation Mode on without a password on {at}, from a terminal there (the command runs sudo), and close any password prompt it shows, with"
            ),
            Some(format!("builds host setup {name}")),
        ),
        WaitReason::ChromeCannotStart { .. } => (
            format!("The build goes on once the window server on {at} answers."),
            None,
        ),
    }
}

#[cfg(test)]
#[path = "host_display_tests.rs"]
mod tests;
