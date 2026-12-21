// The raising serves the phone and the host tests.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

//! The current the charger takes in, which a recovery leaves at the port's
//! floor.
//!
//! The kernel's charger driver keeps the input current where the port it is
//! plugged into puts it — the 500 mA of a charging downstream port — until a
//! program of the user's raises it. Android does that from its health service
//! and the phone maker's own charging programs, and a recovery runs none of
//! them: the driver says the charger is on and online, the fuel gauge counts
//! down, and the phone takes in a fraction of an ampere. The driver is there
//! and the limit is not, so what is raised here is the limit and not the
//! charger.
//!
//! The value is raised in the first of two ways that takes it:
//!
//! 1. Written into every `input_current_limit` the kernel's power supply
//!    class holds, which is where the charger's own driver keeps the limit of
//!    each current the charger takes from. The class is read first and the
//!    folders the drivers keep their supplies in after it, since a phone whose
//!    supplies the class does not show still has the files.
//! 2. Where the driver takes none of them, voted through the platform's own
//!    debug folder, where this phone's own init votes as it boots. Which folder
//!    that is and which of its votes is the port's are not this build's to
//!    know: the folder is looked for under [`DEBUGFS`], and every vote in it is
//!    tried, the ones whose names speak of the port's 5 V current first.
//!    **A vote made here stays in force**: the driver holds the input current at
//!    what is voted until the vote is taken back, and nothing in a recovery
//!    takes it back by itself. [`release`] is that, and it is what the phone's
//!    own init does as its system goes down.
//!
//! A write that returns nothing is not a vote that took: this phone's `usb`
//! supply answers every write and reads back zero, so what settles a vote is
//! the current the supplies carry afterwards, watched for [`SETTLE`] and, where
//! the vote shows a hint of an effect but no clear one, over the gauge's own
//! slower band, [`GAUGE`]. A vote that moves nothing is taken back before the
//! next is made.

use anyhow::{anyhow, bail, Context, Result};
use skyward_config::Charging;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the kernel keeps a supply for each of the phone's: the charger, the
/// battery, the port, the wireless receiver.
const POWER_SUPPLY: &str = "/sys/class/power_supply";
/// Where the drivers of the phone's platform devices keep their own files: on
/// a phone whose supplies the class folder does not show, this is where the
/// charger driver's are.
const PLATFORM: &str = "/sys/devices/platform";
/// How many folders below [`PLATFORM`] the limit is looked for: the charger
/// driver's folder sits that deep under the bus of the phone's own.
const DEPTH: usize = 7;
/// The file each of the charger's supplies says the current it may take from
/// the port in, in µA.
const LIMIT: &str = "input_current_limit";
const DEBUGFS: &str = "/sys/kernel/debug";
const DEBUGFS_DEVICE: &str = "debugfs";
/// The folders the platform keeps its own votes in, in the order they are
/// looked for: this phone's platform keeps them in its business folder, and
/// another build of the same platform in the PMIC's.
const VOTABLES: [&str; 2] = ["business-votable", "pmic-votable"];
/// The three files of one vote: whether it is on, what is voted, and what the
/// platform holds in it now, which is where a vote another program has made
/// shows.
const ACTIVE: &str = "force_active";
const VALUE: &str = "force_val";
const STATUS: &str = "status";
/// Where the value a vote overwrites is kept, so that a release of another run
/// — the recovery's own start votes, and its command line takes the votes back
/// — puts back what was there before it.
const LEDGER: &str = "/tmp/skyward-charging.votes";
/// How long after the first raise the second one is made: the driver settles
/// the limit again as the charger comes up, and Android raises it from a
/// program that keeps running, which a recovery has none of.
const AGAIN: Duration = Duration::from_secs(3);
/// How long a vote is given to show in the currents, and how many times they
/// are read across it: the first read is at once and the last at the end.
const SETTLE: Duration = Duration::from_secs(5);
const SAMPLES: usize = 3;
/// How long the gauge is watched over when a vote shows a hint of an effect but
/// no clear one: a battery's own count moves in minutes, not in seconds.
const GAUGE: Duration = Duration::from_secs(60);
const GAUGE_SAMPLES: usize = 4;
/// What counts as a current that clearly moved, in µA. The port's `current_now`
/// swings as the charger comes up and the programs on the phone come and go, so
/// a rise that is not this large is not one to trust.
const MARGIN: i64 = 20_000;

/// One of the kernel's power supplies, read as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supply {
    /// The name the supply is at under the class folder, such as `usb`.
    pub name: String,
    /// What the supply is, such as `Battery` or `USB`.
    pub kind: Option<String>,
    pub status: Option<String>,
    pub capacity: Option<u64>,
    /// What flows through the supply, in µA: positive is into the battery,
    /// negative out of it.
    pub current_now: Option<i64>,
    /// What the supply may take from the port, in µA.
    pub input_current_limit: Option<u64>,
    /// What the supply's `online` file says, as it says it.
    pub online: Option<String>,
}

impl Supply {
    /// Read the supply kept in `dir`. A file that is not there is one the
    /// supply has nothing to say through: drivers make and take them away as
    /// the port is plugged and unplugged, and Qualcomm's connector says it
    /// cannot tell yet early in a boot.
    fn read(dir: &Path) -> Supply {
        Supply {
            name: dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string()),
            kind: word(&dir.join("type")),
            status: word(&dir.join("status")),
            capacity: number(&dir.join("capacity")),
            current_now: number(&dir.join("current_now")),
            input_current_limit: number(&dir.join(LIMIT)),
            online: word(&dir.join("online")),
        }
    }

    /// The supply as one line, a `-` for each reading it did not answer with.
    pub fn said(&self) -> String {
        format!(
            "{}: type {}, online {}, status {}, capacity {}, current_now {}, input_current_limit {}",
            self.name,
            self.kind.as_deref().unwrap_or("-"),
            self.online.as_deref().unwrap_or("-"),
            self.status.as_deref().unwrap_or("-"),
            or_dash(self.capacity),
            or_dash(self.current_now),
            or_dash(self.input_current_limit),
        )
    }

    /// Whether the supply is the port's own, which carries the limit raised
    /// here: the one named `usb`, or the one that says it is a USB supply.
    fn is_the_port(&self) -> bool {
        self.name == "usb" || self.kind.as_deref() == Some("USB")
    }

    /// Whether the supply is the battery's, whose own count and current say
    /// what the port is giving it.
    fn is_the_battery(&self) -> bool {
        self.name == "battery" || self.kind.as_deref() == Some("Battery")
    }
}

/// One file the raise went through: what it held, and how writing it went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tried {
    pub path: PathBuf,
    /// The value it held before, in µA, where it could be read.
    pub before: Option<u64>,
    /// The value read back after the write, or why the kernel took none.
    pub after: std::result::Result<u64, String>,
}

impl Tried {
    /// The file as one line: what it held and what came of it.
    pub fn said(&self) -> String {
        let before = or_dash(self.before);
        match &self.after {
            Ok(read) => format!("{}: {before} -> {read} µA", self.path.display()),
            Err(why) => format!("{}: {before} -> none taken, {why}", self.path.display()),
        }
    }
}

