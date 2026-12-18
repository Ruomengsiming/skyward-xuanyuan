//! Magisk as it sits on the phone: the build installed under /data/adb,
//! and the modules beside it. The recovery reads what the system left
//! there; enabling or removing a module is a file the Magisk in the
//! system acts on at its next start.

use anyhow::{bail, ensure, Context, Result};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The Magisk installation the system boots with.
pub const MAGISK: &str = "/data/adb/magisk";
/// The modules installed, each a folder of its own.
pub const MODULES: &str = "/data/adb/modules";

/// The Magisk build the system carries, as its own scripts name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// Its version name, such as 28.1 or 0972f67d-alpha.
    pub version: String,
    /// Its version code, which orders builds across channels.
    pub version_code: i64,
}

/// One Magisk module as its module.prop describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    /// The folder's name, which Magisk names the module by.
    pub id: String,
    pub name: String,
    pub version: String,
    pub version_code: i64,
    pub description: String,
    /// Whether Magisk will load it: off while a `disable` file sits in
    /// its folder.
    pub enabled: bool,
    /// Where the module asks to be told of a newer build, if it says.
    pub update_json: Option<String>,
}

/// The Magisk build installed, read from the scripts it ships with. A
/// phone without Magisk gives an error naming what was missing.
pub fn installed() -> Result<Installed> {
    let script = Path::new(MAGISK).join("util_functions.sh");
    read_util_functions(&script)
}

/// The Magisk build the recovery itself carries to patch with, for
/// `channel`: the tools the packer put beside `boot_patch.sh` name it. A
/// recovery that carries no such tools gives an error naming what was
/// missing. The page shows this as a build one can install without asking
/// the channel. The recovery reads it on the device only, so it is gated
/// like the UI that asks for it.
#[cfg(target_os = "android")]
pub fn bundled(channel: Channel) -> Result<Installed> {
    bundled_at(channel, Path::new("/"))
}

/// `bundled`, rooted at `root`: on the phone the tools live under
/// `/system/bin`, which a test points at a temporary folder instead.
#[cfg(any(target_os = "android", test))]
fn bundled_at(channel: Channel, root: &Path) -> Result<Installed> {
    let at = if channel.tools().starts_with('/') {
        root.join(&channel.tools()[1..])
    } else {
        root.join(channel.tools())
    };
    read_util_functions(&at.join("util_functions.sh"))
}

/// The build the Magisk scripts at `script` name.
fn read_util_functions(script: &Path) -> Result<Installed> {
    let text = fs::read_to_string(script).with_context(|| format!("read {}", script.display()))?;
    parse_util_functions(&text)
}

/// What Magisk's scripts name a build: the two lines they write beside
/// each other.
fn parse_util_functions(text: &str) -> Result<Installed> {
    let mut version = None;
    let mut version_code = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("MAGISK_VER=") {
            version = Some(v.trim_matches(|c| c == '\'' || c == '"').to_string());
        }
        if let Some(v) = line.strip_prefix("MAGISK_VER_CODE=") {
            version_code = v.trim().parse::<i64>().ok();
        }
    }
    let version = version.context("Magisk's scripts name no MAGISK_VER")?;
    let version_code = version_code.context("Magisk's scripts name no MAGISK_VER_CODE")?;
    Ok(Installed { version, version_code })
}

