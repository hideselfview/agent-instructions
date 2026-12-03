use super::*;
use crate::testing::{Scratch, repo};

const PHONE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";
const PAD: &str = "com.apple.CoreSimulator.SimDeviceType.iPad-Air-13-inch-M3";

fn ios_lines(app: &str, device_type: &str) -> String {
    format!(
        "step {app} {app}-tests ./test.sh --build-only\n\
         test {app} ./test.sh --run-only {{class}}\n\
         simulator {app} {device_type}\n"
    )
}

#[test]
fn a_folder_in_no_repo_names_no_device_type() {
    let scratch = Scratch::new("simulator-run-no-repo");
    assert_eq!(device_type_at(&scratch.dir).unwrap(), None);
}

#[test]
fn a_repo_takes_the_device_type_its_app_build_names() {
    let scratch = Scratch::new("simulator-run-types");
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    let inside = top.join("scripts");
    std::fs::create_dir(&inside).unwrap();
    assert_eq!(device_type_at(&inside).unwrap(), None);

    std::fs::write(
        top.join(".app-build"),
        crate::testing::listed("step web site ./build.sh\n"),
    )
    .unwrap();
    assert_eq!(device_type_at(&inside).unwrap(), None);

    std::fs::write(
        top.join(".app-build"),
        crate::testing::listed(&ios_lines("ios", PHONE)),
    )
    .unwrap();
    assert_eq!(device_type_at(&inside).unwrap().as_deref(), Some(PHONE));

    std::fs::write(
        top.join(".app-build"),
        crate::testing::listed(&format!(
            "app phone ios\napp pad ios\n{}{}",
            ios_lines("phone", PHONE),
            ios_lines("pad", PAD)
        )),
    )
    .unwrap();
    let error = device_type_at(&inside).unwrap_err().text();
    assert!(
        error.contains("names the simulator device types"),
        "{error}"
    );
}
