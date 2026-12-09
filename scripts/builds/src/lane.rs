//! An app of a repo, which its `.app-build` names (`boards::app_build`): a
//! Mac app (Xcode, the macOS bridge), an iOS app or an Android app (Gradle,
//! the Android bridge). An app build runs each app's steps in a process of
//! its own, on the Mac it picks for that app (app_place.rs), and the code
//! calls an app a lane.

use crate::fail;
use crate::fail::Result;
use boards::app_build::{APP_NAME_BYTES, App, Apps, Platform};

/// An app's name held in place, so that a lane is `Copy`: the name's bytes,
/// then zeros. Names order as their text does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Name {
    bytes: [u8; APP_NAME_BYTES],
    len: u8,
}

impl Name {
    /// <text>, which fits: `boards::app_build` refuses a longer app's name.
    const fn of(text: &str) -> Name {
        let source = text.as_bytes();
        let mut bytes = [0; APP_NAME_BYTES];
        let mut at = 0;
        while at < source.len() {
            bytes[at] = source[at];
            at += 1;
        }
        Name {
            bytes,
            len: source.len() as u8,
        }
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)])
            .expect("a name holds the text it was made from")
    }
}

/// One lane: an app of a repo, by its name and its platform. Lanes order by
/// platform, then name, as an `App` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lane {
    platform: Platform,
    name: Name,
}

/// A lane keeps its app's name and platform in JSON, as one word: the name
/// alone for an app named for its platform (`mac`), else
/// `<name>:<platform>`. What a page shows is `Lane::word`.
impl serde::Serialize for Lane {
    fn serialize<S: serde::Serializer>(&self, to: S) -> std::result::Result<S::Ok, S::Error> {
        if Lane::named_for(self.word()) == Some(*self) {
            to.serialize_str(self.word())
        } else {
            to.serialize_str(&format!("{}:{}", self.word(), self.platform.word()))
        }
    }
}

impl<'de> serde::Deserialize<'de> for Lane {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(from)?;
        let lane = match text.split_once(':') {
            None => Lane::named_for(&text),
            Some((name, platform)) => Platform::parse(platform)
                .filter(|_| boards::app_build::is_app_name(name))
                .map(|platform| Lane {
                    platform,
                    name: Name::of(name),
                }),
        };
        lane.ok_or_else(|| serde::de::Error::custom(format!("{text:?} is not a lane")))
    }
}

impl Lane {
    /// The app named `mac`, which runs on the mac platform.
    pub const MAC: Lane = Lane {
        platform: Platform::Mac,
        name: Name::of("mac"),
    };
    /// The app named `ios`, which runs on the ios platform.
    pub const IOS: Lane = Lane {
        platform: Platform::Ios,
        name: Name::of("ios"),
    };
    /// The app named `android`, which runs on the android platform.
    pub const ANDROID: Lane = Lane {
        platform: Platform::Android,
        name: Name::of("android"),
    };
    /// The app named `web`, which runs on the web platform.
    pub const WEB: Lane = Lane {
        platform: Platform::Web,
        name: Name::of("web"),
    };

    /// The lane that builds <app>.
    pub fn of(app: &App) -> Lane {
        Lane {
            platform: app.platform,
            name: Name::of(&app.name),
        }
    }

    /// The app named for a platform, when <word> is a platform's word. Such
    /// an app needs no `.app-build` line, and no line gives its name to an
    /// app on another platform.
    pub fn named_for(word: &str) -> Option<Lane> {
        match Platform::parse(word)? {
            Platform::Mac => Some(Lane::MAC),
            Platform::Ios => Some(Lane::IOS),
            Platform::Android => Some(Lane::ANDROID),
            Platform::Web => Some(Lane::WEB),
        }
    }

    /// The lane that <apps> (a repo's `app` lines) gives <word>, or none.
    pub fn parse_in(apps: &Apps, word: &str) -> Option<Lane> {
        apps.get(word).map(|app| Lane::of(&app))
    }

    /// `parse_in`, failing with the apps there are.
    pub fn parse_in_or_fail(apps: &[Lane], word: &str) -> Result<Lane> {
        match apps.iter().find(|lane| lane.word() == word) {
            Some(lane) => Ok(*lane),
            None => fail!(
                "{word:?} is no app of this repo's .app-build ({})",
                apps.iter()
                    .map(|lane| lane.word())
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
        }
    }

    /// The app's name.
    pub fn word(&self) -> &str {
        self.name.text()
    }

    /// The shots prefix that every shot name of the lane starts with
    /// (`mac.`): the prefix of a run of the lane's full set of shots.
    pub fn all_shots_prefix(self) -> String {
        format!("{}.", self.word())
    }

    /// The platform whose shots this lane builds, and whose row of the
    /// platform table (app_platform.rs) holds the lane's facts about its host.
    pub fn platform(self) -> Platform {
        self.platform
    }

    /// The app the lane builds.
    pub fn app(self) -> App {
        App {
            platform: self.platform,
            name: self.word().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lane_is_an_app_with_a_platform() {
        let ios = Lane::of(&App {
            platform: Platform::Mac,
            name: "zeta-shell".to_string(),
        });
        assert_eq!(ios.word(), "zeta-shell");
        assert_eq!(ios.platform(), Platform::Mac);
        assert_eq!(Lane::named_for("zeta-shell"), None);
        for lane in [ios, Lane::MAC] {
            let said = serde_json::to_string(&lane).unwrap();
            assert_eq!(serde_json::from_str::<Lane>(&said).unwrap(), lane);
        }
        assert_eq!(serde_json::to_string(&Lane::MAC).unwrap(), "\"mac\"");
        assert_eq!(Lane::of(&ios.app()), ios);
        assert_eq!(Lane::named_for("web"), Some(Lane::WEB));
        assert!(Lane::MAC < ios && ios < Lane::ANDROID);
    }

    #[test]
    fn a_lane_is_found_by_its_word() {
        assert_eq!(Lane::named_for("android"), Some(Lane::ANDROID));
        assert_eq!(Lane::named_for("ios"), Some(Lane::IOS));
        assert_eq!(Lane::named_for("tv"), None);
    }
}