/// What the supplies carried at one moment, in µA, and the battery's own count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reading {
    pub capacity: Option<u64>,
    /// The battery's `current_now`: negative is current out of it.
    pub battery: Option<i64>,
    /// The port's `current_now`: what it is giving the phone.
    pub port: Option<i64>,
}

impl Reading {
    /// What the supplies under `root` carry now.
    fn read(root: &Path) -> Reading {
        let supplies = supplies_under(root).unwrap_or_default();
        let battery = supplies.iter().find(|supply| supply.is_the_battery());
        let port = supplies.iter().find(|supply| supply.is_the_port());
        Reading {
            capacity: battery.and_then(|supply| supply.capacity),
            battery: battery.and_then(|supply| supply.current_now),
            port: port.and_then(|supply| supply.current_now),
        }
    }
}

/// One vote: the folder it was made in, what was written there, what came back,
/// and what the currents did either side of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    /// The vote's folder.
    pub path: PathBuf,
    /// The folder's name alone, which is what its rank and the reports say it
    /// by.
    pub name: String,
    /// What was written into `force_val`.
    pub wrote: u64,
    /// The unit `force_val` takes, as the folder's own values told it.
    pub unit: &'static str,
    /// What `force_active` and `force_val` read back after the write.
    pub active_after: Option<u64>,
    pub value_after: Option<u64>,
    /// What the folder's `status` says, which is where a vote another program
    /// has made shows.
    pub status: Option<String>,
    /// The currents before the vote and once it had its time.
    pub before: Reading,
    pub after: Reading,
    /// Whether the currents moved enough for the vote to be called one that
    /// took.
    pub held: bool,
    /// Why it held, or what was done about one that did not.
    pub why: String,
}

impl Attempt {
    /// The vote as one line: what was written, what came back, and what the
    /// currents did either side of it.
    pub fn said(&self) -> String {
        format!(
            "voted through {}: wrote {ACTIVE} 1, {VALUE} {} {}; read back {ACTIVE} {}, {VALUE} {}, {STATUS} {}; {}; {}",
            self.name,
            self.wrote,
            self.unit,
            or_dash(self.active_after),
            or_dash(self.value_after),
            or_dash(self.status.clone()),
            moved_said(self.before, self.after),
            self.why,
        )
    }
}

/// What the way the value was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// Written into the supply's own limit file.
    Limit,
    /// Voted through the platform's own debug folder, which holds it until the
    /// vote is taken back.
    Vote,
}

/// What a raise did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub via: Via,
    /// What was asked for, in µA.
    pub want: u64,
    /// What the kernel says the port may take now, in µA, where the phone has
    /// a supply to ask and it answers.
    pub read_back: Option<u64>,
    /// Every file the limit was looked for in, and what came of each.
    pub tried: Vec<Tried>,
    /// The folder the votes were looked for in, where it was found.
    pub root: Option<PathBuf>,
    /// The vote that took, where one did.
    pub voted: Option<Attempt>,
}

impl Outcome {
    /// How the value was taken, and what the kernel reads now.
    pub fn said(&self) -> String {
        let took: Vec<String> = self.tried.iter().filter(|t| t.after.is_ok()).map(|t| t.said()).collect();
        let at = match (self.via, &self.root) {
            (Via::Vote, Some(root)) => format!("votable root {}, ", root.display()),
            _ => String::new(),
        };
        let way = match (self.via, &self.voted) {
            (Via::Limit, _) => format!("through {LIMIT}, at {}", took.join("; ")),
            (Via::Vote, Some(voted)) => voted.said(),
            (Via::Vote, None) => format!("voted through {}", self.root.as_deref().map(|root| root.display().to_string()).unwrap_or_else(|| "the platform's own folder".into())),
        };
        let now = match self.read_back {
            Some(read) if read == self.want => format!("{read} µA"),
            Some(read) => format!("{read} µA, not the {} µA asked for", self.want),
            None => "no supply to read it from".to_string(),
        };
        format!("{at}{way}; the port's limit reads {now}")
    }
}

/// Raise the current the charger may take to `want` µA, and say how.
///
/// The limit is written first, into every file that holds one, and the
/// platform's own votes are made only where the driver took none of them: a
/// vote holds whatever else asks, so it is the last way rather than the first.
/// Where neither works, the error says what every file and every vote answered,
/// the currents either side of each of them, and what each folder's `status`
/// holds, which is where the vote the platform is already under shows.
pub fn raise_input_current(want: u64) -> Result<Outcome> {
    if want == 0 {
        bail!("nothing to raise the current to");
    }
    let tried = limits(Path::new(POWER_SUPPLY), 0).into_iter().chain(limits(Path::new(PLATFORM), DEPTH)).map(|path| raise_at(&path, want)).collect::<Vec<_>>();
    if let Some(read) = took(&tried, want) {
        let read_back = port_limit();
        return Ok(Outcome { via: Via::Limit, want, read_back: read_back.or(Some(read)), tried, root: None, voted: None });
    }
    // The driver took none of them. What the votes answer is said with the
    // files behind it: a limit that cannot be raised at all is one reason,
    // whichever way it was asked.
    let files: Vec<String> = tried.iter().map(Tried::said).collect();
    let mounted = mount_debugfs();
    let Some(root) = votable_root() else {
        bail!(
            "no {LIMIT} took {want} µA either: {}; and no vote can be made, since none of {} is there ({mounted})",
            files.join("; "),
            votable_roots().iter().map(|root| root.display().to_string()).collect::<Vec<_>>().join(" or ")
        );
    };
    let field = Field { gauge: Path::new(POWER_SUPPLY), ledger: Path::new(LEDGER), settle: SETTLE, watch: GAUGE };
    let candidates = votes(&root);
    if candidates.is_empty() {
        bail!("no {LIMIT} took {want} µA either: {}; and {root} holds no vote to make ({mounted})", files.join("; "), root = root.display());
    }
    let baseline = sample(field.gauge, Duration::from_secs(1), 2);
    let mut attempts = Vec::new();
    for node in &candidates {
        let attempt = vote(node, want, &field, baseline);
        let held = attempt.held;
        attempts.push(attempt);
        if held {
            // A limit that reads zero is one the supply answers every write
            // with and takes none of — this phone's `usb` is one — so the
            // currents read either side of the vote are what is said instead.
            let read_back = port_limit().filter(|limit| *limit > 0);
            return Ok(Outcome { via: Via::Vote, want, read_back, tried, root: Some(root), voted: attempts.last().cloned() });
        }
    }
    Err(refused(want, &root, &mounted, &tried, &attempts))
}

/// Take back every vote this program made: `force_active` and `force_val` back
/// to what they held before it touched them, as this phone's own init does as
/// its system goes down. The input current then falls back to what the port
/// puts it at.
pub fn release() -> Result<String> {
    release_at(Path::new(LEDGER), &mount_debugfs())
}

