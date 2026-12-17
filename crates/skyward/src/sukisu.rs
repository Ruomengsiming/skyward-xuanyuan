//! SukiSU as the recovery carries it: the init boot the packer already
//! patched with it, and the stock init boot to put back. Installing writes
//! the patched image into the system slot's init boot, once the phone's
//! kernel is the very build it was made for; uninstalling writes the stock
//! image back, which is what takes SukiSU out again.
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// The folder the recovery keeps SukiSU's images in, as the packer put
/// them there.
pub const TOOLS: &str = "/system/bin/sukisu";

/// The init boot the packer patched with SukiSU, in `TOOLS`.
pub const PATCHED: &str = "sukisu_patched_boot.img";

/// The stock init boot it was patched from, in `TOOLS`: what to write back
/// to take SukiSU out again.
pub const STOCK: &str = "stock_init_boot.img";

/// The SukiSU-Nova build the patched image was baked with, in `TOOLS`: a
/// version file the packer put beside the images, read to say whether the
/// image is behind the newest release. The recovery reads it on the device
/// only, so it is gated like the UI that asks for it.
#[cfg(target_os = "android")]
pub const VERSION: &str = "version";

/// The kernel the phone this build is made for runs, and the only one the
/// patched init boot is for. The boot image is the phone's own stock one,
/// and the kernel it was patched against is named here as well, so the
/// check is exact and fails closed: a phone on any other kernel must not
/// take an init boot that is not its own.
pub const EXPECTED_KERNEL: &str = "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k";

/// The init boot the system starts from, as the links the phone gives its
/// partitions name it. On a GKI phone the ramdisk SukiSU patches sits in
/// init_boot, not in boot.
pub fn init_boot(slot: &str) -> PathBuf {
    Path::new("/dev/block/by-name").join(format!("init_boot{slot}"))
}

/// What the recovery carries of SukiSU, and what it expects of the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// Whether the recovery carries the patched init boot to install with.
    pub patched: bool,
    /// Whether it carries the stock one to uninstall with.
    pub stock: bool,
    /// The kernel the patched init boot is built for.
    pub expected_kernel: String,
    /// The kernel the phone runs, read now.
    pub kernel: String,
}

impl State {
    /// Whether the phone's kernel is the one the patched init boot is for.
    pub fn kernel_matches(&self) -> bool {
        self.kernel == self.expected_kernel
    }

}

/// What the recovery carries of SukiSU, read now, and the kernel the phone
/// runs as read from it. A phone the recovery is not made for is not an
/// error: the page shows why it would refuse.
pub fn state() -> Result<State> {
    let tools = Path::new(TOOLS);
    let kernel = skyward_info::kernel_release().context("read the phone's kernel release")?;
    Ok(State {
        patched: tools.join(PATCHED).is_file(),
        stock: tools.join(STOCK).is_file(),
        expected_kernel: EXPECTED_KERNEL.to_string(),
        kernel,
    })
}

/// The SukiSU-Nova build the recovery's patched image was baked with, read
/// from the version file the packer put beside the images. A recovery that
/// carries no such file is not an error: the page says it cannot tell. The
/// recovery reads it on the device only, so it is gated like the UI that
/// asks for it.
#[cfg(target_os = "android")]
pub fn version() -> Result<String> {
    let at = Path::new(TOOLS).join(VERSION);
    let v = fs::read_to_string(&at).with_context(|| format!("read {}", at.display()))?;
    Ok(v.trim().to_string())
}

/// Write the patched init boot into the system slot, so SukiSU is in once
/// the phone reboots to the system. The phone's kernel must be the build
/// the image was made for, and it is refused when it is not.
pub fn install(slot: &str) -> Result<String> {
    let tools = Path::new(TOOLS);
    let patched = tools.join(PATCHED);
    ensure!(
        patched.is_file(),
        "the recovery carries no SukiSU image at {}",
        patched.display()
    );
    let kernel = skyward_info::kernel_release().context("read the phone's kernel release")?;
    ensure!(
        kernel == EXPECTED_KERNEL,
        "kernel mismatch: this SukiSU image is built for {EXPECTED_KERNEL}, but the phone runs {kernel}; refusing to flash it"
    );
    let boot = init_boot(slot);
    ensure!(boot.exists(), "{} is not there to flash", boot.display());
    let len = fs::metadata(&patched)?.len();
    let mut file = fs::File::open(&patched).with_context(|| format!("open {}", patched.display()))?;
    skyward_install::image::flash(&mut file, len, std::slice::from_ref(&boot), &mut |_, _| {})?;
    Ok("SukiSU was written into the system slot's init boot".to_string())
}

/// Put the stock init boot back in the system slot, taking SukiSU out.
/// Unlike a module, this does not need the reboot to take hold: the phone
/// simply starts from the init boot it came from.
pub fn uninstall(slot: &str) -> Result<String> {
    let tools = Path::new(TOOLS);
    let stock = tools.join(STOCK);
    ensure!(
        stock.is_file(),
        "the recovery carries no stock init boot at {}",
        stock.display()
    );
    let boot = init_boot(slot);
    ensure!(boot.exists(), "{} is not there to flash", boot.display());
    let len = fs::metadata(&stock)?.len();
    let mut file = fs::File::open(&stock).with_context(|| format!("open {}", stock.display()))?;
    skyward_install::image::flash(&mut file, len, std::slice::from_ref(&boot), &mut |_, _| {})?;
    Ok("the system slot's init boot is stock again".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_the_image_is_made_for_is_accepted() {
        let s = State {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
        };
        assert!(s.kernel_matches());
    }

    #[test]
    fn any_other_kernel_is_refused() {
        let s = State {
            patched: true,
            stock: true,
            expected_kernel: "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k".into(),
            kernel: "6.6.127-4k-g46a034eca005-dirty".into(),
        };
        assert!(!s.kernel_matches());
    }

    #[test]
    fn the_init_boot_is_named_after_the_slot() {
        assert_eq!(init_boot("_a"), PathBuf::from("/dev/block/by-name/init_boot_a"));
        assert_eq!(init_boot("_b"), PathBuf::from("/dev/block/by-name/init_boot_b"));
    }
}
