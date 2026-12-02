//! Whether a Mac host can show the windows of a step, and what builds does
//! when it cannot. One script reads the host's display (`SCRIPT`): its lid and
//! displays, its screen lock and the app in front. `Reason` names each reason
//! a host cannot run a step that opens windows, the ones this reading finds
//! and the ones a step's own failure finds (Chrome, Xcode, UI automation),
//! by what builds does about it:
//!
//! - `WaitReason`: the person fixes it at the Mac, so builds holds the step
//!   and waits, naming the reason: a locked screen, a system alert in front,
//!   a dialog of loginwindow on the screen, a closed lid with no display when no host left can draw, and a Chrome
//!   that cannot start.
//! - `MoveReason`: builds records the host and runs the lane on another
//!   host: an Xcode that cannot start, and UI tests that time out turning on
//!   automation mode (host.rs `Refused`).
//!
//! Before each window step of the mac lane, the lane reads the host once
//! (`read`) and holds the step while the reading gives a reason
//! (`hold`), this Mac included; `builds web picture` holds its drawing the
//! same way (web_picture.rs). The step itself holds a display
//! assertion on the host while it runs (app_remote.rs `keeping_display_on`),
//! so the display does not sleep during it. A build that draws window scenes
//! also reads each host before it takes a checkout, and takes a host that can
//! draw when one can (lock.rs). Every host's scan runs the same script
//! (host_scan.rs). While a host holds a step, the lane records the hold
//! beside its lock (`Wait`, holder_run.rs), and `builds health` names each
//! reason that holds a step, with how long it has waited, and each reason a
//! host's scan gives that holds no step, in one shape (`finding`).

use std::ops::ControlFlow;

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Fail, Result};
use crate::health::{Advice, LockHealth};
use crate::holder_run::StepTime;
use crate::host::{Host, Ssh, Terminal, answer_value, command_at, output_at, place};
use crate::host_hold::Hold;
use crate::host_scan::Scan;
use crate::lock::Ran;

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
}

