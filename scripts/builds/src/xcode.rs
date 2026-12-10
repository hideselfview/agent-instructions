//! What xcodebuild prints when it cannot start on a Mac. When someone updates
//! Xcode and Xcode's first launch has not installed its system content yet,
//! Xcode cannot load a plug-in it needs, and every xcodebuild run fails with a
//! line that starts with `CANNOT_START`, whatever code it builds.