/// Take back the votes kept in `at`.
fn release_at(at: &Path, mounted: &str) -> Result<String> {
    let kept = kept(at);
    if kept.is_empty() {
        bail!("nothing here voted: {} holds no vote to take back ({mounted})", at.display());
    }
    let mut said = Vec::new();
    let mut failures = Vec::new();
    for kept in &kept {
        let mut one = Vec::new();
        for (file, was) in [(ACTIVE, kept.active), (VALUE, kept.value)] {
            let path = kept.path.join(file);
            let text = was.map(|was| was.to_string()).unwrap_or_else(|| "0".to_string());
            match written(&path, &text) {
                Ok(()) => one.push(format!("{file} {text}")),
                Err(e) => failures.push(format!("write {text} to {}: {}", path.display(), why(&e))),
            }
        }
        said.push(format!("{}: {}", kept.path.display(), one.join(", ")));
    }
    if !failures.is_empty() {
        bail!("{} of the {} votes were not taken back: {}", failures.len(), kept.len(), failures.join("; "));
    }
    let _ = std::fs::remove_file(at);
    Ok(format!("{mounted}; {} vote(s) taken back: {}", kept.len(), said.join("; ")))
}

/// Raise the current the configuration names now, and again a few seconds
/// later, saying what the supplies read either side of each raise.
///
/// A failure is said and nothing else: the recovery works on what current it is
/// given, so charging is not a step the rest waits for. Both raises are on a
/// thread of their own for that reason — the first may watch the gauge for a
/// minute or more, and the pages have to be drawn before it ends.
pub fn start(charging: Option<&Charging>) {
    let Some(charging) = charging else {
        let _ = skyward_sys::kmsg("charging: the configuration names no current to raise");
        return;
    };
    let want = charging.input_current_limit;
    // The first raise ran here, on the thread the pages are drawn on, and took
    // the bootloader's logo with it: on this phone it votes, finds the port
    // moved but not by enough, and watches the gauge for `GAUGE`, which was
    // 92 seconds of a phone that looked dead. `RAISE` keeps the two raises
    // from overlapping, as it did when only the second was on a thread.
    let raised = std::thread::Builder::new().name("charging".into()).spawn(move || {
        let _ = step("charging", || raise_and_report(want));
        std::thread::sleep(AGAIN);
        let _ = step("charging again", || raise_and_report(want));
    });
    if let Err(e) = raised {
        let _ = skyward_sys::kmsg(&format!("charging: no thread for the raise: {e}"));
    }
}

/// One raise at a time: the second is made while the first may still be
/// watching the currents, and two of them over one folder would take each
/// other's votes back.
static RAISE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Raise the current to `want` µA and say what the supplies read before and
/// after it, as the command of its own says it.
pub fn raise_and_report(want: u64) -> Result<String> {
    let _one_at_a_time = RAISE.lock().unwrap_or_else(|e| e.into_inner());
    let before = look();
    let outcome = raise_input_current(want)?;
    Ok(format!("{before}\n{}\nafter: {}", outcome.said(), look()))
}

/// Say what the supplies hold and what the platform's own votes hold, writing
/// nothing: debugfs is not mounted by this, since a reading leaves the phone as
/// it was, and a recovery that brought nothing up has none.
pub fn report() -> Result<()> {
    let roots: Vec<String> = votable_roots()
        .iter()
        .map(|root| if root.is_dir() { root.display().to_string() } else { format!("{} (not there)", root.display()) })
        .collect();
    println!("votable roots, in the order they are looked for: {}", roots.join(", "));
    match votable_root() {
        Some(root) => {
            println!("votable root in use: {}", root.display());
            for dir in subdirs(&root) {
                let name = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string());
                let vote = match Node::read(&dir) {
                    Some(_) => format!("a vote, made at rank {}", rank(&name)),
                    None => format!("not a vote: it answers no {ACTIVE} or no {VALUE}"),
                };
                println!(
                    "  {name}: {ACTIVE} {}, {VALUE} {}, {STATUS} {} — {vote}",
                    or_dash(number::<u64>(&dir.join(ACTIVE))),
                    or_dash(number::<u64>(&dir.join(VALUE))),
                    or_dash(word(&dir.join(STATUS)))
                );
            }
        }
        None => println!("no votable root is there, so no vote can be read here; the raise mounts {DEBUGFS_DEVICE} at {DEBUGFS} first"),
    }
    let kept = kept(Path::new(LEDGER));
    if !kept.is_empty() {
        println!(
            "votes this program made, to be put back by --release: {}",
            kept.iter().map(|kept| kept.path.display().to_string()).collect::<Vec<_>>().join(", ")
        );
    }
    match supplies() {
        Ok(list) => {
            for supply in list {
                println!("{}", supply.said());
            }
        }
        Err(e) => println!("the power supply class cannot be read: {e:#}"),
    }
    Ok(())
}

/// Run one step of the raise, saying what it did as it does it: on the console,
/// and in the kernel's log, which is what a run that ends in a reset leaves
/// behind.
fn step<T: std::fmt::Display>(name: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    match work() {
        Ok(done) => {
            println!("{name}: {done}");
            let _ = skyward_sys::kmsg(&format!("charging: {name}: {done}"));
            Ok(done)
        }
        Err(e) => {
            println!("{name}: FAILED: {e:#}");
            let _ = skyward_sys::kmsg(&format!("charging: {name}: FAILED: {e:#}"));
            Err(e)
        }
    }
}

/// What the supplies read now: the battery's own, and the one the port is
/// behind, which is the supply whose limit is raised.
fn look() -> String {
    let list = match supplies() {
        Ok(list) => list,
        Err(e) => return format!("the power supply class cannot be read: {e:#}"),
    };
    let mut said = Vec::new();
    match list.iter().find(|supply| supply.is_the_battery()) {
        Some(battery) => said.push(format!(
            "battery: status {}, capacity {}%, current_now {} µA{}",
            battery.status.as_deref().unwrap_or("-"),
            or_dash(battery.capacity),
            or_dash(battery.current_now),
            match battery.current_now {
                Some(now) if now > 0 => " (positive: the battery takes current in)",
                Some(now) if now < 0 => " (negative: the battery gives current out)",
                _ => "",
            }
        )),
        None => said.push("battery: the class holds none".to_string()),
    }
    match list.iter().find(|supply| supply.is_the_port()) {
        Some(port) => said.push(format!(
            "usb: online {}, type {}, current_now {} µA, {LIMIT} {} µA",
            port.online.as_deref().unwrap_or("-"),
            port.kind.as_deref().unwrap_or("-"),
            or_dash(port.current_now),
            or_dash(port.input_current_limit)
        )),
        None => said.push("usb: the class holds no port".to_string()),
    }
    said.join("\n")
}

/// Every supply the kernel's class folder holds, read as they are now.
fn supplies() -> Result<Vec<Supply>> {
    supplies_under(Path::new(POWER_SUPPLY))
}

/// Every supply kept under `root`, in the order of their names.
fn supplies_under(root: &Path) -> Result<Vec<Supply>> {
    let entries = std::fs::read_dir(root).with_context(|| format!("read {}", root.display()))?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    Ok(dirs.iter().map(|dir| Supply::read(dir)).collect())
}

/// What the port's supply says its limit is, in µA.
fn port_limit() -> Option<u64> {
    port_limit_under(Path::new(POWER_SUPPLY))
}

