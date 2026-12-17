//! SukiSU as the recovery carries it: whether it can be installed, what
//! kernel it was built for, and what the phone runs. The page offers only
//! what the recovery actually carries, and says plainly when a phone's
//! kernel is not the one the image is for.

use super::*;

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
        };
        assert!(!s.kernel_matches());
        assert!(s.usable());
    }
}
