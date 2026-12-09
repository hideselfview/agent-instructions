//! The init script that makes each Gradle task that does work take a core
//! token (gradle-tokens.init.gradle.kts, beside Cargo.toml), and the install
//! of that script into Gradle's init.d folder.
//!
//! Every Gradle run reads the scripts in `~/.gradle/init.d`, whoever starts it
//! (bae's scripts call `./gradlew` themselves, so builds cannot add an
//! argument). Its tasks take no token when `BUILDS_TOKENS` is unset or empty,
//! as in a Gradle run outside a job, and the script reads the variable only
//! while tasks run, so the configuration and its cache are the same in every
//! run.

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};

/// The init script's text, which `builds install` writes to the init.d folder.
const SCRIPT: &str = include_str!("../gradle-tokens.init.gradle.kts");

/// The script's file name in init.d.
const FILE: &str = "builds-tokens.init.gradle.kts";

/// Where the script goes for the person whose home folder is <home>.
pub fn path(home: &Path) -> PathBuf {
    home.join(".gradle/init.d").join(FILE)
}

/// Writes the script to <home>/.gradle/init.d, replacing an older copy.
pub fn install(home: &Path) -> Result<()> {
    let file = path(home);
    let dir = file.parent().expect("the script is in a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    crate::whole_file::write(&file, SCRIPT)
}

#[cfg(test)]
#[path = "gradle_tokens_tests.rs"]
mod tests;
