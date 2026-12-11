//! The caches every checkout on a Mac shares, with the entries of each that
//! the floor may delete.

use std::path::{Path, PathBuf};

/// A cache every checkout shares: a folder in <root>/caches, with a link to it
/// from where its tool looks, or none when the tool took the folder's path
/// (Xcode's compilation cache).
#[derive(Clone, Debug)]
pub struct SharedCache {
    pub name: &'static str,
    /// Relative to $HOME; None for a cache whose tool is told the folder.
    pub link: Option<&'static str>,
    /// The entries the floor deletes, the least recently written first,
    /// when the volume is under it (cache_entries.rs): each a path relative
    /// to the cache, whose segments may hold `*`, that names entries the
    /// cache's tool fetches or makes again when it finds one missing. They
    /// keep the cache from filling the volume.
    pub entries: &'static [&'static str],
}

impl SharedCache {
    pub fn link_path(&self, home: &Path) -> Option<PathBuf> {
        self.link.map(|link| home.join(link))
    }
}

/// The name of Gradle's shared cache, the Gradle user home.
pub const GRADLE: &str = "gradle";

/// The shared caches. Each keeps what its tool put in it until the volume is
/// under the floor, which then deletes its entries:
///   gradle          a module version's downloaded files, a transform's
///                   workspace, a build cache entry, a Gradle distribution;
///                   the units Gradle's own cleanup deletes
///   npm             a content file or an index bucket of npm's cache, a
///                   package npx installed, a log
///   nuget           a package version
///   swiftpm         a package's repository mirror, a downloaded artifact
///   xcode-cas       a folder of the compilation store, which keeps each
///                   generation of its store in a folder of its own
///   swift-packages  the folder of one lock file's resolution
///
/// The links for Gradle and NuGet point at their tools' whole home folders,
/// which also hold settings the person writes (gradle.properties, init
/// scripts, NuGet.Config); no entry holds one.
pub const SHARED_CACHES: &[SharedCache] = &[
    SharedCache {
        name: GRADLE,
        link: Some(".gradle"),
        entries: &[
            "caches/modules-2/files-2.1/*/*/*/*",
            "caches/*.*/transforms/*",
            "caches/transforms-*/*",
            "caches/jars-*/*",
            "caches/build-cache-*/*",
            "wrapper/dists/*/*",
        ],
    },
    SharedCache {
        name: "npm",
        link: Some(".npm"),
        entries: &[
            "_cacache/content-v2/*/*/*/*",
            "_cacache/index-v5/*/*/*",
            "_npx/*",
            "_logs/*",
        ],
    },
    SharedCache {
        name: "nuget",
        link: Some(".nuget"),
        entries: &["packages/*/*"],
    },
    SharedCache {
        name: "swiftpm",
        link: Some("Library/Caches/org.swift.swiftpm"),
        entries: &["repositories/*", "artifacts/*"],
    },
    // Xcode's compilation cache and the Swift packages that app builds
    // kept, which no build writes now; their bounds keep what is left of
    // them within the cap.
    SharedCache {
        name: "xcode-cas",
        link: None,
        entries: &["*"],
    },
    SharedCache {
        name: "swift-packages",
        link: None,
        entries: &["*"],
    },
];
