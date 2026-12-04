//! What differs between platforms in the shots checker. Each platform has one
//! `Backend` that holds its facts: the words and extensions of its files, how
//! its harness source declares shots, the harness it gives apps, how a board
//! is read to compare with its shots, and what the comparison allows. No other
//! module matches on `Platform`; each asks the platform's backend (`of`).

use crate::declared::{Declared, DeclaredError};
use crate::harness::Harness;
use crate::names::{App, Platform};
use std::path::Path;

/// How the board reader reads a board for a platform.
#[derive(Clone, Copy)]
pub(crate) struct Reading {
    /// Whether a Chrome role of a node is a window over the page.
    pub(crate) window_role: fn(&str) -> bool,
    /// Whether the windows read before the page (as TalkBack moves into a
    /// window that opens) rather than after it, in the order the page opens
    /// them.
    pub(crate) windows_before_page: bool,
    /// Whether a button that opens a menu or list reads as a pop-up. Compose
    /// cannot say that of a button.
    pub(crate) menu_button_is_popup: bool,
    /// Whether the platform's shots list the windows over the screen. When
    /// not, only the board's list says what covers what.
    pub(crate) shot_lists_windows: bool,
    /// The value a board writes for a secure field holding <typed>.
    pub(crate) secure_value: fn(&str) -> String,
    /// What the board of a component's preview row takes in.
    pub(crate) row_board: RowBoard,
    /// Whether the platform's tree lists the rows a scroll container has
    /// scrolled out of view, as VoiceOver reads them, so a board lists what its
    /// scroll containers clip too.
    pub(crate) keeps_scrolled_off: bool,
    /// Whether the platform's shot gives a slider the text a screen reader
    /// speaks (VoiceOver's accessibility value), rather than its number. A
    /// progress bar's shot value is a number on every platform.
    pub(crate) range_value_is_spoken: bool,
}

/// What the board of a component's preview row takes in, which is the frame
/// the platform's harness draws the component in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowBoard {
    /// The row's whole cell. The harness's window grows to any cell.
    Cell,
    /// The box of the part of what the cell holds that shows. The harness
    /// draws on a screen of a fixed size, narrower than the cell of a preview
    /// row.
    Contents,
}

/// What the comparison allows a platform's shots.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Allowances {
    /// How far, in points, a box's width or place may differ because the
    /// platform's text rounds each glyph's advance to a whole pixel. None
    /// when the platform's text does not round.
    pub(crate) glyph_advance_pixels: Option<f64>,
    /// How far, in points, a text's width or place may differ for each glyph
    /// because the board draws it in the browser's font and the shot in the
    /// platform's own (SF on iOS), whose advances differ. The same difference
    /// moves a line's wrap point, so a text of several lines may have another
    /// number of lines. None when the shot's font is the board's.
    pub(crate) board_font_advance_points: Option<f64>,
    /// Whether the system draws a confirmation dialog as a sheet with no
    /// Cancel button, which a tap outside the sheet replaces, so the shot
    /// lists none for the Cancel a board draws under it.
    pub(crate) sheet_omits_cancel: bool,
    /// Whether a title text's box spans the title bar, so that a board's text
    /// box is the line it sits on.
    pub(crate) spanning_title_box: bool,
    /// Whether the shots draw a window whose corners are compared.
    pub(crate) window_corners: bool,
    /// What the platform's shot puts between the texts of a board's run of
    /// texts that it reads as one text: a space where one text of the app
    /// draws what the board draws as several, or where Compose merges texts,
    /// and ", " where SwiftUI combines texts into one element.
    pub(crate) text_joints: &'static [&'static str],
}

/// The joints of SwiftUI's shots: one `Text` the board draws as several,
/// and the texts `accessibilityElement(children: .combine)` reads as one.
const SWIFTUI_JOINTS: &[&str] = &[" ", ", "];