/// What the port's supply under `root` says its limit is, in µA.
fn port_limit_under(root: &Path) -> Option<u64> {
    supplies_under(root).ok()?.into_iter().find(|supply| supply.is_the_port())?.input_current_limit
}

/// Every `input_current_limit` under `root`, in the root's own folders and down
/// to `depth` folders below it, each folder once: a supply's folder shows both
/// in the class folder and where its driver keeps it, and the class folder's
/// entries are links into those.
fn limits(root: &Path, depth: usize) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for path in entries.flatten().map(|entry| entry.path()) {
            // A phone's own tree is full of links, some of them back to folders
            // already walked: the folder behind each is walked once.
            let behind = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(behind) {
                continue;
            }
            let limit = path.join(LIMIT);
            if limit.is_file() {
                found.push(limit);
            }
            if depth > 0 && path.is_dir() {
                walk(&path, depth - 1, found, seen);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, depth, &mut found, &mut HashSet::new());
    found.sort();
    found
}

/// Write `want` into one limit file, saying what it held and what the kernel
/// took. A write the driver takes is read back: the driver may settle on another
/// value, and what it settled on is what the charger takes.
fn raise_at(path: &Path, want: u64) -> Tried {
    let before = number(path);
    let after = match written(path, &want.to_string()) {
        Ok(()) => match number(path) {
            Some(read) => Ok(read),
            None => Err("nothing read back".to_string()),
        },
        Err(e) => Err(why(&e)),
    };
    Tried { path: path.to_path_buf(), before, after }
}

/// What the driver took of the files written, where it took any. A file that
/// reads back the value it held before took nothing, whatever its write
/// returned: a driver that will not have the value may still say it wrote it,
/// and that file is one the next way has to make up for. This phone's `usb`
/// supply is one of those: it takes the write and reads back zero.
fn took(tried: &[Tried], want: u64) -> Option<u64> {
    tried.iter().find_map(|t| match t.after {
        Ok(read) if read == want => Some(read),
        Ok(read) if read > 0 && Some(read) != t.before => Some(read),
        _ => None,
    })
}

/// The folders the platform's own votes are kept in, in the order they are
/// looked for.
fn votable_roots() -> Vec<PathBuf> {
    roots_under(Path::new(DEBUGFS))
}

/// The folders `base` keeps the platform's own votes in, in the order they are
/// looked for.
fn roots_under(base: &Path) -> Vec<PathBuf> {
    VOTABLES.iter().map(|name| base.join(name)).collect()
}

/// The folder the votes are read and made in: the first of [`votable_roots`]
/// that is there.
fn votable_root() -> Option<PathBuf> {
    votable_roots().into_iter().find(|root| root.is_dir())
}

/// One vote of the platform's own: the folder it is kept in, and the three
/// files that make it one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    path: PathBuf,
    name: String,
    /// `force_active` and `force_val` as they read before anything was written.
    active: Option<u64>,
    value: Option<u64>,
    status: Option<String>,
}

impl Node {
    /// Read the vote kept in `dir`, where it is one: a folder that answers both
    /// `force_active` and `force_val` is one the current is voted in, and
    /// nothing else about its name is known beforehand.
    fn read(dir: &Path) -> Option<Node> {
        let active = dir.join(ACTIVE);
        let value = dir.join(VALUE);
        if !active.exists() || !value.exists() {
            return None;
        }
        Some(Node {
            path: dir.to_path_buf(),
            name: dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string()),
            active: number(&active),
            value: number(&value),
            status: word(&dir.join(STATUS)),
        })
    }
}

/// Every folder under `root`, in the order of their names.
fn subdirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    dirs.sort();
    dirs
}

/// The votes under `root`, in the order they are made: the port this phone is
/// plugged into gives 5 V, so the current taken from that is voted in first,
/// and a folder is found by what its name says rather than by a list of names
/// that would be this platform's alone.
fn votes(root: &Path) -> Vec<Node> {
    let mut votes: Vec<Node> = subdirs(root).iter().filter_map(|dir| Node::read(dir)).collect();
    votes.sort_by(|a, b| (rank(&a.name), &a.name).cmp(&(rank(&b.name), &b.name)));
    votes
}

/// How a vote ranks among the folder's, low being tried first.
fn rank(name: &str) -> u8 {
    let name = name.to_ascii_lowercase();
    let says = |word: &str| name.contains(word);
    if says("buck_5v_ich") {
        0
    } else if says("5v_ich") || says("usb_icl") {
        1
    } else if says("buck_input") {
        2
    } else if says("single_chg_cur") {
        3
    } else if says("5v_in") {
        4
    } else if says("ich") || says("icl") || says("cur") {
        5
    } else {
        6
    }
}

/// What a vote is made against: the supplies its currents are read from, the
/// file the values it overwrites are kept in, and how long it is given to show.
struct Field<'a> {
    gauge: &'a Path,
    ledger: &'a Path,
    /// How long the vote is given to show in the currents.
    settle: Duration,
    /// How long the gauge is watched over where the vote shows a hint of an
    /// effect but no clear one.
    watch: Duration,
}

/// Vote `want` µA through one folder, and say what came of it.
///
/// What settles the vote is not the write, which these folders answer whether
/// they take the value or not: it is the current the supplies carry once the
/// vote has had its time, read against what they carried before it. A vote that
/// moves nothing is taken back, `force_active` and `force_val` to what they
/// held, so that the next one is made over the folder as it was found.
fn vote(node: &Node, want: u64, field: &Field, baseline: Reading) -> Attempt {
    let unit = scale(node.value, port_limit_under(field.gauge));
    let mut attempt = Attempt {
        path: node.path.clone(),
        name: node.name.clone(),
        wrote: unit.of(want),
        unit: unit.said(),
        active_after: node.active,
        value_after: node.value,
        status: node.status.clone(),
        before: baseline,
        after: baseline,
        held: false,
        why: String::new(),
    };
    // A vote already in force at this value is one nothing here has to make:
    // the second raise of a boot finds the first one's, and taking it back and
    // making it again would only lose the current it holds.
    if node.active == Some(1) && node.value == Some(unit.of(want)) {
        attempt.after = sample(field.gauge, field.settle, SAMPLES);
        attempt.held = true;
        attempt.why = "the vote was in force at this value already, so it was left as it was".to_string();
        return attempt;
    }
    // What the vote is about to overwrite is kept before it is overwritten: a
    // release of another run puts back what this found.
    if let Err(e) = keep(field.ledger, node) {
        attempt.why = format!("the value it would overwrite could not be kept: {e:#}");
        return attempt;
    }
    if let Err(e) = written(&node.path.join(ACTIVE), "1") {
        attempt.why = format!("write 1 to {ACTIVE}: {}", why(&e));
        return attempt;
    }
    if let Err(e) = written(&node.path.join(VALUE), &attempt.wrote.to_string()) {
        attempt.why = format!("write {} to {VALUE}: {}", attempt.wrote, why(&e));
        attempt.why.push_str(&format!("; {}", roll_back(node)));
        return attempt;
    }
    attempt.active_after = number(&node.path.join(ACTIVE));
    attempt.value_after = number(&node.path.join(VALUE));
    // A folder that takes µA where milliamps were written holds a thousandth of
    // what was asked: the same vote is written again in the unit that took.
    if let Some(read) = port_limit_under(field.gauge)
        && read != want
        && read.saturating_mul(1000) == want
    {
        let other = unit.other();
        attempt.wrote = other.of(want);
        attempt.unit = other.said();
        if let Err(e) = written(&node.path.join(VALUE), &attempt.wrote.to_string()) {
            attempt.why = format!("write {} to {VALUE}: {}", attempt.wrote, why(&e));
            attempt.why.push_str(&format!("; {}", roll_back(node)));
            return attempt;
        }
        attempt.value_after = number(&node.path.join(VALUE));
    }
    attempt.after = sample(field.gauge, field.settle, SAMPLES);
    if let Some(why) = moved(baseline, attempt.after) {
        attempt.held = true;
        attempt.why = why.to_string();
        return attempt;
    }
    // A vote that moved a current but not by enough is one the gauge's own
    // slower count has to settle: a battery's count moves in minutes.
    if hinted(baseline, attempt.after) {
        attempt.after = sample(field.gauge, field.watch, GAUGE_SAMPLES);
        if let Some(why) = moved(baseline, attempt.after) {
            attempt.held = true;
            attempt.why = format!("{why}, over the {GAUGE:?} the gauge was watched");
            return attempt;
        }
    }
    attempt.why = format!("nothing moved, and {}", roll_back(node));
    attempt
}

