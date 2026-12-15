//! KernelSU's kernel module: how the recovery puts it into the phone's
//! vendor boot image so that it loads as the phone starts, takes it out
//! again, and works with the modules KernelSU manages under
//! `/data/adb/modules`.

use anyhow::{Context, Result};
use skyward_bootimg::{lz4_legacy, Ramdisk, VendorBootImage};
use std::fs;
use std::path::{Path, PathBuf};

/// Where the phone's vendor boot image keeps the modules the first stage
/// init loads as the phone starts, and the lists of them.
const MODULES: &str = "lib/modules";
const LOAD_LIST: &str = "lib/modules/modules.load";
const DEP_LIST: &str = "lib/modules/modules.dep";
/// The module file's name, as KernelSU's builds carry it.
const FILE: &str = "kernelsu.ko";

/// The vendor boot image `image` with `module` added to the modules the
/// phone loads as it starts, and nothing else changed. An image that
/// already carries the module is given back as it is.
pub fn install(image: &[u8], module: &[u8]) -> Result<Vec<u8>> {
    let mut img = VendorBootImage::parse(image).context("read the vendor boot image")?;
    let mut rd = Ramdisk::decode(&img.ramdisk).context("unpack the vendor ramdisk")?;
    let path = format!("{MODULES}/{FILE}");
    if rd.find(&path).is_some() {
        return Ok(image.to_vec());
    }
    rd.add(&path, 0o644, module.to_vec()).context("add the module")?;
    add_line(&mut rd, LOAD_LIST, FILE)?;
    add_line(&mut rd, DEP_LIST, &format!("{MODULES}/{FILE}:"))?;
    img.ramdisk = lz4_legacy(&rd.archive()?);
    img.to_bytes()
}

/// The length of the module the vendor boot image `image` carries, or none
/// when it carries none.
pub fn installed(image: &[u8]) -> Result<Option<usize>> {
    let img = VendorBootImage::parse(image)?;
    let rd = Ramdisk::decode(&img.ramdisk)?;
    Ok(rd.find(&format!("{MODULES}/{FILE}")).map(|e| e.data.len()))
}

/// The vendor boot image `image` without KernelSU's module, as it was
/// before it was installed. An image without it is given back as it is.
pub fn remove(image: &[u8]) -> Result<Vec<u8>> {
    let mut img = VendorBootImage::parse(image)?;
    let mut rd = Ramdisk::decode(&img.ramdisk)?;
    let path = format!("{MODULES}/{FILE}");
    if !rd.remove(&path) {
        return Ok(image.to_vec());
    }
    drop_line(&mut rd, LOAD_LIST, FILE)?;
    drop_line(&mut rd, DEP_LIST, &format!("{MODULES}/{FILE}:"))?;
    img.ramdisk = lz4_legacy(&rd.archive()?);
    img.to_bytes()
}

/// Add `line` to the list `list` in the ramdisk, once: a list the ramdisk
/// does not have is left alone.
fn add_line(rd: &mut Ramdisk, list: &str, line: &str) -> Result<()> {
    let Some(entry) = rd.find(list) else {
        return Ok(());
    };
    let mut text = String::from_utf8_lossy(&entry.data).into_owned();
    if text.lines().any(|l| l.trim() == line) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
    rd.replace(list, text.into_bytes())
}

/// Take `line` out of the list `list` in the ramdisk, and give it back as
/// it was once no line of it is left.
fn drop_line(rd: &mut Ramdisk, list: &str, line: &str) -> Result<()> {
    let Some(entry) = rd.find(list) else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&entry.data).into_owned();
    let kept: String = text.lines().filter(|l| l.trim() != line).map(|l| format!("{l}\n")).collect();
    if kept != text {
        rd.replace(list, kept.into_bytes())?;
    }
    Ok(())
}

/// One module KernelSU manages, as the recovery sees it under
/// `/data/adb/modules`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// The folder's name, which is the module's own name.
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// The phone will not load it as it starts.
    pub disabled: bool,
    /// It is about to be replaced.
    pub will_update: bool,
    /// It is about to be taken away.
    pub will_remove: bool,
}

impl Module {
    /// Whether the phone loads it as it starts.
    pub fn loaded(&self) -> bool {
        !self.disabled && !self.will_remove
    }
}

/// The folder KernelSU keeps its modules in on the phone.
pub fn modules_dir() -> PathBuf {
    PathBuf::from("/data/adb/modules")
}