/// One platform's way of declaring shots, and of reading a board to compare
/// with them.
pub(crate) trait Backend {
    /// The word in a shot's file name: `<name>@<file word>.png`.
    fn file_word(&self) -> &'static str;
    /// Whether the platform's harness source holds capture code that declares
    /// its shots and takes them with the app's `shots-capture` command,
    /// rather than a fixture file that declares each shot by its name and a
    /// `shots-stage` command that serves its page.
    fn holds_capture_code(&self) -> bool;
    /// The shots of <app> that one harness file or fixture declares, read
    /// from its source with no build.
    fn declared_in(&self, file: &Path, app: &App) -> Result<Vec<Declared>, DeclaredError>;
    /// The extension of the files that declare shots: a harness's source
    /// files, or a fixture's.
    fn declaring_extension(&self) -> &'static str;
    /// Whether the capture command also gets each `BUILDS_SHOTS_*` variable
    /// as `TEST_RUNNER_BUILDS_SHOTS_*`, which `xcodebuild test` passes on to
    /// its test runner.
    fn test_runner_copies(&self) -> bool;
    /// The harness of the platform that the checker holds, for an app's own
    /// tests to take its shots with.
    fn harness(&self) -> Option<&'static Harness>;
    fn reading(&self) -> Reading;
    fn allowances(&self) -> Allowances;
}

/// The backend of <platform>.
pub(crate) fn of(platform: Platform) -> &'static dyn Backend {
    match platform {
        Platform::Mac => &Mac,
        Platform::Ios => &Ios,
        Platform::Android => &Android,
        Platform::Web => &Web,
    }
}

struct Mac;
struct Ios;
struct Android;
struct Web;

impl Backend for Mac {
    fn file_word(&self) -> &'static str {
        "macos"
    }
    fn holds_capture_code(&self) -> bool {
        true
    }
    fn declaring_extension(&self) -> &'static str {
        "swift"
    }
    fn declared_in(&self, file: &Path, app: &App) -> Result<Vec<Declared>, DeclaredError> {
        crate::declared::declared_in_swift(file, app)
    }
    fn test_runner_copies(&self) -> bool {
        true
    }
    fn harness(&self) -> Option<&'static Harness> {
        Some(&crate::harness::MAC)
    }
    fn reading(&self) -> Reading {
        Reading {
            window_role: |role| role == "menu",
            windows_before_page: false,
            menu_button_is_popup: true,
            shot_lists_windows: true,
            // Mac comparisons keep whether the field is filled, because
            // native secure controls report different numbers of bullets.
            secure_value: |typed| {
                if typed.is_empty() {
                    String::new()
                } else {
                    "\u{F79A}".to_string()
                }
            },
            row_board: RowBoard::Cell,
            keeps_scrolled_off: false,
            range_value_is_spoken: false,
        }
    }
    fn allowances(&self) -> Allowances {
        Allowances {
            glyph_advance_pixels: None,
            board_font_advance_points: None,
            sheet_omits_cancel: false,
            spanning_title_box: true,
            window_corners: true,
            text_joints: SWIFTUI_JOINTS,
        }
    }
}

impl Backend for Ios {
    fn file_word(&self) -> &'static str {
        "ios"
    }
    fn holds_capture_code(&self) -> bool {
        true
    }
    fn declaring_extension(&self) -> &'static str {
        "swift"
    }
    // The mac reader: an iOS scene declares no window or focus marker, and
    // the reader reads the rest of a Swift scene as on mac.
    fn declared_in(&self, file: &Path, app: &App) -> Result<Vec<Declared>, DeclaredError> {
        crate::declared::declared_in_swift(file, app)
    }
    fn test_runner_copies(&self) -> bool {
        true
    }
    fn harness(&self) -> Option<&'static Harness> {
        Some(&crate::harness::IOS)
    }
    fn reading(&self) -> Reading {
        Reading {
            // XCUITest lists an alert or an open menu alone: it hides the
            // screen under it from the tree, as it does from VoiceOver. A
            // board reads such a window before the screen, as on Android,
            // so its list starts with what the shot lists.
            window_role: |role| matches!(role, "menu" | "dialog"),
            windows_before_page: true,
            // SwiftUI's `Menu` reads as a button on iOS.
            menu_button_is_popup: false,
            // The iOS harness lists none of the screen under a window, so
            // only the board's list says what covers what.
            shot_lists_windows: false,
            secure_value: plain_bullets,
            // A preview row's cell can be wider than the simulator's screen.
            row_board: RowBoard::Contents,
            keeps_scrolled_off: true,
            range_value_is_spoken: true,
        }
    }
    // The web row's allowances, which hold with no platform branch, but
    // for the joints of SwiftUI's texts.
    fn allowances(&self) -> Allowances {
        Allowances {
            // The boards' text is measured in the browser's font and the
            // app's in SF: they differ by up to half a point for a glyph.
            board_font_advance_points: Some(0.5),
            sheet_omits_cancel: true,
            text_joints: SWIFTUI_JOINTS,
            ..Web.allowances()
        }
    }
}

