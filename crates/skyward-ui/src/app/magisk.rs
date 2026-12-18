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
    /// The build the recovery carries to patch with, stable: what the page
    /// offers to install without asking the channel. `None` when the
    /// recovery carries no such tools.
    pub bundled_stable: Option<(String, i64)>,
    /// The build the recovery carries to patch with, alpha: what the page
    /// offers to install without asking the channel. `None` when the
    /// recovery carries no such tools.
    pub bundled_alpha: Option<(String, i64)>,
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

/// What the recovery read of Magisk under /data/adb and of each build it
/// carries to patch with: the build installed, its modules, and the build
/// the recovery carries for the stable and alpha channels.
pub type MagiskRead = (String, i64, Vec<MagiskModule>, Option<(String, i64)>, Option<(String, i64)>);

impl App {
    /// What the recovery read of Magisk under /data/adb. A phone with no
    /// Magisk yet is not an error: the page offers to install one.
    pub fn magisk_read(&mut self, info: Result<MagiskRead, String>) {
        self.state.magisk = Some(match info {
            Ok((version, version_code, modules, bundled_stable, bundled_alpha)) => Ok(MagiskInfo {
                version,
                version_code,
                modules,
                error: None,
                bundled_stable,
                bundled_alpha,
            }),
            Err(why) if why.contains("no Magisk") || why.contains("util_functions") || why.contains("/data/adb") => Ok(MagiskInfo {
                version: String::new(),
                version_code: 0,
                modules: Vec::new(),
                error: None,
                bundled_stable: None,
                bundled_alpha: None,
            }),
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
        app.magisk_read(Ok(("0972f67d-alpha".into(), 31100, vec![], None, None)));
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
        }], None, None)));
        assert_eq!(
            tap(&mut app, &f, &i, Action::MagiskEnabled { index: 0, enabled: false }),
            vec![Effect::MagiskEnabled { id: "demo".into(), enabled: false }]
        );
    }

    #[test]
    fn a_module_row_s_remove_mark_folds_its_submenu_out_and_a_swipe_takes_it_away() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok(("28.1".into(), 28100, vec![MagiskModule {
            id: "demo".into(),
            name: "Demo".into(),
            version: "1.0".into(),
            description: String::new(),
            enabled: true,
        }], None, None)));
        // A touch on the mark only folds the row's remove submenu out; the
        // swipe of the track inside it is what asks Magisk to take the
        // module away.
        assert_eq!(tap(&mut app, &f, &i, Action::MagiskRemove(0)), vec![]);
        assert_eq!(swipe(&mut app, &f, &i, Confirm::RemoveMagiskModule(0)), vec![Effect::MagiskRemove("demo".into())]);
    }

    #[test]
    fn a_module_row_s_remove_submenu_folds_out_away_and_back_again() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok((
            "28.1".into(),
            28100,
            vec![MagiskModule { id: "demo".into(), name: "Demo".into(), version: "1.0".into(), description: String::new(), enabled: true }],
            None,
            None,
        )));
        // The remove submenu is folded away until the row's mark is touched,
        // and touching it again folds it away.
        let submenu = |a: &mut App| a.frame(&f, &i).hits.iter().any(|h| h.action == Action::Confirm(Confirm::RemoveMagiskModule(0)));
        assert!(!submenu(&mut app), "folded away until the mark is touched");
        tap(&mut app, &f, &i, Action::MagiskRemove(0));
        assert!(submenu(&mut app), "the track is there once the submenu is out");
        tap(&mut app, &f, &i, Action::MagiskRemove(0));
        assert!(!submenu(&mut app), "and touching the mark again folds it away");
    }

    #[test]
    fn installing_magisk_waits_for_a_swipe_to_confirm() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok((
            String::new(),
            0,
            vec![],
            Some(("30.7".into(), 30700)),
            Some(("0972f67d-alpha".into(), 31100)),
        )));
        // A one-click row folds its submenu out; only then is its track
        // there to swipe, and a slid knob sends the effect for the channel
        // the row names.
        tap(&mut app, &f, &i, Action::MagiskSubmenu(MagiskChannel::Stable));
        assert_eq!(swipe(&mut app, &f, &i, Confirm::MagiskInstall), vec![Effect::InstallMagisk(MagiskChannel::Stable)]);
        tap(&mut app, &f, &i, Action::MagiskSubmenu(MagiskChannel::Alpha));
        assert_eq!(swipe(&mut app, &f, &i, Confirm::MagiskInstallAlpha), vec![Effect::InstallMagisk(MagiskChannel::Alpha)]);
    }

    #[test]
    fn a_one_click_row_folds_its_submenu_out_and_back() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok((
            String::new(),
            0,
            vec![],
            Some(("30.7".into(), 30700)),
            Some(("0972f67d-alpha".into(), 31100)),
        )));
        // Tapping a one-click row opens its submenu, and tapping it again
        // folds it away; opening the other row moves the fold.
        tap(&mut app, &f, &i, Action::MagiskSubmenu(MagiskChannel::Stable));
        assert_eq!(app.state.magisk_expand, Some(MagiskChannel::Stable));
        tap(&mut app, &f, &i, Action::MagiskSubmenu(MagiskChannel::Alpha));
        assert_eq!(app.state.magisk_expand, Some(MagiskChannel::Alpha));
        tap(&mut app, &f, &i, Action::MagiskSubmenu(MagiskChannel::Alpha));
        assert_eq!(app.state.magisk_expand, None);
    }

    #[test]
    fn installing_magisk_is_refused_while_sukisu_is_in() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok((
            String::new(),
            0,
            vec![],
            Some(("30.7".into(), 30700)),
            Some(("0972f67d-alpha".into(), 31100)),
        )));
        // SukiSU already gives the phone its root, so the one-click track
        // is greyed away: the page holds no swipe for the channel, and the
        // refusal the page shows for it still holds underneath.
        app.sukisu_read(Ok(SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            installed: SukiSUInstall::Yes,
            modules: vec![],
        }));
        tap(&mut app, &f, &i, Action::MagiskSubmenu(MagiskChannel::Stable));
        let hits: Vec<Action> = app.frame(&f, &i).hits.iter().map(|h| h.action).collect();
        assert!(!hits.contains(&Action::Confirm(Confirm::MagiskInstall)), "no swipe for Magisk while SukiSU is in");
        assert_eq!(app.confirmed(Confirm::MagiskInstall, 0), vec![], "refused while SukiSU is in");
    }

    #[test]
    fn the_build_the_recovery_carries_is_kept_for_the_page() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Magisk, &f, &i);
        app.magisk_read(Ok((
            "28.1".into(),
            28100,
            vec![],
            Some(("30.7".into(), 30700)),
            Some(("0972f67d-alpha".into(), 31100)),
        )));
        let info = app.state.magisk.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(info.bundled_stable, Some(("30.7".into(), 30700)));
        assert_eq!(info.bundled_alpha, Some(("0972f67d-alpha".into(), 31100)));
    }
}
