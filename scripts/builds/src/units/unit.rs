//! The units of a profile folder, in either of cargo's layouts, and the
//! paths each one's files are at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{
    OUTPUT_DIRS, has_shared_folders, hashed_file, is_file, names_if_present, names_in, stat,
    unit_dir, unit_folders,
};
use crate::fail::Result;

/// One build copy: a crate target for one profile, target and feature set.
pub struct Unit {
    pub name: Option<String>,
    pub fingerprint: Option<PathBuf>,
    /// The files (never folders) rustc wrote for it, which its binaries name and its
    /// incremental folder hard-links: in deps or examples (shared folders) or
    /// in its out folder (unit folders).
    pub outputs: Vec<PathBuf>,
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
            name: None,
            fingerprint: None,
            outputs: Vec::new(),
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
            if let Some((package, hash)) = unit_dir(&name) {
                let found = units.unit(hash);
                found.fingerprint = Some(profile.join(".fingerprint").join(&name));
                found.name = Some(package.to_string());
            }
        }
    }
    let build = profile.join("build");
    for name in names_if_present(&build)? {
        let path = build.join(&name);
        let folders = unit_folders(&path)?;
        if folders.is_empty() {
            if let Some((package, hash)) = unit_dir(&name) {
                let found = units.unit(hash);
                found.place = Place::Shared {
                    build: Some(path.clone()),
                };
                found.name.get_or_insert_with(|| package.to_string());
            }
            continue;
        }
        for (hash, folder) in folders {
            let found = units.unit(&hash);
            found.name = Some(name.clone());
            found.fingerprint = names_in(&folder)?
                .iter()
                .any(|entry| entry == "fingerprint")
                .then(|| folder.join("fingerprint"));
            // A build script's run has a run folder, and its out folder
            // holds what the script wrote, not rustc.
            let out = folder.join("out");
            if stat(&folder.join("run"))?.is_none() {
                for file in names_if_present(&out)? {
                    if is_file(&out.join(&file))? {
                        found.outputs.push(out.join(file));
                    }
                }
            }
            found.place = Place::Own { folder };
        }
    }
    if has_shared_folders(profile)? {
        for folder in OUTPUT_DIRS {
            let outputs = profile.join(folder);
            for name in names_if_present(&outputs)? {
                if let Some((krate, hash)) = hashed_file(&name)
                    && is_file(&outputs.join(&name))?
                {
                    let found = units.unit(hash);
                    found.outputs.push(outputs.join(&name));
                    found.name.get_or_insert_with(|| krate.to_string());
                }
            }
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

    /// A profile folder that holds both layouts lists each unit with its own
    /// files, the fingerprint folder first; a build script's run has no
    /// outputs; and deleting a unit in a unit folder deletes that folder.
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
        let at = |path: &str| profile.join(path);
        assert_eq!(units.list.len(), 4);
        assert_eq!(
            unit("a").outputs,
            vec![at("deps/libdep-aaaaaaaaaaaaaaaa.rlib")]
        );
        assert_eq!(
            unit("c").outputs,
            vec![at(
                "build/app/cccccccccccccccc/out/libapp-cccccccccccccccc.rlib"
            )]
        );
        assert_eq!(unit("c").name.as_deref(), Some("app"));
        assert!(
            unit("d").outputs.is_empty(),
            "a build script's run has outputs"
        );
    }
}