/// Take a vote back: the two files to what they held before, since a vote left
/// on is one that holds whatever else asks.
fn roll_back(node: &Node) -> String {
    let mut said = Vec::new();
    for (file, was) in [(ACTIVE, node.active), (VALUE, node.value)] {
        let path = node.path.join(file);
        let text = was.map(|was| was.to_string()).unwrap_or_else(|| "0".to_string());
        match written(&path, &text) {
            Ok(()) => said.push(format!("{file} back to {text}")),
            Err(e) => said.push(format!("{file} NOT back to {text}: {}", why(&e))),
        }
    }
    said.join(", ")
}

/// Whether the currents moved enough for a vote to be called one that took, and
/// the reason it is: the port's current larger, or the gauge risen rather than
/// fallen.
///
/// The battery's own `current_now` is not one of the two. It turns its sign from
/// one reading of the same file to the next on this phone — `+486500` and
/// `-243000` in one stretch, with nothing done to the port between them — so a
/// battery current that reads smaller, or one that has turned from out to in, is
/// as often the gauge's own arithmetic as a vote's effect, and a margin on it
/// calls votes taken that moved nothing. It is read and said beside the two that
/// count, and nothing is called taken by it.
fn moved(before: Reading, after: Reading) -> Option<&'static str> {
    if let (Some(was), Some(now)) = (before.port, after.port)
        && now.saturating_sub(was) >= MARGIN
    {
        return Some("the port takes more current in");
    }
    match (before.capacity, after.capacity) {
        (Some(was), Some(now)) if now > was => Some("the gauge rose"),
        _ => None,
    }
}

/// Whether a vote showed any sign of an effect at all, which is what earns it
/// the gauge's own longer watch: the port's current larger. The battery's
/// `current_now` is left out of it for the reason [`moved`] gives, and the
/// gauge's own count is what that watch is for.
fn hinted(before: Reading, after: Reading) -> bool {
    match (before.port, after.port) {
        (Some(was), Some(now)) => now > was,
        _ => false,
    }
}

/// What the two currents did either side of a vote, as one line.
fn moved_said(before: Reading, after: Reading) -> String {
    format!(
        "battery current_now {} -> {} µA, capacity {} -> {}, usb current_now {} -> {} µA",
        or_dash(before.battery),
        or_dash(after.battery),
        or_dash(before.capacity),
        or_dash(after.capacity),
        or_dash(before.port),
        or_dash(after.port)
    )
}

/// Read the supplies under `root` `n` times across `span`, the first at once and
/// the last at the end, and say what they carried on average: the currents of
/// this phone swing while nothing at all is done to them, and one reading of one
/// is not one to call a vote by.
fn sample(root: &Path, span: Duration, n: usize) -> Reading {
    let n = n.max(1);
    let step = span.checked_div((n - 1).max(1) as u32).unwrap_or(Duration::ZERO);
    let (mut battery, mut battery_n) = (0i64, 0i64);
    let (mut port, mut port_n) = (0i64, 0i64);
    let mut capacity = None;
    for i in 0..n {
        if i > 0 {
            std::thread::sleep(step);
        }
        let read = Reading::read(root);
        if let Some(now) = read.battery {
            battery += now;
            battery_n += 1;
        }
        if let Some(now) = read.port {
            port += now;
            port_n += 1;
        }
        capacity = read.capacity.or(capacity);
    }
    Reading {
        capacity,
        battery: (battery_n > 0).then(|| battery / battery_n),
        port: (port_n > 0).then(|| port / port_n),
    }
}

/// One vote this program made, and what the files held before it did.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    path: PathBuf,
    active: Option<u64>,
    value: Option<u64>,
}

/// Keep what a vote is about to overwrite, so that a release of another run
/// puts back what was there before it. A folder already kept is left as it was
/// first seen: the first value is the one to put back, whatever later raises
/// wrote over it.
fn keep(at: &Path, node: &Node) -> Result<()> {
    let mut kept = kept(at);
    if kept.iter().any(|kept| kept.path == node.path) {
        return Ok(());
    }
    kept.push(Kept { path: node.path.clone(), active: node.active, value: node.value });
    let text: String = kept
        .iter()
        .map(|kept| {
            format!(
                "{}\t{}\t{}\n",
                kept.active.map(|active| active.to_string()).unwrap_or_else(|| "-".into()),
                kept.value.map(|value| value.to_string()).unwrap_or_else(|| "-".into()),
                kept.path.display()
            )
        })
        .collect();
    if let Some(dir) = at.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(at, text).with_context(|| format!("write {}", at.display()))
}

/// The votes kept in `at`, in the order they were first made.
fn kept(at: &Path) -> Vec<Kept> {
    let Ok(text) = std::fs::read_to_string(at) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let active = parts.next()?;
            let value = parts.next()?;
            let path = parts.next()?;
            let number = |text: &str| text.parse().ok();
            Some(Kept { path: PathBuf::from(path), active: number(active), value: number(value) })
        })
        .collect()
}

/// The error a raise that neither way took leaves behind: every file and every
/// vote, the currents either side of each, and each folder's `status`, which is
/// where a vote the platform is already under shows.
fn refused(want: u64, root: &Path, mounted: &str, tried: &[Tried], attempts: &[Attempt]) -> anyhow::Error {
    let files: Vec<String> = tried.iter().map(Tried::said).collect();
    let votes: Vec<String> = attempts.iter().map(|attempt| format!("  {}: {}", attempt.path.display(), attempt.said())).collect();
    anyhow!(
        "no {LIMIT} took {want} µA and none of the {} votes in {} moved the current ({mounted}).\n\
         the limits: {}\n\
         the votes, in the order they were made:\n{}\n\
         each {STATUS} above is what the platform holds in that vote now, which is where a vote already \
         in force over the port shows; the currents were read over {SETTLE:?} each, and the port's limit \
         reads {} µA",
        attempts.len(),
        root.display(),
        files.join("; "),
        votes.join("\n"),
        or_dash(port_limit())
    )
}