/// Why a host cannot run a step that opens windows, by what builds does
/// about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The person fixes it at the Mac, so builds holds the step and waits,
    /// naming the reason.
    Waits(WaitReason),
    /// builds records the host and runs the lane on another host (host.rs
    /// `Refused`).
    MovesLane(MoveReason),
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
    /// Chrome, which draws the boards a shots run compares, cannot start
    /// there: on a Mac, its window server does not answer (host_chrome.rs).
    /// <why> is what `builds shots chrome` said.
    ChromeCannotStart { why: String },
    /// Its memory is short (`Memory::short`): builds starts no new step there
    /// until the memory frees. <why> is `Short::hold_words`.
    MemoryShort { why: String },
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
            WaitReason::ChromeCannotStart { why } => {
                format!("Chrome cannot start there, since the window server does not answer: {why}")
            }
            WaitReason::MemoryShort { why } => {
                format!("{why}, so builds starts no new step there until its memory frees")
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

impl Reason {
    pub fn words(&self) -> String {
        match self {
            Reason::Waits(reason) => reason.words(),
            Reason::MovesLane(reason) => reason.words(),
        }
    }

    /// What builds does about the reason on host <name>, as a sentence.
    fn effect(&self, name: &str) -> String {
        match self {
            Reason::Waits(_) => format!(
                "builds holds each step that needs windows on {} until it ends.",
                place(name)
            ),
            Reason::MovesLane(_) => {
                "Mac and iOS app builds skip its app checkouts until builds is told it is fixed."
                    .to_string()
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
    /// lid counts only when <draws>: a step that draws window scenes needs a
    /// display, and other steps run without one.
    pub fn reasons(&self, draws: bool) -> Vec<WaitReason> {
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
        if draws && self.lid == (Lid::Closed { screens: 0 }) {
            reasons.push(WaitReason::LidClosed);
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
    }))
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
    let printed = output_at(ssh, host, SCRIPT, &what)?;
    let display = parse(&printed)
        .map_err(|why| format!("{what}: {why}"))?
        .ok_or_else(|| format!("{what}: it printed no display reading: {printed:?}"))?;
    Ok(Reading { display, printed })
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
/// (`wait_script`); stops early, with `Ran::Stopped`, when a takeover stops
/// the build.
pub fn wait(ssh: &Ssh, host: &Host, seen: &Reading) -> Result<Ran> {
    crate::lock::run_in_group(
        command_at(ssh, host, &wait_script(POLL_SECONDS, seen), Terminal::None)?,
        "waiting for the display to change",
    )
}

/// Holds a step while <read> gives <host> a reason it cannot show the
/// step's windows, and returns true once it gives none. Between readings it
/// blocks in <wait>, which returns when the host's display changed or a
/// signal ended the waiter (the next reading says what holds), and returns
/// false as soon as <wait> says a takeover stopped the build. Each reading
/// whose reasons differ from the last gives <announce> the words that name
/// the host and the reasons, and <record> the hold with the time it began;
/// the end of the hold gives <announce> one line more and
/// <record> None.
pub fn wait_until_ready(
    host: &Host,
    read: &dyn Fn() -> std::result::Result<Vec<WaitReason>, String>,
    announce: &dyn Fn(&str),
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
    wait: &dyn Fn() -> Result<Ran>,
) -> Result<bool> {
    let name = &host.name;
    let ready = crate::host_hold::hold_until_ready(
        &format!("{}'s display", place(name)),
        &|| match read() {
            Ok(reasons) if reasons.is_empty() => Ok(ControlFlow::Break(())),
            Ok(reasons) => Ok(ControlFlow::Continue(reasons)),
            Err(error) => fail!("{error}"),
        },
        &|reasons| {
            format!(
                "waiting for {} to show windows, since {}; fix it on that Mac",
                place(name),
                reasons
                    .iter()
                    .map(WaitReason::words)
                    .collect::<Vec<_>>()
                    .join(", and ")
            )
        },
        announce,
        &|holds| {
            record(holds.map(|hold| Hold {
                what: Wait::on(host, hold.what.clone()),
                since: hold.since,
            }))
        },
        &format!("{} shows windows again", place(name)),
        &|| match wait() {
            Err(Fail::Exit(WAITER_KILLED)) => {
                announce(&format!(
                    "the wait for {}'s display was killed (exit {WAITER_KILLED}); reading the display again",
                    place(name)
                ));
                Ok(Ran::Finished)
            }
            ended => ended,
        },
    )?;
    Ok(ready.is_some())
}

/// How often a step held for memory reads the host's memory again.
const MEMORY_POLL_SECONDS: u64 = 15;

/// Holds a step while <host>'s memory is short (`Memory::short`) and
/// returns true once it is not, as `wait_until_ready` holds a step for the
/// display: <read> says the memory, <announce> and <record> get each change,
/// and <wait> blocks between readings and says a takeover stopped the build.
/// Returns false as soon as <wait> says so.
pub fn hold_for_memory(
    host: &Host,
    read: &dyn Fn() -> std::result::Result<crate::host_memory::Memory, String>,
    announce: &dyn Fn(&str),
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
    wait: &dyn Fn() -> Result<Ran>,
) -> Result<bool> {
    let name = &host.name;
    let ready = crate::host_hold::hold_until_ready(
        &format!("{}'s memory", place(name)),
        &|| match read() {
            Ok(memory) => Ok(match memory.short() {
                None => ControlFlow::Break(()),
                Some(short) => ControlFlow::Continue(vec![WaitReason::MemoryShort {
                    why: short.hold_words(),
                }]),
            }),
            Err(error) => fail!("{error}"),
        },
        &|reasons| {
            format!(
                "waiting for {} to start the step, since {}",
                place(name),
                reasons
                    .iter()
                    .map(WaitReason::words)
                    .collect::<Vec<_>>()
                    .join(", and ")
            )
        },
        announce,
        &|holds| {
            record(holds.map(|hold| Hold {
                what: Wait::on(host, hold.what.clone()),
                since: hold.since,
            }))
        },
        &format!("{} has memory free again", place(name)),
        wait,
    )?;
    Ok(ready.is_some())
}

/// `hold_for_memory` with <host>'s own memory (host.rs `read_memory`), reading again every `MEMORY_POLL_SECONDS` seconds.
pub fn hold_for_host_memory(
    places: &crate::places::Places,
    ssh: &Ssh,
    host: &Host,
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
) -> Result<bool> {
    // A test's stand-in system has no memory of its own, and this Mac's
    // would decide whether the test's steps start.
    if host.target.is_none() && ssh.system().is_stand_in() {
        return Ok(true);
    }
    hold_for_memory(
        host,
        &|| crate::host::read_memory(places, ssh, host),
        &|words| crate::output::note(words),
        record,
        &|| {
            std::thread::sleep(std::time::Duration::from_secs(MEMORY_POLL_SECONDS));
            Ok(Ran::Finished)
        },
    )
}

/// `wait_until_ready` with <host>'s own display: holds a step while the
/// reading (`read`) gives a reason, waiting between readings for the display
/// to change, or `WAIT_SECONDS` seconds to pass (`wait`). A closed lid is a
/// reason only when <draws> (`Display::reasons`). <watch> gets the reasons of
/// each reading, the one that ends the hold included, so it runs at least
/// every `WAIT_SECONDS` seconds while the hold lasts; its failure fails the
/// hold.
pub fn hold(
    ssh: &Ssh,
    host: &Host,
    draws: bool,
    watch: &dyn Fn(&[WaitReason]) -> Result<()>,
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
) -> Result<bool> {
    let seen = std::cell::RefCell::new(None);
    wait_until_ready(
        host,
        &|| {
            let reading = read(ssh, host)?;
            let reasons = reading.display.reasons(draws);
            *seen.borrow_mut() = Some(reading);
            watch(&reasons).map_err(|fail| fail.text())?;
            Ok(reasons)
        },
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

/// The finding for host <name> that <reason> keeps from running steps that
/// open windows, in the one shape every such finding has: the reason with
/// <detail>, what builds does about it (`Reason::effect`), then <fix>, the person's
/// step, and the command <run> when the fix has one.
pub fn finding(
    name: &str,
    reason: &Reason,
    detail: &str,
    fix: &str,
    run: Option<String>,
) -> Advice {
    let text = format!(
        "{} cannot run steps that open windows: {}{detail}. {} {fix}",
        place(name),
        reason.words(),
        reason.effect(name)
    );
    match run {
        Some(command) => Advice::run(text, command),
        None => Advice::said(text),
    }
}

/// What the person does on host <name> about <reason>, and the command that does it when one does.
fn fix(name: &str, reason: &WaitReason) -> (String, Option<String>) {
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
        WaitReason::ChromeCannotStart { .. } => (
            format!("The build goes on once the window server on {at} answers."),
            None,
        ),
        WaitReason::MemoryShort { .. } => (
            format!(
                "The build goes on once {at} has memory free; quit what runs there that is not builds' work."
            ),
            None,
        ),
    }
}

/// Each step of a build that holds one of <locks> that a host holds, with
/// the lock and what holds the step.
fn held_steps(locks: &[LockHealth]) -> impl Iterator<Item = (&LockHealth, &StepTime, &Wait)> {
    locks.iter().filter_map(|lock| {
        let step = lock.holder.as_ref()?.run.as_ref()?.step.as_ref()?;
        Some((lock, step, step.waits.as_ref()?))
    })
}

/// The lines for each reason that holds a step of a build that holds one of
/// <locks>, with the host, the build, its step and how long the step has
/// waited. They come from the records beside the locks and need no host's
/// answer, so the dashboard's health shows them too (health.rs `assess`).
pub fn held_findings(locks: &[LockHealth]) -> Vec<Advice> {
    let mut found = Vec::new();
    for (lock, step, wait) in held_steps(locks) {
        for reason in &wait.reasons {
            let (fix, run) = fix(&wait.host, reason);
            if let WaitReason::MemoryShort { .. } = reason {
                found.push(Advice::said(format!(
                    "{} starts no new app build step: {}; the {} app build of {} has waited {} minutes on checkout {} to run step {}. {fix}",
                    place(&wait.host),
                    reason.words(),
                    lock.lane.word(),
                    lock.repo,
                    step.minutes,
                    lock.checkout,
                    step.name
                )));
                continue;
            }
            found.push(finding(
                &wait.host,
                &Reason::Waits(reason.clone()),
                &format!(
                    "; the {} app build of {} has waited {} minutes on checkout {} to run step {}",
                    lock.lane.word(),
                    lock.repo,
                    step.minutes,
                    lock.checkout,
                    step.name
                ),
                &fix,
                run,
            ));
        }
    }
    found
}

/// The lines for <scans>: each reason a host's display reading gives a step
/// that opens no window scene, unless a held step of <locks> names it
/// (`held_findings` names those), and each host whose display health could
/// not read. A host whose scan failed, and one that is no Mac, get no line.
pub fn findings(
    scans: &[(Host, std::result::Result<Scan, String>)],
    locks: &[LockHealth],
) -> Vec<Advice> {
    let held: Vec<(&str, &WaitReason)> = held_steps(locks)
        .flat_map(|(_, _, wait)| {
            wait.reasons
                .iter()
                .map(|reason| (wait.host.as_str(), reason))
        })
        .collect();
    let mut found = Vec::new();
    for (host, scan) in scans {
        let Ok(scan) = scan else { continue };
        let name = &host.name;
        let display = match &scan.display {
            Ok(Some(display)) => display,
            Ok(None) => continue,
            Err(error) => {
                found.push(Advice::said(format!(
                    "health could not read the display of {}: {error}",
                    place(name)
                )));
                continue;
            }
        };
        for reason in display.reasons(false) {
            // The alerts that run change between the lane's record and the
            // scan, so a held step's reason counts by its kind.
            if held.iter().any(|(held_host, held_reason)| {
                *held_host == name.as_str()
                    && std::mem::discriminant(*held_reason) == std::mem::discriminant(&reason)
            }) {
                continue;
            }
            let (fix, run) = fix(name, &reason);
            found.push(finding(name, &Reason::Waits(reason), "", &fix, run));
        }
    }
    found
}

#[cfg(test)]
#[path = "host_display_tests.rs"]
mod tests;