/// The modules installed, each read from its own module.prop, sorted by
/// name, case-insensitively.
pub fn modules() -> Result<Vec<Module>> {
    let at = Path::new(MODULES);
    let entries = match fs::read_dir(at) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("list {}", at.display())),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("list {}", at.display()))?;
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let Ok(prop) = fs::read_to_string(path.join("module.prop")) else { continue };
        let field = |key: &str| {
            prop.lines()
                .find_map(|l| l.strip_prefix(&format!("{key}=")))
                .map(|v| v.trim().to_string())
                .unwrap_or_default()
        };
        let id = field("id");
        if id.is_empty() {
            continue;
        }
        out.push(Module {
            name: field("name"),
            version: field("version"),
            version_code: field("versionCode").parse().unwrap_or(0),
            description: field("description"),
            enabled: !path.join("disable").exists(),
            update_json: {
                let u = field("updateJson");
                (!u.is_empty()).then_some(u)
            },
            id,
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    Ok(out)
}

/// Turn the module `id` on or off for the system's next start: Magisk
/// reads a `disable` file in the module's folder as "do not load me".
pub fn set_enabled(id: &str, enabled: bool) -> Result<()> {
    let folder = module_folder(id)?;
    let disable = folder.join("disable");
    match enabled {
        true => {
            if disable.exists() {
                fs::remove_file(&disable).with_context(|| format!("remove {}", disable.display()))?;
            }
        }
        false => {
            if !disable.exists() {
                fs::write(&disable, "").with_context(|| format!("write {}", disable.display()))?;
            }
        }
    }
    Ok(())
}

/// Ask Magisk to take the module `id` away at the system's next start:
/// a `remove` file in its folder is what Magisk acts on. Removing the
/// folder at once would leave scripts Magisk may still run half-gone.
pub fn mark_remove(id: &str) -> Result<()> {
    let folder = module_folder(id)?;
    let remove = folder.join("remove");
    fs::write(&remove, "").with_context(|| format!("write {}", remove.display()))?;
    Ok(())
}

/// Where the recovery keeps Magisk's boot-patch tools, as the packer
/// puts them in the ramdisk: the stable build, and the alpha one.
pub const TOOLS: &str = "/system/bin/magisk";
pub const TOOLS_ALPHA: &str = "/system/bin/magisk-alpha";

/// Which Magisk build the recovery patches the boot with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Alpha,
}

impl Channel {
    /// The folder the packer put this channel's tools in.
    fn tools(self) -> &'static str {
        match self {
            Channel::Stable => TOOLS,
            Channel::Alpha => TOOLS_ALPHA,
        }
    }
}

/// The init boot image the system starts from, as the links the phone
/// gives its partitions name it. On a GKI phone the ramdisk Magisk
/// patches sits in init_boot, not in boot.
pub fn init_boot(slot: &str) -> PathBuf {
    Path::new("/dev/block/by-name").join(format!("init_boot{slot}"))
}

/// Install Magisk in one step: patch a copy of the system slot's init
/// boot image with the tools the recovery carries for `channel`, then
/// write it back. The tools live beside `boot_patch.sh`, which runs them
/// by relative name, so the work is done in that folder.
///
/// Magisk patches the init boot the system starts from, so that boot must
/// be the stock one: patching a boot already patched by SukiSU or by
/// Magisk would lay a second patch over the first, and the phone may not
/// boot from it.
pub fn install_one_click(channel: Channel, slot: &str) -> Result<String> {
    let tools = Path::new(channel.tools());
    let script = tools.join("boot_patch.sh");
    ensure_script(&script)?;
    let boot = init_boot(slot);
    ensure!(boot.exists(), "{} is not there to patch", boot.display());
    ensure_stock_init_boot(&boot)?;
    let work = Path::new("/skyward/run");
    fs::create_dir_all(work).with_context(|| format!("make {}", work.display()))?;
    let image = work.join("magisk-boot.img");
    // fs::copy refuses a block device; read the partition and write the file.
    let mut from = fs::File::open(&boot).with_context(|| format!("open {}", boot.display()))?;
    let mut to = fs::File::create(&image).with_context(|| format!("create {}", image.display()))?;
    std::io::copy(&mut from, &mut to).with_context(|| format!("copy {} to {}", boot.display(), image.display()))?;
    // boot_patch.sh runs ./magiskboot and writes new-boot.img beside itself.
    let out = std::process::Command::new("/system/bin/sh")
        .arg("boot_patch.sh")
        .arg(&image)
        .current_dir(tools)
        .output()
        .context("run boot_patch.sh")?;
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        bail!("boot_patch.sh failed:\n{}", said.trim());
    }
    let patched = tools.join("new-boot.img");
    if !patched.exists() {
        bail!("boot_patch.sh wrote no new-boot.img:\n{}", said.trim());
    }
    // Write the patched image back into the system slot's init boot.
    let len = fs::metadata(&patched)?.len();
    let mut file = fs::File::open(&patched).with_context(|| format!("open {}", patched.display()))?;
    skyward_install::image::flash(&mut file, len, std::slice::from_ref(&boot), &mut |_, _| {})?;
    let _ = fs::remove_file(&patched);
    let _ = fs::remove_file(&image);
    // Summarise what the script said, one line for the screen.
    let note = said
        .lines()
        .find(|l| l.contains("Magisk") || l.contains("Patching") || l.contains("Done"))
        .unwrap_or("Magisk installed into the system slot's init boot")
        .trim()
        .to_string();
    Ok(note)
}

