//! The units of a profile folder, in either of cargo's layouts, and the
//! paths each one's files are at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{has_shared_folders, names_if_present, names_in, unit_dir, unit_folders};
use crate::fail::Result;

/// One build copy: a crate target for one profile, target and feature set.
pub struct Unit {
    pub fingerprint: Option<PathBuf>,
    place: Place,
}

/// Where a unit's files are, besides its fingerprint folder.
enum Place {
    /// Shared folders: its outputs, and build/<package>-<hash>/ for a build
    /// script's build or run.
    Shared { build: Option<PathBuf> },
    /// Unit folders: its own folder, build/<package>/<hash>/, with every
    /// entry in it but the fingerprint folder.
    Own { folder: PathBuf },
}

impl Unit {
    fn new() -> Unit {
        Unit {
            fingerprint: None,
            place: Place::Shared { build: None },
        }
    }

    /// The file a build script's run wrote its `cargo:` lines to, in either
    /// layout; None for a unit that is no run.
    pub fn printed(&self) -> Option<PathBuf> {
        match &self.place {
            Place::Shared { build } => build.as_ref().map(|build| build.join("output")),
            Place::Own { folder } => Some(folder.join("run/stdout")),
        }
    }
}

/// The units of one profile folder, in the order they were found.
#[derive(Default)]
pub struct Units {
    pub list: Vec<Unit>,
    index: HashMap<String, usize>,
}

impl Units {
    fn unit(&mut self, hash: &str) -> &mut Unit {
        let at = match self.index.get(hash) {
            Some(at) => *at,
            None => {
                self.list.push(Unit::new());
                self.index.insert(hash.to_string(), self.list.len() - 1);
                self.list.len() - 1
            }
        };
        &mut self.list[at]
    }
}

/// Every unit in <profile>, in either layout.
pub fn units_in(profile: &Path) -> Result<Units> {
    let mut units = Units::default();
    if has_shared_folders(profile)? {
        for name in names_in(&profile.join(".fingerprint"))? {
            if let Some((_, hash)) = unit_dir(&name) {
                let found = units.unit(hash);
                found.fingerprint = Some(profile.join(".fingerprint").join(&name));
            }
        }
    }
    let build = profile.join("build");
    for name in names_if_present(&build)? {
        let path = build.join(&name);
        let folders = unit_folders(&path)?;
        if folders.is_empty() {
            if let Some((_, hash)) = unit_dir(&name) {
                let found = units.unit(hash);
                found.place = Place::Shared {
                    build: Some(path.clone()),
                };
            }
            continue;
        }
        for (hash, folder) in folders {
            let found = units.unit(&hash);
            found.fingerprint = names_in(&folder)?
                .iter()
                .any(|entry| entry == "fingerprint")
                .then(|| folder.join("fingerprint"));
            found.place = Place::Own { folder };
        }
    }
    Ok(units)
}

/// How many of <profile>'s units, as `units_in` lists them, have a
/// fingerprint folder: the units cargo built there.
pub fn built_count(profile: &Path) -> Result<usize> {
    Ok(units_in(profile)?
        .list
        .iter()
        .filter(|unit| unit.fingerprint.is_some())
        .count())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile folder that holds both layouts lists each unit with its
    /// fingerprint folder.
    #[test]
    fn a_profile_folder_lists_its_units_in_either_layout() {
        let scratch = crate::testing::Scratch::new("units-layouts");
        let profile = scratch.dir.join("debug");
        let file = |path: &str| crate::testing::fill(&profile.join(path), 1);
        file(".fingerprint/dep-aaaaaaaaaaaaaaaa/lib-dep");
        file("deps/libdep-aaaaaaaaaaaaaaaa.rlib");
        file(".fingerprint/dep-bbbbbbbbbbbbbbbb/run-build-script-build-script-build");
        file("build/dep-bbbbbbbbbbbbbbbb/out/gen.rs");
        file("build/app/cccccccccccccccc/fingerprint/lib-app");
        file("build/app/cccccccccccccccc/out/libapp-cccccccccccccccc.rlib");
        file("build/app/dddddddddddddddd/fingerprint/run-build-script-build-script-build");
        file("build/app/dddddddddddddddd/out/gen.rs");
        file("build/app/dddddddddddddddd/run/stdout");
        let units = units_in(&profile).unwrap();
        let unit = |hash: &str| {
            units
                .list
                .iter()
                .find(|unit| {
                    unit.fingerprint
                        .as_ref()
                        .is_some_and(|f| f.to_string_lossy().contains(&hash.repeat(16)))
                })
                .unwrap_or_else(|| panic!("no unit {hash}"))
        };
        assert_eq!(units.list.len(), 4);
        assert_eq!(
            unit("c").fingerprint,
            Some(profile.join("build/app/cccccccccccccccc/fingerprint"))
        );
        assert_eq!(
            unit("a").fingerprint,
            Some(profile.join(".fingerprint/dep-aaaaaaaaaaaaaaaa"))
        );
    }
}
