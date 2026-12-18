//! SukiSU as the recovery carries it: whether it can be installed, what
//! kernel it was built for, and what the phone runs. The page offers only
//! what the recovery actually carries, and says plainly when a phone's
//! kernel is not the one the image is for.

use super::*;

/// Whether SukiSU is in the init boot the system starts from, as the
/// recovery reads the slot against the images it carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SukiSUInstall {
    /// The slot's init boot is the patched image: SukiSU is in.
    Yes,
    /// It is the stock image: SukiSU is not in.
    No,
    /// It is neither of the two, or the recovery cannot tell.
    Unknown,
}

/// What the recovery carries of SukiSU, as the page shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SukiSUInfo {
    /// Whether the recovery carries the patched init boot.
    pub patched: bool,
    /// Whether it carries the stock one to put back.
    pub stock: bool,
    /// The kernel the patched init boot is built for.
    pub expected_kernel: String,
    /// The kernel the phone runs, as the recovery reads it.
    pub kernel: String,
    /// Whether SukiSU is in the system slot's init boot.
    pub installed: SukiSUInstall,
    /// Magisk's modules under /data/adb, as the SukiSU page shows them
    /// too: the two pages share the module directory.
    pub modules: Vec<MagiskModule>,
}

impl SukiSUInfo {
    /// Whether the phone's kernel is the one the image is built for.
    pub fn kernel_matches(&self) -> bool {
        self.kernel == self.expected_kernel
    }

    /// Whether the recovery carries the images to do anything with.
    pub fn usable(&self) -> bool {
        self.patched && self.stock
    }
}

/// How far asking SukiSU-Nova's releases for a newer build has come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SukiSUCheck {
    #[default]
    Idle,
    Asking,
    Failed(String),
    Answered(SukiSUNewest),
}

/// What SukiSU-Nova's latest release says of the newest build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SukiSUNewest {
    /// Its version, such as v3.0.1.
    pub version: String,
    /// Where it is released.
    pub url: String,
    /// It is newer than the build the image was baked with.
    pub newer: bool,
}

impl App {
    /// What the recovery carries of SukiSU and what the phone runs.
    pub fn sukisu_read(&mut self, info: Result<SukiSUInfo, String>) {
        self.state.sukisu = Some(info);
        if self.screen() == Screen::SukiSU {
            self.refresh();
        }
    }

    /// One-click install or uninstall finished: say how it went.
    pub fn sukisu_done(&mut self, outcome: Result<String, String>, now: u64) {
        match outcome {
            Ok(note) => self.report(&note, now),
            Err(why) => self.report(&why, now),
        }
    }

    /// What SukiSU-Nova's latest release answered of a newer build.
    pub fn sukisu_checked(&mut self, answer: Result<SukiSUNewest, String>) {
        self.state.sukisu_check = match answer {
            Ok(newest) => SukiSUCheck::Answered(newest),
            Err(why) => SukiSUCheck::Failed(why),
        };
        if self.screen() == Screen::SukiSU {
            self.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    #[test]
    fn the_advanced_page_opens_the_sukisu_page() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        tap(&mut app, &f, &i, Action::Open(Screen::Advanced));
        assert_eq!(
            tap(&mut app, &f, &i, Action::Open(Screen::SukiSU)),
            vec![Effect::ReadSukiSU],
            "the page asks what the recovery carries of SukiSU"
        );
        assert_eq!(app.screen(), Screen::SukiSU);
    }

    #[test]
    fn the_sukisu_page_reads_and_checks_when_online() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::SukiSU, &f, &i);
        app.sukisu_read(Ok(SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            installed: SukiSUInstall::No,
            modules: Vec::new(),
        }));
        assert!(app.state.sukisu.as_ref().unwrap().is_ok());
        // Checking asks the releases only once an answer is wanted.
        let fx = tap(&mut app, &f, &i, Action::CheckSukiSU);
        assert_eq!(fx, vec![Effect::CheckSukiSU]);
        app.sukisu_checked(Ok(SukiSUNewest { version: "v3.0.1".into(), url: "u".into(), newer: true }));
        assert!(matches!(app.state.sukisu_check, SukiSUCheck::Answered(_)));
    }

    #[test]
    fn the_kernel_the_image_is_for_is_accepted() {
        let s = SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            installed: SukiSUInstall::Yes,
            modules: Vec::new(),
        };
        assert!(s.kernel_matches());
        assert!(s.usable());
    }

    #[test]
    fn any_other_kernel_is_refused() {
        let s = SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.127-4k-g46a034eca005-dirty".into(),
            installed: SukiSUInstall::Unknown,
            modules: Vec::new(),
        };
        assert!(!s.kernel_matches());
        assert!(s.usable());
    }

    #[test]
    fn installing_and_removing_wait_for_a_swipe_to_confirm() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::SukiSU, &f, &i);
        app.sukisu_read(Ok(SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            installed: SukiSUInstall::No,
            modules: Vec::new(),
        }));
        // Neither writes the init boot until a swipe confirms it: the
        // page offers the tracks, and a slid knob sends the effect.
        assert_eq!(swipe(&mut app, &f, &i, Confirm::SukiSUInstall), vec![Effect::InstallSukiSU]);
        assert_eq!(swipe(&mut app, &f, &i, Confirm::SukiSUUninstall), vec![Effect::UninstallSukiSU]);
    }

    #[test]
    fn the_page_turns_a_module_off_by_the_list_it_read() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::SukiSU, &f, &i);
        app.sukisu_read(Ok(SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            installed: SukiSUInstall::Yes,
            modules: vec![MagiskModule {
                id: "demo".into(),
                name: "Demo".into(),
                version: "1.0".into(),
                description: String::new(),
                enabled: true,
            }],
        }));
        // The page acts on the module list it read with it, so the same
        // switch here and on the Magisk page names the module by id.
        assert_eq!(
            tap(&mut app, &f, &i, Action::SukiSUModuleEnabled { index: 0, enabled: false }),
            vec![Effect::MagiskEnabled { id: "demo".into(), enabled: false }]
        );
        assert_eq!(tap(&mut app, &f, &i, Action::SukiSUModuleRemove(0)), vec![]);
        assert_eq!(swipe(&mut app, &f, &i, Confirm::RemoveSukiSUModule(0)), vec![Effect::MagiskRemove("demo".into())]);
    }

    #[test]
    fn installing_sukisu_is_refused_while_magisk_is_in() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::SukiSU, &f, &i);
        app.sukisu_read(Ok(SukiSUInfo {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            installed: SukiSUInstall::No,
            modules: vec![],
        }));
        // Magisk already gives the phone its root: the SukiSU track is
        // greyed away, so the page holds no swipe for it, and the refusal
        // the page shows still holds underneath.
        app.magisk_read(Ok(("28.1".into(), 28100, vec![], None, None)));
        let hits: Vec<Action> = app.frame(&f, &i).hits.iter().map(|h| h.action).collect();
        assert!(!hits.contains(&Action::Confirm(Confirm::SukiSUInstall)), "no swipe for SukiSU while Magisk is in");
        assert_eq!(app.confirmed(Confirm::SukiSUInstall, 0), vec![], "refused while Magisk is in");
    }
}