/// Which unit a vote's `force_val` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scale {
    Milli,
    Micro,
}

impl Scale {
    /// The value `force_val` takes for `micros` µA.
    fn of(self, micros: u64) -> u64 {
        match self {
            Scale::Milli => micros / 1000,
            Scale::Micro => micros,
        }
    }

    fn said(self) -> &'static str {
        match self {
            Scale::Milli => "mA",
            Scale::Micro => "µA",
        }
    }

    fn other(self) -> Scale {
        match self {
            Scale::Milli => Scale::Micro,
            Scale::Micro => Scale::Milli,
        }
    }
}

/// The unit the folder takes `force_val` in, as the vote it holds now and the
/// port's limit tell: they are the same current, so one being a thousand times
/// the other says which is in what. A folder that holds nothing to compare — a
/// vote of 0, or no port — is taken as milliamps, which is what this phone's own
/// init writes.
fn scale(voted: Option<u64>, limit: Option<u64>) -> Scale {
    match (voted, limit) {
        (Some(voted), Some(limit)) if voted > 0 && limit > 0 => {
            if voted.saturating_mul(1000) == limit {
                Scale::Milli
            } else if voted == limit {
                Scale::Micro
            } else {
                Scale::Milli
            }
        }
        _ => Scale::Milli,
    }
}

/// Mount the kernel's debug filesystem, which a recovery leaves unmounted, so
/// the platform's own votes can be read and made, and say how it went. It is
/// idempotent: one already mounted is found and left as it is.
fn mount_debugfs() -> String {
    let at = Path::new(DEBUGFS);
    if skyward_block::mount::is_mount_point(at).unwrap_or(false) || votable_root().is_some() {
        return format!("{DEBUGFS} is mounted already");
    }
    if let Err(e) = std::fs::create_dir_all(at) {
        return format!("{DEBUGFS} was not made for {DEBUGFS_DEVICE} ({e})");
    }
    match skyward_block::mount::mount(Path::new(DEBUGFS_DEVICE), at, DEBUGFS_DEVICE, &[]) {
        Ok(()) => format!("mounted {DEBUGFS_DEVICE} at {DEBUGFS}"),
        Err(e) => format!("{DEBUGFS} was not mounted ({e:#})"),
    }
}

/// Write `text` into a file that is already there, as the kernel's own files
/// are. None of them is made here: one a driver has taken away is one this has
/// nothing to say to, and a write that made it would be a file in sysfs that
/// answers nothing. The file is cut to what is written, which a kernel's own
/// files take and a folder's own would otherwise keep a tail of the value it
/// held: a vote of 900 read back over one of 0 is a vote of 900 with a 0 behind
/// it.
fn written(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).truncate(true).open(path)?;
    file.write_all(format!("{text}\n").as_bytes())
}

/// The word a file holds, trimmed, where it can be read at all.
fn word(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

/// The number a file holds, where it can be read and is one.
fn number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    word(path).and_then(|word| word.parse().ok())
}

/// `said` as it is, or a dash where there is none to say.
fn or_dash<T: std::fmt::Display>(said: Option<T>) -> String {
    said.map(|said| said.to_string()).unwrap_or_else(|| "-".into())
}

/// The names of the errno values these files give, as the kernel numbers them.
/// Anything else is said by its number.
const ERRNOS: [(i32, &str); 11] = [
    (1, "EPERM"),
    (2, "ENOENT"),
    (5, "EIO"),
    (13, "EACCES"),
    (16, "EBUSY"),
    (19, "ENODEV"),
    (22, "EINVAL"),
    (28, "ENOSPC"),
    (30, "EROFS"),
    (38, "ENOSYS"),
    (95, "EOPNOTSUPP"),
];

