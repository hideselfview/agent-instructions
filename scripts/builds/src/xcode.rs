//! What xcodebuild prints when it cannot start on a Mac. When someone updates
//! Xcode and Xcode's first launch has not installed its system content yet,
//! Xcode cannot load a plug-in it needs, and every xcodebuild run fails with a
//! line that starts with `CANNOT_START`, whatever code it builds. An app build
//! that sees that line in a failed step's output counts the failure as the
//! host's, not the code's (app_build.rs).

/// The start of the line xcodebuild prints when a plug-in it needs fails to
/// load. The line goes on to name the command that fixes it.
pub const CANNOT_START: &str = "A required plugin failed to load";
