//! The files of the ios harness (harness.rs): the shots host app's half in
//! `host`, the UI-testing bundle's half in `tests`, and what both compile in
//! `shared`.

use super::{Harness, file};

pub(crate) static IOS: Harness = Harness {
    bundle: &[
        file!("ios", "host/ShotBoardSizes.swift"),
        file!("ios", "host/ShotCaret.swift"),
        file!("ios", "host/ShotHost.swift"),
        file!("ios", "host/ShotKeyboard.swift"),
        file!("ios", "host/ShotLook.swift"),
        file!("ios", "host/ShotMark.swift"),
        file!("ios", "host/ShotNext.swift"),
        file!("ios", "host/ShotRenderer.swift"),
        file!("ios", "host/ShotScene.swift"),
        file!("ios", "host/ShotMaterial.swift"),
        file!("ios", "host/ShotVoiceOver.swift"),
        file!("ios", "host/Wait.swift"),
        file!("ios", "shared/HangGuard.swift"),
        file!("ios", "shared/ShotError.swift"),
        file!("ios", "shared/ShotLaunch.swift"),
        file!("ios", "shared/ShotRequest.swift"),
        file!("ios", "tests/ShotElementList.swift"),
        file!("ios", "tests/ShotRunner.swift"),
    ],
    display: None,
};