/// The modules in `root`, by their names.
pub fn modules(root: &Path) -> Result<Vec<Module>> {
    let mut out = Vec::new();
    let dir = match fs::read_dir(root) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(err) => return Err(err).context("read the modules folder"),
    };
    for entry in dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        let prop = read_prop(&path.join("module.prop"));
        out.push(Module {
            id,
            name: prop.name,
            version: prop.version,
            description: prop.description,
            disabled: path.join("disable").exists(),
            will_update: path.join("update").exists(),
            will_remove: path.join("remove").exists(),
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// Have the phone load the module `id` as it starts, or not.
pub fn set_enabled(root: &Path, id: &str, on: bool) -> Result<()> {
    let marker = root.join(id).join("disable");
    if on {
        remove_file_if_there(&marker)
    } else {
        fs::write(&marker, b"").with_context(|| format!("write {}", marker.display()))
    }
}

/// Have the phone take the module `id` away as it starts.
pub fn ask_remove(root: &Path, id: &str) -> Result<()> {
    let marker = root.join(id).join("remove");
    fs::write(&marker, b"").with_context(|| format!("write {}", marker.display()))
}

/// Take back the ask to take the module `id` away, or the mark that it is
/// about to be replaced.
pub fn unmark(root: &Path, id: &str, mark: &str) -> Result<()> {
    remove_file_if_there(&root.join(id).join(mark))
}

/// Take the module `id` away here and now: the recovery does what the phone
/// would do as it starts, without waiting for it.
pub fn delete(root: &Path, id: &str) -> Result<()> {
    let path = root.join(id);
    fs::remove_dir_all(&path).with_context(|| format!("take away {}", path.display()))
}

fn remove_file_if_there(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("take away {}", path.display())),
    }
}

/// What `module.prop` says of a module.
#[derive(Default)]
struct Prop {
    name: String,
    version: String,
    description: String,
}

fn read_prop(path: &Path) -> Prop {
    let mut prop = Prop::default();
    let Ok(text) = fs::read_to_string(path) else {
        return prop;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().to_string();
        match key.trim() {
            "name" => prop.name = value,
            "version" => prop.version = value,
            "description" => prop.description = value,
            _ => {}
        }
    }
    prop
}

#[cfg(test)]
mod tests {
    use super::*;
    use abootimg_oxide::binrw::io::NoSeek;
    use abootimg_oxide::binrw::BinWrite;
    use abootimg_oxide::VendorHeader;

    /// A vendor boot image of the phone's layout, holding `ramdisk`.
    fn image_with(ramdisk: &[u8]) -> Vec<u8> {
        let header = VendorHeader {
            page_size: 0x1000,
            kernel_addr: 0x8000,
            ramdisk_addr: 0x100_0000,
            vendor_ramdisk_size: u32::try_from(ramdisk.len()).unwrap(),
            cmdline: Box::new([0u8; 2048]),
            tags_addr: 0x100,
            board_name: [0u8; 16],
            dtb_size: 0,
            dtb_addr: 0,
            v4: None,
        };
        let mut out = Vec::new();
        header.write(&mut NoSeek::new(&mut out)).unwrap();
        out.resize(0x1000, 0);
        out.extend_from_slice(ramdisk);
        out.resize(out.len().div_ceil(0x1000) * 0x1000, 0);
        out
    }

    /// A vendor ramdisk holding the module lists and one other module, as
    /// the phone's own holds its modules.
    fn phone_ramdisk() -> Vec<u8> {
        let mut rd = Ramdisk { entries: Vec::new() };
        rd.add("lib/modules/modules.load", 0o644, b"foo.ko\n".to_vec()).unwrap();
        rd.add("lib/modules/modules.dep", 0o644, b"/lib/modules/foo.ko:\n".to_vec()).unwrap();
        rd.add("lib/modules/foo.ko", 0o644, b"foo".to_vec()).unwrap();
        lz4_legacy(&rd.archive().unwrap())
    }

    fn ramdisk_of(image: &[u8]) -> Ramdisk {
        let img = VendorBootImage::parse(image).unwrap();
        Ramdisk::decode(&img.ramdisk).unwrap()
    }

