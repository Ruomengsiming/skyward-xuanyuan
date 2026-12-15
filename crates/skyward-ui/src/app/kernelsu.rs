//! The KernelSU page: whether its kernel module is in the vendor boot
//! image, to load as the phone starts, and the modules it manages.

use super::*;

impl App {
    /// The runtime read where KernelSU stands, or could not: keep it and
    /// show it if it changed.
    pub fn set_kernelsu(&mut self, kernelsu: Result<KernelSu, String>) {
        self.state.kernelsu_job = None;
        if self.state.kernelsu.as_ref() != Some(&kernelsu) {
            self.state.kernelsu = Some(kernelsu);
            self.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    fn module(id: &str, disabled: bool) -> skyward_kernelsu::Module {
        skyward_kernelsu::Module {
            id: id.into(),
            name: id.into(),
            version: "1.0".into(),
            description: String::new(),
            disabled,
            will_update: false,
            will_remove: false,
        }
    }

    #[test]
    fn home_opens_the_kernelsu_page() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        assert_eq!(tap(&mut app, &f, &i, Action::Open(Screen::KernelSu)), vec![Effect::ReadKernelSu], "the page asks where it stands");
        assert_eq!(app.screen(), Screen::KernelSu);
    }

    #[test]
    fn a_phone_without_the_module_is_offered_it() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::KernelSu, &f, &i);
        app.set_kernelsu(Ok(KernelSu { module: None, modules: Vec::new() }));
        let frame = app.frame(&f, &i);
        assert_eq!(frame.hits.iter().map(|h| h.action).collect::<Vec<_>>(), [Action::KernelSuInstall, Action::KernelSuRefresh]);
        assert_eq!(tap(&mut app, &f, &i, Action::KernelSuInstall), vec![Effect::InstallKernelSu]);
        assert_eq!(app.state.kernelsu_job, Some(KernelSuJob::Installing), "the page says it is being written");
    }

    #[test]
    fn a_phone_with_the_module_is_offered_its_removal_and_its_modules() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::KernelSu, &f, &i);
        app.set_kernelsu(Ok(KernelSu { module: Some(4096), modules: vec![module("adblock", false), module("busybox", true)] }));
        let frame = app.frame(&f, &i);
        assert_eq!(
            frame.hits.iter().map(|h| h.action).collect::<Vec<_>>(),
            [Action::KernelSuRemove, Action::KernelSuRefresh, Action::KernelSuToggle(0), Action::KernelSuToggle(1)]
        );
        assert_eq!(tap(&mut app, &f, &i, Action::KernelSuRemove), vec![Effect::RemoveKernelSu]);
        assert_eq!(
            tap(&mut app, &f, &i, Action::KernelSuToggle(0)),
            vec![Effect::SetKernelSuModule { id: "adblock".into(), on: false }],
            "a loaded module is turned off"
        );
    }

    #[test]
    fn a_page_that_could_not_read_offers_only_the_try_again() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::KernelSu, &f, &i);
        app.set_kernelsu(Err("read /dev/block/by-name/vendor_boot_a: Input/output error (os error 5)".into()));
        let frame = app.frame(&f, &i);
        assert_eq!(frame.hits.iter().map(|h| h.action).collect::<Vec<_>>(), [Action::KernelSuRefresh]);
    }
}