impl Backend for Android {
    fn file_word(&self) -> &'static str {
        "android"
    }
    fn holds_capture_code(&self) -> bool {
        true
    }
    fn declaring_extension(&self) -> &'static str {
        "kt"
    }
    fn declared_in(&self, file: &Path, app: &App) -> Result<Vec<Declared>, DeclaredError> {
        crate::declared::declared_in_kotlin(file, app)
    }
    fn test_runner_copies(&self) -> bool {
        false
    }
    fn harness(&self) -> Option<&'static Harness> {
        Some(&crate::harness::ANDROID)
    }
    fn reading(&self) -> Reading {
        Reading {
            window_role: |role| matches!(role, "menu" | "dialog"),
            windows_before_page: true,
            menu_button_is_popup: false,
            // The Android harness records no window in its list (it writes
            // Compose roles, never menu or dialog).
            shot_lists_windows: false,
            secure_value: plain_bullets,
            row_board: RowBoard::Cell,
            keeps_scrolled_off: false,
            range_value_is_spoken: false,
        }
    }
    fn allowances(&self) -> Allowances {
        Allowances {
            // Android's native text rounds each glyph advance to a whole
            // pixel, so each glyph sets a width or a place off by up to half
            // a pixel.
            glyph_advance_pixels: Some(0.5),
            board_font_advance_points: None,
            sheet_omits_cancel: false,
            spanning_title_box: false,
            window_corners: false,
            text_joints: &[" "],
        }
    }
}

impl Backend for Web {
    fn file_word(&self) -> &'static str {
        "web"
    }
    fn holds_capture_code(&self) -> bool {
        false
    }
    fn declaring_extension(&self) -> &'static str {
        "json"
    }
    fn declared_in(&self, file: &Path, app: &App) -> Result<Vec<Declared>, DeclaredError> {
        crate::declared::declared_by_name(file, app)
    }
    fn test_runner_copies(&self) -> bool {
        false
    }
    fn harness(&self) -> Option<&'static Harness> {
        None
    }
    fn reading(&self) -> Reading {
        Reading {
            window_role: |_| false,
            windows_before_page: false,
            menu_button_is_popup: false,
            shot_lists_windows: true,
            secure_value: plain_bullets,
            row_board: RowBoard::Cell,
            keeps_scrolled_off: false,
            range_value_is_spoken: false,
        }
    }
    fn allowances(&self) -> Allowances {
        Allowances {
            glyph_advance_pixels: None,
            board_font_advance_points: None,
            sheet_omits_cancel: false,
            spanning_title_box: false,
            window_corners: false,
            text_joints: &[" "],
        }
    }
}

/// One bullet for each typed character, as Compose and Chrome write one.
fn plain_bullets(typed: &str) -> String {
    typed.chars().map(|_| '\u{2022}').collect()
}

/// The platform whose word in a shot's file name is <word>.
pub(crate) fn from_file_word(word: &str) -> Option<Platform> {
    Platform::ALL
        .into_iter()
        .find(|platform| of(*platform).file_word() == word)
}