/// Why a write failed, as the errno the kernel gave, named where it is one these
/// files are known to answer with.
fn why(e: &std::io::Error) -> String {
    let Some(number) = e.raw_os_error() else { return e.to_string() };
    match ERRNOS.iter().find(|(errno, _)| *errno == number) {
        Some((_, name)) => format!("{name} ({number})"),
        None => format!("errno {number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree as a driver's own folder is: the limit a few folders down, and
    /// one in the folder itself.
    fn tree() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for path in ["usb/input_current_limit", "soc/4000.charger/input_current_limit", "soc/4000.charger/temp"] {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "100000\n").unwrap();
        }
        root
    }

    /// A folder of votes as the platform's own is: each with its three files.
    fn votes_tree(names: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for name in names {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, value) in [(ACTIVE, "0\n"), (VALUE, "0\n"), (STATUS, "0\n")] {
                std::fs::write(dir.join(file), value).unwrap();
            }
        }
        root
    }

    /// The supplies a vote is judged by, as this phone's read.
    fn gauge(battery: &str, port: &str, capacity: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (dir, kind, files) in [
            ("battery", "Battery\n", [("current_now", battery), ("capacity", capacity)]),
            ("usb", "USB\n", [("current_now", port), ("capacity", "0")]),
        ] {
            let at = root.path().join(dir);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("type"), kind).unwrap();
            for (file, value) in files {
                std::fs::write(at.join(file), format!("{value}\n")).unwrap();
            }
        }
        root
    }

    #[test]
    fn a_limit_is_looked_for_in_the_root_and_the_folders_below_it() {
        let root = tree();
        let at = root.path();
        let found: Vec<String> = limits(at, 0).iter().map(|p| p.strip_prefix(at).unwrap().display().to_string()).collect();
        assert_eq!(found, ["usb/input_current_limit"], "the root's own folders alone");
        let found: Vec<String> = limits(at, 7).iter().map(|p| p.strip_prefix(at).unwrap().display().to_string()).collect();
        assert_eq!(found, ["soc/4000.charger/input_current_limit", "usb/input_current_limit"], "the folders below too, in order");
        assert!(limits(&at.join("nothing"), 7).is_empty(), "a folder that is not there holds no limit");
    }

    #[test]
    fn a_write_is_read_back_as_the_value_the_driver_settled_on() {
        let root = tree();
        let path = root.path().join("usb/input_current_limit");
        let tried = raise_at(&path, 900_000);
        assert_eq!(tried.before, Some(100_000));
        assert_eq!(tried.after, Ok(900_000));
        assert_eq!(took(std::slice::from_ref(&tried), 900_000), Some(900_000), "what the driver took is what it settled on");
        assert_eq!(tried.said(), format!("{}: 100000 -> 900000 µA", path.display()));
        let kept = Tried { path: path.clone(), before: Some(100_000), after: Ok(100_000) };
        assert_eq!(took(std::slice::from_ref(&kept), 900_000), None, "a file that reads back what it held took nothing");
        let settled = Tried { path: path.clone(), before: Some(100_000), after: Ok(300_000) };
        assert_eq!(took(std::slice::from_ref(&settled), 900_000), Some(300_000), "a driver that settled on less took that much");
        let missing = raise_at(&root.path().join("gone"), 1);
        assert_eq!(missing.before, None);
        assert_eq!(missing.after, Err("ENOENT (2)".to_string()), "a file that is not there takes nothing, and none is made");
        assert!(!root.path().join("gone").exists(), "the write makes no file in the tree it reads");
        assert_eq!(took(&[missing], 1), None);
    }

    #[test]
    fn a_refused_write_is_said_by_its_errno() {
        assert_eq!(why(&std::io::Error::from_raw_os_error(22)), "EINVAL (22)");
        assert_eq!(why(&std::io::Error::from_raw_os_error(4242)), "errno 4242", "one these files are not known to answer with");
    }

    #[test]
    fn the_folder_is_taken_as_milliamps_unless_its_own_values_say_otherwise() {
        assert_eq!(scale(Some(500), Some(500_000)), Scale::Milli, "the init's own vote of 500 for a port of 500 mA");
        assert_eq!(scale(Some(500_000), Some(500_000)), Scale::Micro, "a vote and a limit that are the same current");
        assert_eq!(scale(Some(0), Some(100_000)), Scale::Milli, "a vote of nothing to compare with");
        assert_eq!(scale(None, None), Scale::Milli, "no folder read at all");
        assert_eq!(scale(Some(100), Some(900_000)), Scale::Milli, "values that are neither, as the init's scale has them");
        assert_eq!(Scale::Milli.of(900_000), 900);
        assert_eq!(Scale::Micro.of(900_000), 900_000);
        assert_eq!(Scale::Milli.other(), Scale::Micro);
        assert_eq!((Scale::Milli.said(), Scale::Micro.said()), ("mA", "µA"));
    }

    #[test]
    fn the_votes_are_looked_for_in_the_business_folder_before_the_pmic_one() {
        let base = tempfile::tempdir().unwrap();
        let roots = roots_under(base.path());
        assert_eq!(
            roots.iter().map(|root| root.strip_prefix(base.path()).unwrap().display().to_string()).collect::<Vec<_>>(),
            ["business-votable", "pmic-votable"],
            "the folder this phone's platform keeps them in first"
        );
        assert!(!roots.iter().any(|root| root.is_dir()), "neither is there in a folder that holds nothing");
    }

    #[test]
    fn a_vote_is_a_folder_that_answers_both_of_its_files() {
        let root = votes_tree(&["buck_input", "buck_5v_ich", "buck_9v_in"]);
        let half = root.path().join("input_voltage");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join(ACTIVE), "0\n").unwrap();
        assert!(Node::read(&half).is_none(), "a folder with no {VALUE} is not one the current is voted in");
        let found: Vec<String> = votes(root.path()).iter().map(|node| node.name.clone()).collect();
        assert_eq!(found, ["buck_5v_ich", "buck_input", "buck_9v_in"], "in the order their names put them");
        assert!(votes(&root.path().join("nothing")).is_empty(), "a folder that is not there holds no vote");
    }

    #[test]
    fn the_folders_are_voted_in_the_order_their_names_put_them() {
        let ranks = [
            ("buck_5v_ich", 0),
            ("5v_ich", 1),
            ("usb_icl", 1),
            ("buck_input", 2),
            ("single_chg_cur", 3),
            ("buck_5v_in", 4),
            ("BUCK_9V_IN_ICH", 5),
            ("input_voltage", 6),
        ];
        for (name, rank) in ranks {
            assert_eq!(self::rank(name), rank, "{name}");
        }
        assert_eq!(rank("BUSINESS_5V_ICH"), 1, "the names are read whatever case they are written in");
    }

    #[test]
    fn a_vote_that_moves_nothing_is_taken_back() {
        let votes = votes_tree(&["buck_5v_ich"]);
        let dir = votes.path().join("buck_5v_ich");
        std::fs::write(dir.join(VALUE), "0\n").unwrap();
        let gauge = gauge("-152000", "294000", "47");
        let ledger = votes.path().join("ledger");
        let field = Field { gauge: gauge.path(), ledger: &ledger, settle: Duration::ZERO, watch: Duration::ZERO };
        let node = Node::read(&dir).unwrap();
        let baseline = Reading::read(gauge.path());
        let attempt = vote(&node, 900_000, &field, baseline);
        assert!(!attempt.held, "{}", attempt.said());
        assert_eq!(attempt.wrote, 900, "in milliamps, which is what a folder with nothing to compare takes");
        assert_eq!(attempt.active_after, Some(1), "what came back after the write");
        assert_eq!(attempt.value_after, Some(900));
        assert_eq!(number::<u64>(&dir.join(ACTIVE)), Some(0), "the vote is taken back, so the next is made over the folder as it was found");
        assert_eq!(number::<u64>(&dir.join(VALUE)), Some(0));
        assert_eq!(kept(&ledger), [Kept { path: dir.clone(), active: Some(0), value: Some(0) }], "and what it overwrote is kept for the release");
        assert!(attempt.said().contains("nothing moved"), "{}", attempt.said());
    }

    #[test]
    fn a_vote_that_moves_the_port_is_left_on() {
        let votes = votes_tree(&["buck_5v_ich"]);
        let dir = votes.path().join("buck_5v_ich");
        let gauge = gauge("61000", "780000", "47");
        let ledger = votes.path().join("ledger");
        let field = Field { gauge: gauge.path(), ledger: &ledger, settle: Duration::ZERO, watch: Duration::ZERO };
        let node = Node::read(&dir).unwrap();
        let baseline = Reading { capacity: Some(47), battery: Some(-152_000), port: Some(294_000) };
        let attempt = vote(&node, 900_000, &field, baseline);
        assert!(attempt.held, "{}", attempt.said());
        assert_eq!(attempt.why, "the port takes more current in");
        assert_eq!(number::<u64>(&dir.join(ACTIVE)), Some(1), "the vote is left on");
        assert_eq!(number::<u64>(&dir.join(VALUE)), Some(900));
    }

    #[test]
    fn a_vote_already_in_force_at_this_value_is_not_made_again() {
        let votes = votes_tree(&["buck_5v_ich"]);
        let dir = votes.path().join("buck_5v_ich");
        std::fs::write(dir.join(ACTIVE), "1\n").unwrap();
        std::fs::write(dir.join(VALUE), "900\n").unwrap();
        let gauge = gauge("-152000", "294000", "47");
        let ledger = votes.path().join("ledger");
        let field = Field { gauge: gauge.path(), ledger: &ledger, settle: Duration::ZERO, watch: Duration::ZERO };
        let node = Node::read(&dir).unwrap();
        let attempt = vote(&node, 900_000, &field, Reading::read(gauge.path()));
        assert!(attempt.held, "{}", attempt.said());
        assert_eq!(number::<u64>(&dir.join(ACTIVE)), Some(1), "the vote the first raise made is left as it was");
        assert_eq!(number::<u64>(&dir.join(VALUE)), Some(900));
        assert!(kept(&ledger).is_empty(), "a vote this did not make is not one to take back");
    }

    #[test]
    fn every_vote_made_is_kept_once_and_put_back_by_the_release() {
        let votes = votes_tree(&["buck_5v_ich", "buck_input"]);
        let ledger = votes.path().join("ledger");
        let first = Node::read(&votes.path().join("buck_5v_ich")).unwrap();
        let second = Node::read(&votes.path().join("buck_input")).unwrap();
        keep(&ledger, &first).unwrap();
        keep(&ledger, &second).unwrap();
        keep(&ledger, &first).unwrap();
        assert_eq!(kept(&ledger).len(), 2, "a folder is kept once, whatever raises write over it again");
        for node in [&first, &second] {
            std::fs::write(node.path.join(ACTIVE), "1\n").unwrap();
            std::fs::write(node.path.join(VALUE), "900\n").unwrap();
        }
        let said = release_at(&ledger, "debugfs is mounted already").unwrap();
        for node in [&first, &second] {
            assert_eq!(number::<u64>(&node.path.join(ACTIVE)), Some(0), "every vote is taken back, not the last alone: {said}");
            assert_eq!(number::<u64>(&node.path.join(VALUE)), Some(0));
        }
        assert!(said.starts_with("debugfs is mounted already; 2 vote(s) taken back"), "{said}");
        assert!(kept(&ledger).is_empty(), "and the ledger is taken away with them");
        assert!(release_at(&ledger, "mounted").is_err(), "a release with nothing kept says so");
    }

    #[test]
    fn what_moved_is_read_off_the_port_and_the_gauge() {
        let quiet = Reading { capacity: Some(47), battery: Some(-152_000), port: Some(294_000) };
        assert_eq!(moved(quiet, quiet), None, "a vote nothing moved is not one that took");
        let port = Reading { port: Some(780_000), ..quiet };
        assert_eq!(moved(quiet, port), Some("the port takes more current in"));
        let gauge = Reading { capacity: Some(48), ..quiet };
        assert_eq!(moved(quiet, gauge), Some("the gauge rose"));
        let small = Reading { port: Some(310_000), ..quiet };
        assert_eq!(moved(quiet, small), None, "a rise under the margin is one this phone's own programs make");
        // The battery's own current_now is read and said beside the two, and is
        // never what calls a vote taken: on this phone it turns its sign from
        // one reading of the same file to the next.
        for battery in [61_000, -120_000, 486_500, -243_000] {
            let read = Reading { battery: Some(battery), ..quiet };
            assert_eq!(moved(quiet, read), None, "a battery current of {battery} µA is not a vote that took");
        }
        assert!(!hinted(quiet, quiet), "nothing at all to watch the gauge over");
        assert!(hinted(quiet, Reading { port: Some(295_000), ..quiet }), "a sign, even one under the margin, earns the longer watch");
        assert!(!hinted(quiet, Reading { battery: Some(61_000), ..quiet }), "and a battery current that turned is no sign of one");
        assert_eq!(
            moved_said(quiet, Reading { port: Some(780_000), ..quiet }),
            "battery current_now -152000 -> -152000 µA, capacity 47 -> 47, usb current_now 294000 -> 780000 µA"
        );
    }

    #[test]
    fn a_supply_is_read_as_it_says_itself() {
        let root = tempfile::tempdir().unwrap();
        let usb = root.path().join("usb");
        std::fs::create_dir_all(&usb).unwrap();
        for (name, value) in [
            ("type", "USB\n"),
            ("online", "1\n"),
            ("status", "Charging\n"),
            ("current_now", "-1234560\n"),
            ("input_current_limit", "900000\n"),
        ] {
            std::fs::write(usb.join(name), value).unwrap();
        }
        let supply = Supply::read(&usb);
        assert_eq!(supply.name, "usb");
        assert_eq!((supply.kind.as_deref(), supply.online.as_deref()), (Some("USB"), Some("1")));
        assert_eq!((supply.current_now, supply.input_current_limit), (Some(-1_234_560), Some(900_000)));
        assert_eq!(supply.capacity, None, "a port has none");
        assert!(supply.is_the_port());
        assert_eq!(supply.said(), "usb: type USB, online 1, status Charging, capacity -, current_now -1234560, input_current_limit 900000");

        let battery = root.path().join("battery");
        std::fs::create_dir_all(&battery).unwrap();
        std::fs::write(battery.join("type"), "Battery\n").unwrap();
        std::fs::write(battery.join("capacity"), "61\n").unwrap();
        let battery = Supply::read(&battery);
        assert_eq!((battery.kind.as_deref(), battery.capacity), (Some("Battery"), Some(61)));
        assert!(battery.is_the_battery());
        assert!(!battery.is_the_port(), "the battery is not where the limit is raised");
        let all = supplies_under(root.path()).unwrap();
        assert_eq!(all.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["battery", "usb"], "in the order of their names");
        assert_eq!(port_limit_under(root.path()), Some(900_000), "the port's own limit is the one the class holds");
    }

    #[test]
    fn a_raise_says_the_way_it_took_and_what_the_kernel_reads_now() {
        let tried = vec![Tried { path: "/sys/class/power_supply/usb/input_current_limit".into(), before: Some(100_000), after: Ok(900_000) }];
        let outcome = Outcome { via: Via::Limit, want: 900_000, read_back: Some(900_000), tried, root: None, voted: None };
        assert_eq!(
            outcome.said(),
            "through input_current_limit, at /sys/class/power_supply/usb/input_current_limit: 100000 -> 900000 µA; the port's limit reads 900000 µA"
        );
        let quiet = Reading { capacity: Some(47), battery: Some(-152_000), port: Some(294_000) };
        let voted = Attempt {
            path: "/sys/kernel/debug/business-votable/buck_5v_ich".into(),
            name: "buck_5v_ich".into(),
            wrote: 900,
            unit: "mA",
            active_after: Some(1),
            value_after: Some(900),
            status: Some("0".into()),
            before: quiet,
            after: Reading { port: Some(780_000), ..quiet },
            held: true,
            why: "the port takes more current in".into(),
        };
        let outcome = Outcome {
            via: Via::Vote,
            want: 900_000,
            read_back: None,
            tried: Vec::new(),
            root: Some("/sys/kernel/debug/business-votable".into()),
            voted: Some(voted.clone()),
        };
        assert_eq!(
            outcome.said(),
            [
                "votable root /sys/kernel/debug/business-votable, voted through buck_5v_ich: wrote force_active 1, force_val 900 mA",
                "read back force_active 1, force_val 900, status 0",
                "battery current_now -152000 -> -152000 µA, capacity 47 -> 47, usb current_now 294000 -> 780000 µA",
                "the port takes more current in; the port's limit reads no supply to read it from",
            ]
            .join("; ")
        );
        let short = Outcome { read_back: Some(300_000), ..outcome };
        assert!(short.said().ends_with("the port's limit reads 300000 µA, not the 900000 µA asked for"), "{}", short.said());
    }

    #[test]
    fn a_raise_to_nothing_is_refused() {
        assert!(raise_input_current(0).is_err());
    }
}