    #[test]
    fn installing_adds_the_module_and_has_the_phone_load_it() {
        let image = image_with(&phone_ramdisk());
        assert_eq!(installed(&image).unwrap(), None);

        let out = install(&image, b"kernelsu module").unwrap();
        assert_eq!(installed(&out).unwrap(), Some(b"kernelsu module".len()));

        let rd = ramdisk_of(&out);
        let module = rd.find("lib/modules/kernelsu.ko").unwrap();
        assert_eq!(module.data, b"kernelsu module");
        let load = String::from_utf8_lossy(&rd.find("lib/modules/modules.load").unwrap().data).into_owned();
        assert_eq!(load, "foo.ko\nkernelsu.ko\n", "loaded after the modules there");
        let dep = String::from_utf8_lossy(&rd.find("lib/modules/modules.dep").unwrap().data).into_owned();
        assert_eq!(dep, "/lib/modules/foo.ko:\nlib/modules/kernelsu.ko:\n");
    }

    #[test]
    fn installing_twice_changes_nothing_more() {
        let image = image_with(&phone_ramdisk());
        let once = install(&image, b"kernelsu module").unwrap();
        let twice = install(&once, b"kernelsu module").unwrap();
        assert_eq!(twice, once);
    }

    #[test]
    fn taking_it_out_leaves_what_was_there() {
        let image = image_with(&phone_ramdisk());
        let out = install(&image, b"kernelsu module").unwrap();
        let back = remove(&out).unwrap();

        let rd = ramdisk_of(&back);
        assert!(rd.find("lib/modules/kernelsu.ko").is_none());
        assert_eq!(String::from_utf8_lossy(&rd.find("lib/modules/modules.load").unwrap().data), "foo.ko\n");
        assert_eq!(String::from_utf8_lossy(&rd.find("lib/modules/modules.dep").unwrap().data), "/lib/modules/foo.ko:\n");
        assert_eq!(installed(&back).unwrap(), None);
    }

    #[test]
    fn modules_read_the_folder_they_are_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("foo")).unwrap();
        std::fs::write(root.join("foo/module.prop"), "id=foo\nname=Foo\nversion=1.2\ndescription=Does things\n").unwrap();
        std::fs::create_dir(root.join("bar")).unwrap();
        std::fs::write(root.join("bar/module.prop"), "id=bar\nname=Bar\n").unwrap();
        std::fs::write(root.join("bar/disable"), b"").unwrap();

        let found = modules(root).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "bar");
        assert!(found[0].disabled);
        assert!(!found[0].loaded());
        assert_eq!(found[1].name, "Foo");
        assert_eq!(found[1].version, "1.2");
        assert!(found[1].loaded());
    }

    #[test]
    fn enabling_and_taking_away_leave_the_marks_the_phone_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("foo")).unwrap();

        set_enabled(root, "foo", false).unwrap();
        assert!(root.join("foo/disable").exists());
        assert!(!modules(root).unwrap()[0].loaded());

        set_enabled(root, "foo", true).unwrap();
        assert!(!root.join("foo/disable").exists());

        ask_remove(root, "foo").unwrap();
        assert!(modules(root).unwrap()[0].will_remove);

        unmark(root, "foo", "remove").unwrap();
        assert!(!modules(root).unwrap()[0].will_remove);

        delete(root, "foo").unwrap();
        assert!(!root.join("foo").exists());
        assert!(modules(root).unwrap().is_empty());
    }

    /// Puts the phone's own module into a copy of its vendor boot image and
    /// takes it out again; run with `SKYWARD_VENDOR_BOOT` and
    /// `SKYWARD_KERNELSU_KO` pointing at the two files.
    #[test]
    #[ignore = "needs a vendor boot image and a KernelSU module"]
    fn a_real_vendor_boot_takes_the_module() {
        let (Ok(vb), Ok(ko)) = (std::env::var("SKYWARD_VENDOR_BOOT"), std::env::var("SKYWARD_KERNELSU_KO")) else {
            return;
        };
        let image = fs::read(&vb).unwrap();
        let module = fs::read(&ko).unwrap();
        assert_eq!(installed(&image).unwrap(), None, "the phone's image has no module yet");

        let out = install(&image, &module).unwrap();
        assert_eq!(installed(&out).unwrap(), Some(module.len()));
        let rd = ramdisk_of(&out);
        assert_eq!(rd.find("lib/modules/kernelsu.ko").unwrap().data.len(), module.len());
        let load = String::from_utf8_lossy(&rd.find("lib/modules/modules.load").unwrap().data).into_owned();
        assert!(load.lines().any(|l| l == "kernelsu.ko"), "the phone will load it");
        println!("image {} bytes, with the module {} bytes, {} entries", image.len(), out.len(), rd.entries.len());

        let back = remove(&out).unwrap();
        assert_eq!(installed(&back).unwrap(), None, "taken out again");
        println!("without the module {} bytes", back.len());
    }
}
