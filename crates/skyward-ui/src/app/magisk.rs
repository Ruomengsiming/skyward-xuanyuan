//! Magisk on the phone: the build the system carries, its modules, and
//! whether Magisk's channel has a newer build. The recovery only reads
//! and marks what Magisk in the system acts on at its next start.

use super::*;

/// Which Magisk build one-click install patches the boot with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MagiskChannel {
    Stable,
    Alpha,
}

/// The Magisk build installed and its modules, as the page shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MagiskInfo {
    /// Empty when Magisk is not installed under /data/adb at all.
    pub version: String,
    pub version_code: i64,
    pub modules: Vec<MagiskModule>,
    /// Why the build could not be read, when it could not.
    pub error: Option<String>,
}

impl MagiskInfo {
    /// Whether a Magisk build is present to manage.
    pub fn installed(&self) -> bool {
        !self.version.is_empty()
    }
}

/// One Magisk module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MagiskModule {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
}

/// How far asking Magisk's channel for a newer build has come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MagiskCheck {
    #[default]
    Idle,
    Asking,
    Failed(String),
    Answered(MagiskNewest),
}

/// What Magisk's channel says of the newest stable build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MagiskNewest {
    pub version: String,
    pub version_code: i64,
    pub url: String,
    pub newer: bool,
}

impl App {
    /// What the recovery read of Magisk under /data/adb. A phone with no
    /// Magisk yet is not an error: the page offers to install one.
    pub fn magisk_read(&mut self, info: Result<(String, i64, Vec<MagiskModule>), String>) {
        self.state.magisk = Some(match info {
            Ok((version, version_code, modules)) => Ok(MagiskInfo { version, version_code, modules, error: None }),
            Err(why) if why.contains("no Magisk") || why.contains("util_functions") || why.contains("/data/adb") => {
                Ok(MagiskInfo { version: String::new(), version_code: 0, modules: Vec::new(), error: None })
            }
            Err(why) => Err(why),
        });
        if self.screen() == Screen::Magisk {
            self.refresh();
        }
    }

    /// What Magisk's channel answered of a newer build.
    pub fn magisk_checked(&mut self, answer: Result<MagiskNewest, String>) {
        self.state.magisk_check = match answer {
            Ok(newest) => MagiskCheck::Answered(newest),
            Err(why) => MagiskCheck::Failed(why),
        };
        if self.screen() == Screen::Magisk {
            self.refresh();
        }
    }

    /// Changing a module failed: the page says why. A change that went
    /// has the runtime read the list again before telling the page.
    pub fn magisk_failed(&mut self, why: String, now: u64) {
        self.report(&why, now);
    }

    /// One-click Magisk install finished: say how it went. A success is
    /// followed by the runtime reading the build again.
    pub fn magisk_installed(&mut self, outcome: Result<String, String>, now: u64) {
        match outcome {
            Ok(note) => self.report(&note, now),
            Err(why) => self.report(&why, now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    #[test]
    fn the_advanced_page_opens_the_magisk_page() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        tap(&mut app, &f, &i, Action::Open(Screen::Advanced));
        assert_eq!(tap(&mut app, &f, &i, Action::Open(Screen::Magisk)), vec![Effect::ReadMagisk], "the page asks what Magisk the system carries");
        assert_eq!(app.screen(), Screen::Magisk);
    }

    #[test]
    fn the_magisk_page_reads_and_checks_when_online() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok(("0972f67d-alpha".into(), 31100, vec![])));
        assert!(app.state.magisk.as_ref().unwrap().is_ok());
        // Checking asks the channel only once an answer is wanted.
        let fx = tap(&mut app, &f, &i, Action::CheckMagisk);
        assert_eq!(fx, vec![Effect::CheckMagisk]);
        app.magisk_checked(Ok(MagiskNewest { version: "29.0".into(), version_code: 29000, url: "u".into(), newer: true }));
        assert!(matches!(app.state.magisk_check, MagiskCheck::Answered(_)));
    }

    #[test]
    fn a_module_is_turned_off_and_the_list_read_again() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok(("28.1".into(), 28100, vec![MagiskModule {
            id: "demo".into(),
            name: "Demo".into(),
            version: "1.0".into(),
            description: String::new(),
            enabled: true,
        }])));
        assert_eq!(
            tap(&mut app, &f, &i, Action::MagiskEnabled { index: 0, enabled: false }),
            vec![Effect::MagiskEnabled { id: "demo".into(), enabled: false }]
        );
    }

    #[test]
    fn a_module_row_s_remove_button_asks_magisk_to_take_it_away() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok(("28.1".into(), 28100, vec![MagiskModule {
            id: "demo".into(),
            name: "Demo".into(),
            version: "1.0".into(),
            description: String::new(),
            enabled: true,
        }])));
        assert_eq!(tap(&mut app, &f, &i, Action::MagiskRemove(0)), vec![Effect::MagiskRemove("demo".into())]);
    }
}