fn ensure_script(script: &Path) -> Result<()> {
    ensure!(script.is_file(), "the recovery carries no Magisk tools at {}", script.display());
    Ok(())
}

/// Refuse to patch an init boot that is not the stock one, so Magisk is
/// never laid over a patch already there. Where the recovery carries the
/// stock image SukiSU was patched from, the system slot's boot is
/// compared against it byte for byte; where it carries no such image,
/// the SukiSU marker in /data says it is in. Either way the refusal says
/// what to do next.
fn ensure_stock_init_boot(boot: &Path) -> Result<()> {
    let stock = Path::new(crate::sukisu::TOOLS).join(crate::sukisu::STOCK);
    if stock.is_file() {
        let reference = fs::read(&stock).with_context(|| format!("read {}", stock.display()))?;
        let mut current = fs::File::open(boot).with_context(|| format!("open {}", boot.display()))?;
        let mut have = Vec::new();
        current.read_to_end(&mut have).with_context(|| format!("read {}", boot.display()))?;
        ensure!(
            have == reference,
            "init_boot mismatch: {} is not the stock init boot (SukiSU or Magisk already patched it); refusing to patch it again — take the patch off first (Remove SukiSU, or restore the stock init boot)",
            boot.display()
        );
        return Ok(());
    }
    ensure!(
        !Path::new("/data/adb/ksu").exists(),
        "SukiSU is installed (/data/adb/ksu is there); refusing to patch Magisk over it — remove SukiSU first (Remove on the SukiSU page)"
    );
    Ok(())
}

/// The module `id`'s own folder, where a module of that name is installed.
fn module_folder(id: &str) -> Result<PathBuf> {
    // A module name is a folder name Magisk itself accepted; refuse
    // anything that could climb out of the modules folder.
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        bail!("{id:?} is not a module name");
    }
    let folder = Path::new(MODULES).join(id);
    if !folder.is_dir() {
        bail!("no module named {id} is installed");
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_name_that_climbs_out_is_refused() {
        assert!(set_enabled("../..", true).is_err());
        assert!(set_enabled("a/b", false).is_err());
        assert!(mark_remove("").is_err());
    }

    #[test]
    fn a_channel_s_tools_name_the_build_they_carry() {
        let tmp = tempfile::tempdir().unwrap();
        let tools = tmp.path().join("system/bin/magisk");
        fs::create_dir_all(&tools).unwrap();
        fs::write(tools.join("util_functions.sh"), "MAGISK_VER=30.7\nMAGISK_VER_CODE=30700\n").unwrap();
        let b = bundled_at(Channel::Stable, tmp.path()).unwrap();
        assert_eq!(b.version, "30.7");
        assert_eq!(b.version_code, 30700);
    }

    #[test]
    fn a_channel_with_no_tools_carries_no_build() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(bundled_at(Channel::Alpha, tmp.path()).is_err());
    }
}
