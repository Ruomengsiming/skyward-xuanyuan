//! Bringing the phone's modem up, and dialing its data call with QMI.
//!
//! A recovery does none of this: the bootloader starts the modem from
//! firmware on a partition the recovery leaves unmounted, the phone's own
//! init is not there to serve the modem its storage, and no program of the
//! recovery's speaks QMI. The transport and framing live in
//! [`skyward_net::qmi`]; this module is what a recovery does around them.
//!
//! Every step says what it did as it does it — the step's name and the
//! values the phone gave — because a run that stops at the fourth step is
//! read against what the first three said, and there is no console on the
//! phone to look at twice.

use std::io;
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use skyward_config::Modem;
use skyward_net::ipa;
use skyward_net::qmi::{self, Client, Endpoint, Socket, service};
use skyward_net::rmnet;

/// Where the kernel keeps the subsystems it starts from firmware.
const REMOTEPROC: &str = "/sys/class/remoteproc";
/// The firmware loader's own switch: the folder it reads images from, ahead of
/// the folders it searches anyway. It is read and left alone — moving it takes
/// the IPA's own firmware out of the search, which resets the whole phone —
/// and written only as the fallback for a modem that will not start.
const LOADER_PATH: &str = "/sys/module/firmware_class/parameters/path";
/// A folder this run builds that holds both sets of images the loader may be
/// asked for later: the modem's own (`modem.mdt`, `modem.b*`, read from
/// `modemfirmware_a`) and the IPA's (`ipa_fws.*`, read from `modem_a`).
///
/// The loader's switch can only name one folder, and the two sets live on two
/// partitions, so neither partition's folder will do for both. The switch used
/// to be left naming `/odm/firmware/o8` — which holds neither — and put back
/// there once the modem ran. That is what turned a modem crash into a phone
/// reset: the modem asserts (its own `rtsar_framework` license check), the
/// kernel's remoteproc recovery asks the loader for `modem.mdt` again, the
/// switch points at a folder without it, `request_firmware` answers -2, and
/// `qcom_check_ssr_status` panics: `Panicking, remoteproc 4080000.remoteproc-mss
/// failed to recover!`. With the switch left on a folder that holds both, the
/// same crash makes the modem restart instead of taking the phone down.
const STAGED_FIRMWARE: &str = "/tmp/skyward-fw";
/// Where the phone's own table mounts the modem partition, which is where the
/// subsystems that are not the modem's are read from: `ipa_fws.mdt` and the
/// DSPs' images are there, and the recovery's own init has mounted it before
/// this run.
const VENDOR_FIRMWARE: &str = "/vendor/firmware_mnt";
/// The folder the recovery's ueventd searches the loader's images in, which on
/// this phone is a link into [`VENDOR_FIRMWARE`]'s image folder.
const VENDOR_LINK: &str = "/vendor/firmware";
/// The image the IPA driver asks the firmware loader for. Without it the driver
/// never starts its MHI, no `rmnet_ipa0` is made, and a data call has nothing
/// to ride on.
const IPA_FIRMWARE: &str = "ipa_fws.mdt";
/// Where the kernel keeps the readings of its own drivers, and the name it is
/// mounted by. A recovery mounts neither, so the folder the driver's counters
/// live in is not there until this run mounts it.
const DEBUGFS: &str = "/sys/kernel/debug";
const DEBUGFS_DEVICE: &str = "debugfs";

/// How long a QMI reply takes to arrive before the service is called absent.
const REPLY: Duration = Duration::from_secs(5);
/// Starting a data call waits for the modem's own attach work, which takes
/// tens of seconds while it is doing it.
const CALL: Duration = Duration::from_secs(45);
/// How long the modem's services have to register after the subsystem
/// reports itself running: they come up seconds after the firmware is in.
const SERVICES: Duration = Duration::from_secs(30);
/// How long the subsystem has to report `running` once it is told to start.
const STARTING: Duration = Duration::from_secs(20);
/// How long the modem has to register with the network and attach its packet
/// domain once its card is read. Nothing may be asked of it before that: a
/// data call started ahead of the attach is what the modem's own firmware
/// asserts on (`nr5g_rrc_llc.c`, the early bearer update timer), and this
/// kernel's remoteproc recovery is disabled, so that one assert resets the
/// whole phone. The wait runs out into a failure rather than into a call.
const REGISTERING: Duration = Duration::from_secs(75);
/// How often that wait asks the serving system again: the modem re-registers
/// as its own work finishes, and asking four times a second says nothing new.
const REGISTERING_POLL: Duration = Duration::from_secs(2);
/// How many times the modem may restart itself under that wait before the
/// wait is believed to be hopeless: each restart starts the budget again, and
/// a modem that restarts for ever would otherwise be waited for for ever.
const SSR_RESTARTS: u32 = 3;
/// How long a card the modem has just been given has to come out of
/// `initializing`, and how often it is asked.
///
/// `initializing` is the state a card is in while the modem is still doing
/// its own card work, which on a cold start takes tens of seconds: the first
/// run of this step made one look and read that as the card's answer.
const SIM_READY: Duration = Duration::from_secs(90);
const SIM_POLL: Duration = Duration::from_secs(2);
/// How often each of those waits looks again.
const POLL: Duration = Duration::from_millis(250);

/// How long the link the data path hangs under has to appear once the modem
/// is running, and how often that wait looks: the driver's probe runs inside
/// a second or two of being told the modem is there, and the wait is long
/// enough to cover a slow one and no longer.
const IPA_LINK: Duration = Duration::from_secs(20);
const IPA_LINK_POLL: Duration = Duration::from_secs(2);
/// How long each of the three ways tried after that wait gets before the next
/// is tried.
const IPA_TRIGGER: Duration = Duration::from_secs(5);
/// The module whose own start-up registers the IPA's rmnet link with the
/// modem. That start-up is not a service: it runs when the module is loaded
/// and never again, which is why loading it after the modem is up is the
/// whole of what makes the link appear.
const RMNET_CTL: &str = "rmnet_ctl";
/// The names the IPA driver itself goes by as a module: this phone's kernel
/// keeps its IPA in `ipam`, and `ipa` is the name the driver upstream has.
const IPA_DRIVER: [&str; 2] = ["ipam", "ipa"];
/// Whether the IPA driver is taken out and put back to run its probe a second
/// time. Off, and it stays off: on this phone's kernel the Wi-Fi chain's own
/// drivers hold the IPA driver, so the unload walks into them, and taking
/// `qca_cld3_peach_v2` out is a crashed subsystem, `subsys-restart` and a whole
/// phone reset — which is what the first run of this step did.
const IPA_REPROBE: bool = false;
/// The names no unload of this run may ever take out of the kernel: the Wi-Fi
/// chain's own modules, whatever else holds them. Matched as part of a module's
/// name, since the chain's names carry the chip and the build in them.
const NEVER_UNLOAD: [&str; 4] = ["cnss", "wlan", "qca_cld", "peach"];

/// Whether a module is one no unload of this run may take out of the kernel.
fn never_unload(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    NEVER_UNLOAD.iter().any(|mark| lower.contains(mark))
}

/// Take a module out of the kernel, unless it is one this run must never take
/// out: the Wi-Fi chain's own are refused here, so that no walk of the kernel's
/// holders can reach one of them, whatever it was walking for.
fn unload(name: &str) -> Result<()> {
    ensure!(
        !never_unload(name),
        "{name} is a module this run never takes out, since a name with {} in it is the Wi-Fi chain's own, \
         and taking one of those out is a crashed subsystem and a whole phone reset",
        NEVER_UNLOAD.join(" or ")
    );
    skyward_modules::rmmod(name)
}
/// Where the driver's own control nodes are: the folder a driver built into
/// the kernel would be asked to look at the modem again from, where it holds
/// anything that can be asked.
const IPA_DEBUG: &str = "/sys/kernel/debug/ipa";
/// Where the kernel keeps the platform drivers and the devices they bind to.
const PLATFORM_DRIVERS: &str = "/sys/bus/platform/drivers";
const PLATFORM_DEVICES: &str = "/sys/bus/platform/devices";
/// The IPA driver's own control device, and the byte written to it that asks
/// the driver to start its work.
const IPA_DEVICE: &str = "/dev/ipa";
/// The group ids a program that pings may belong to. A recovery leaves the
/// kernel's own default, `1 0`, which is no range at all: every `ping` is
/// refused with `Permission denied` before a packet is made.
const PING_GROUPS: &str = "/proc/sys/net/ipv4/ping_group_range";
/// The range written there: every group, which is what a system that pings
/// leaves in it.
const PING_RANGE: &str = "0 2147483647";

/// `QMI_ERR_NOT_YET_AVAILABLE`: the service is up and its state is not yet,
/// which a wait goes through instead of reading as a refusal.
const NOT_YET: u16 = 74;
/// `QMI_ERR_DEVICE_NOT_READY`: what a modem still starting answers, and says
/// nothing about the request it answers.
const NOT_READY: u16 = 52;

/// The services the dial looks up: the control service is read as well,
/// since a modem that answers for none of them has no QMI up at all. The two
/// that programme the data path are looked up too, so a run that stops
/// before the call says whether the modem ever registered them.
const ASKED: [u16; 7] = [service::CTL, service::WDS, service::DMS, service::NAS, service::UIM, service::WDA, service::DPM];
/// The services the dial cannot do without.
const NEEDED: [u16; 4] = [service::WDS, service::DMS, service::NAS, service::UIM];

/// The mux the call's data path rides on, in the modem's own numbering: one
/// call, one mux. The data-path bind, the link that carries the call and the
/// IPA registration all name it, and it has to be the same number in all
/// three or the packets are handed to a link that is not there.
const MUX_ID: u16 = 1;
/// The endpoint type an IPA-backed data path is named by, in the bind and in
/// the format the port is opened with.
const ENDPOINT_TYPE: u32 = 4;
/// The endpoint and the two pipes the channel is programmed with, for a
/// driver whose own report answers with nothing.
const ENDPOINT: u32 = 1;
const PIPES: (u32, u32) = (2, 20);
/// The tags the port mapper's open request is made of, as its own service
/// describes them: the control ports, the hardware data ports and the
/// software data ports, each an array behind a one-byte count.
const PORT_CONTROL: u8 = 0x10;
const PORT_HARDWARE: u8 = 0x11;
const PORT_SOFTWARE: u8 = 0x12;
/// The tag a reply would name an opened port in, where the modem names one.
///
/// The port mapper's service description carries no such output TLV at all —
/// its answer is the operation result and nothing else — so a reply that holds
/// this one is worth a whole run. Its absence is not evidence of anything, and
/// is why the shape probe is judged by the format readback instead: an open the
/// modem takes and opens nothing for answers exactly like one it made.
const PORT_ID: u8 = 0x17;
/// The request that takes the port back. Its own description gives it no
/// input: the port it closes is the one the mapper holds for this client.
const CLOSE_PORT: u16 = 0x0021;
/// The two format bitmaps the channel is programmed with, and the most an
/// aggregation carries. They are RMNET's own bitmaps and not counts:
/// `RMNET_IOCTL_SET_EGRESS_DATA_FORMAT` takes the uplink one and
/// `RMNET_IOCTL_SET_INGRESS_DATA_FORMAT` the downlink one.
///
/// The downlink one sets `AGG_DATA` (1 << 5) on purpose. Without it the driver
/// keeps the downlink for itself: it deaggregates in the IPA and hands each
/// packet up behind a 32-byte packet status header it parses first. The header
/// this hardware actually writes is not that one — the first frame of a call
/// was captured leaving eight bytes `01 00 10 07 08 00 0E 00` at the head of
/// the buffer, which the driver read as opcode 1, length 8, and then stepped
/// 32 bytes per iteration until `skb_pull` ran off the end of the linear part
/// and the kernel panicked. With `AGG_DATA` set the driver calls
/// `ipa3_disable_apps_wan_cons_deaggr()`, which turns the status header off and
/// makes the receive handler pass the raw aggregated buffer up; the link this
/// build makes already asks for `RMNET_FLAGS_INGRESS_DEAGGREGATION`, so the
/// deaggregation then happens in rmnet, where it belongs.
const INGRESS_FORMATS: u32 = 0x3e;
const MAX_DATAGRAMS: u32 = 32;
const MAX_SIZE: u32 = 16384;
/// The link the call's packets are carried on. It is made for this run and
/// not shared with the phone's own, which has no name for it yet.
const LINK: &str = "rmnet_skyward";
/// How much of its own settings the call's Get Runtime Settings asks for.
const REQUESTED_SETTINGS: u32 = 0x2310;
/// The metric a default route is given: the bigger the number, the later the
/// kernel takes the route, which keeps a Wi-Fi link's own default ahead of
/// this one while both are up.
const METRIC: u32 = 30000;
/// The IPv4 family number a WDS request names.
const IPV4: u8 = 4;
/// The counters a Get Packet Statistics asks for: every one the service
/// numbers, from tx_packets_ok at bit 0 to rx_packets_dropped at bit 9.
const COUNTERS: u32 = 0x03ff;
/// The file the call's name servers go in where nothing else holds them.
const RESOLV: &str = "/etc/resolv.conf";

/// Run one step of the bring-up, saying what it did as it does it.
fn step<T: std::fmt::Display>(name: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    match work() {
        Ok(done) => {
            told(&format!("{name}: {done}"));
            Ok(done)
        }
        Err(e) => {
            told(&format!("{name}: FAILED: {e:#}"));
            Err(e)
        }
    }
}

/// Say one line of the run: on the console, and in the kernel's log.
///
/// The second copy is what makes a run that ends in a reset readable: `/tmp`
/// is a tmpfs the reset empties, while the kernel's own log of a recovery run
/// survives in the rawdump partition, so the last line there says which step
/// the phone reached before it went. Failing to write that log is not a step
/// failing — the work is done either way — so the line is said and dropped.
fn told(line: &str) {
    println!("{line}");
    let _ = skyward_sys::kmsg(&format!("cellular: {line}"));
    note(line);
}

/// While a session holds the modem, the line it last said is what the pages
/// show under the switch: it is how far a run that has not ended has come, and
/// the reason of one that failed.
///
/// The readings of a reply's own bytes are left out of it: they are a
/// screenful of hex rather than a step, and the line the run's log keeps is
/// where they are read from.
fn note(line: &str) {
    if !RUNNING.load(Ordering::Relaxed) || line.len() > 120 {
        return;
    }
    SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).message = line.to_string();
}

/// Say one line of the run in the kernel's log alone, for the detail a step
/// keeps off the console: a step says one line there, and the readings that
/// line is judged by are pulled back from the log.
fn logged(line: &str) {
    let _ = skyward_sys::kmsg(&format!("cellular: {line}"));
}

/// Bring the modem up and say how far it got, step by step.
///
/// This is what a page's first switch turns on, and all of it is idempotent:
/// a mount already made, a program already running, a subsystem already
/// running and a module already loaded are all found and left as they are.
/// It ends by saying which of the programs that serve the modem its storage
/// are still running, since they outlive this run and the next one has to
/// find them where this one left them.
pub fn probe(modem: &Modem) -> Result<()> {
    let done = bring_up(modem).map(|_| ());
    // Said whether or not the bring-up made it: a modem that came up and a
    // channel that carries nothing is exactly what the counters are read for.
    let stats = ipa_stats("probe").map(|_| ());
    helpers(modem);
    done.and(stats)
}

/// Bring the modem up and dial the data call, saying what the modem answers
/// at each step, and put the call on the network the way the phone's own
/// system does: the data path bound to its mux, an rmnet link under the IPA
/// link, the address the modem gave it, the route through it and the name
/// servers it named.
///
/// `wifi` names the link whose carrier decides who holds the resolver: while
/// a Wi-Fi link is up it owns it, and this call does not take it away.
/// `apn` names the call where the card's own APN is not to be read from the
/// modem; an empty one means the modem's answer for the card is used.
/// `subscription` is which of the phone's cards the call is for: a phone with
/// two cards has two, and the APN follows the one the call is bound to.
/// `pin` is the file the card's PIN is read from, where the card wants one:
/// without it a card that wants its PIN is said as it is and nothing more.
/// `flt_probe` says whether the probe that tries a rule on every pipe a client
/// holds is run once the call is up; without it this run is the one it has
/// always been, and installs only its own rules.
/// `port_probe` says whether the probe that tries a set of candidate shapes of
/// the port mapper's open request is run once the call is up, and closed again
/// after it; without it this run sends the modem exactly what it always has.
///
/// However this ends, it says last what it left running: a run that ends with
/// the modem's storage gone is one the phone resets a few seconds later, and
/// that line is the one a rawdump of the reset is read against.
pub fn dial(
    modem: &Modem,
    wifi: Option<&str>,
    apn: Option<&str>,
    subscription: u32,
    pin: Option<&Path>,
    flt_probe: bool,
    port_probe: bool,
) -> Result<()> {
    let done = dialing(modem, wifi, apn, subscription, pin, flt_probe, port_probe);
    helpers(modem);
    done
}

fn dialing(
    modem: &Modem,
    wifi: Option<&str>,
    apn: Option<&str>,
    subscription: u32,
    pin: Option<&Path>,
    flt_probe: bool,
    port_probe: bool,
) -> Result<()> {
    let held = connect(modem, wifi, apn, subscription, pin, flt_probe, port_probe)?;
    hold(held.services);
    Ok(())
}

/// The client that holds a call, the APN it was dialled on, and the name
/// servers the call was given: the call stays up for as long as this is
/// kept, and goes when it is dropped.
struct Held {
    services: Services,
    apn: String,
    dns: Vec<Ipv4Addr>,
}

/// Everything [`dialing`] does up to the call being up: the modem brought up,
/// the card found, the data path programmed and the call started. What it
/// gives back holds the call, which is what the pages' session keeps until it
/// is asked to stop.
#[allow(clippy::too_many_arguments)]
fn connect(
    modem: &Modem,
    wifi: Option<&str>,
    apn: Option<&str>,
    subscription: u32,
    pin: Option<&Path>,
    flt_probe: bool,
    port_probe: bool,
) -> Result<Held> {
    // The first line of the run, and the one that says which run the lines
    // after it belong to where the phone resets before the last of them.
    told(&format!(
        "dial: subscription {subscription}, apn {}",
        apn.filter(|named| !named.is_empty()).unwrap_or("the card's own")
    ));
    let mut services = bring_up(modem)?;
    // The mode first: a modem left in low power reads no card, so the card's
    // own state is only worth asking for once the modem is awake.
    step("online", || online(&services))?;
    let pin = match pin {
        Some(path) => Some(step("pin", || read_pin(path))?),
        None => None,
    };
    let chosen = step("sim", || sim(&services, subscription, pin.as_ref()))?;
    // The bind follows the card the call actually went on: where `sim` had to
    // take the other slot because the bound card was not up, a bind to the
    // card the call was bound to would put the data path on a card no call
    // rides on.
    step("subscription", || bind(&services, chosen.subscription))?;
    // The gate the whole dial hangs on. A call started before the modem is
    // registered with its packet domain attached is refused by nothing this
    // side can see — the modem's own firmware asserts on it, and this
    // kernel's remoteproc recovery is disabled, so that assert is a panic and
    // a reset of the whole phone. So the call waits for the serving system to
    // say both, and a wait that runs out ends the run: it is never tried
    // anyway.
    step("registration", || registration(&mut services, modem, REGISTERING))?;
    let apn = match apn.filter(|a| !a.is_empty()) {
        Some(named) => named.to_string(),
        // `resolve_apn` answers with the line that says where the name came
        // from ("ctnet, from 0x002c …"); the call is made with the name itself,
        // the same way the session path takes it.
        None => step("apn", || resolve_apn(&services))?
            .split(", from ")
            .next()
            .unwrap_or_default()
            .trim()
            .to_string(),
    };
    // The two services the data path is programmed through are not asked for
    // by anything before the call, and the modem registers them after its
    // firmware is up, so the run waits for them here rather than reading a
    // lookup that ran before they were there.
    step("data-services", || services.register(&[service::WDA, service::DPM], SERVICES))?;
    // What the driver holds before anything is programmed on its channel, so
    // that the reading after the call says whether the programming moved it.
    step("ipa-stats-before", || ipa_stats("before"))?;
    let channel = step("endpoint", endpoint)?;
    // Everything below up to the call is what makes the call work rather than
    // fail: the port it is carried on is opened, its format set, and the mux
    // it rides bound to the endpoint. The bind is sent for every call and
    // never once for the boot: a call that starts without it is refused, and
    // a reconnect that skips it leaves the channel below programming a mux no
    // call bound. Any of them failing ends the run here, before the call.
    step("data-port", || data_port(&services, &channel))?;
    step("format", || data_format(&services, &channel))?;
    step("bind", || bind_mux(&services, &channel))?;
    step("family", || ip_family(&services))?;
    let call = step("call", || start_call(&services, &apn))?;
    let state = step("state", || call_state(&services))?;
    // The probe a run asked for, once the call is up: every candidate shape of
    // the port mapper's open request is tried in turn, so that a call carrying
    // an uplink and no downlink says whether the open it was built on is one
    // the modem read at all. It goes before the rest of the run's programming
    // so that nothing below is counted against a mapper the probe moved, and a
    // probe that cannot run says so and leaves the dial to carry on: it is a
    // reading, and a run whose reading failed still has a call to finish.
    if port_probe && step("port-probe", || probe_port_shapes(&services, &channel)).is_err() {
        told("port-probe: the dial carries on without the probe's answer");
    }
    let settings = step("settings", || runtime_settings(&services))?;
    // The call carries packets whether or not a terminal can make one, so a
    // range that cannot be written is said and does not end the run. It is
    // said before the link is made, so a run that fails below still says
    // whether the terminal reaches anything at all.
    told(&format!("ping: {}", allow_ping()));
    step("link", || link(channel.link, settings.mtu))?;
    step("address", || address(&settings))?;
    step("ipa", || programme(channel.link))?;
    step("route", || route(&settings))?;
    // The probe a run asked for, where it asked for one: every client that
    // holds a pipe is tried in turn, now that the call is up and before this
    // run's own rules go in, so that what the rules below are counted against
    // is the table as the probe left it — which is the table as it was found,
    // where the probe took its own rules back out. A probe that cannot run
    // says so and leaves the dial to carry on: it is a reading, and a run
    // whose reading failed still has a call to finish.
    if flt_probe && step("ipa-flt-probe", flt_probe_rules).is_err() {
        told("ipa-flt-probe: the dial carries on without the probe's answer");
    }
    // The rules the downlink needs in the IPA's own filter table, which the
    // kernel never writes and which nothing else here writes either. They go
    // in after the route so that a call that cannot be reached is already
    // said, and a run whose rules cannot be installed still ends with the
    // readings below: a downlink that carries nothing is read against them.
    if step("ipa-flt", flt).is_err() {
        told("ipa-flt: the dial carries on without a rule of its own");
    }
    step("dns", || resolv(wifi, &settings.dns))?;
    // The same reading as before the call, for a run that ends here: the two
    // counts together say what the call and the channel did, and one alone
    // says nothing.
    step("ipa-stats-after", || ipa_stats("after"))?;
    // What the run was for, on one line: the call's handle, what the modem
    // says of it, and what the link it rides on holds.
    told(&format!(
        "connected: {call}; the modem says {state}; {LINK} holds {settings}; the default route through {} is at metric {METRIC}",
        settings.gateway
    ));
    // Read here, and not only from `status`, because the counters answer the
    // client that started the call: a later run is a client of its own and
    // gets the call's last counters instead of the live ones.
    if step("bearer-stats", || bearer_stats(&services)).is_err() {
        told("bearer-stats: the dial carries on without the modem's counters");
    }
    Ok(Held { services, apn, dns: settings.dns.clone() })
}

/// Keep the call this run made for as long as the environment asks, so that a
/// window exists to ping and read the modem's counters through.
///
/// This is a hook for testing and nothing else: a dial that ends tears its
/// link down on the way out, and what a run outside the phone has to measure
/// has to be measured before that. Unset, empty, not a number, or zero is the
/// run it has always been.
///
/// While it is held the modem's own counters are read every 15 s, so that two
/// samples taken around a ping tell an uplink that never left from a downlink
/// that never came back. A sample the modem does not answer is given up on
/// rather than waited for, and one of those ends the readings: the window this
/// hook keeps open is the dial's, and the run outside has to be able to end it.
fn hold(services: Services) {
    let Ok(named) = std::env::var("SKYWARD_CELLULAR_HOLD_SECS") else { return };
    let Ok(secs) = named.trim().parse::<u64>() else { return };
    if secs == 0 {
        return;
    }
    told(&format!("hold: the call is kept for {secs}s, the link stays up until then"));
    // Every 15 s read what the modem itself counted: the script outside is
    // pinging during this window, and two samples taken around it are what
    // separate an uplink that never left from a downlink that never came
    // back. Only the client holding the call can read the live counters, so
    // this has to happen inside the dial process.
    const EVERY: u64 = 15;
    // How long one reading is waited for before it is abandoned: long enough
    // for a reply the modem does send, short enough that this sample's line is
    // still said inside the sample's own 15 s.
    const GIVEN: Duration = Duration::from_secs(5);
    let mut left = secs;
    let mut seen = 0;
    let mut held = Some(services);
    while left > 0 {
        let wait = left.min(EVERY);
        std::thread::sleep(Duration::from_secs(wait));
        left -= wait;
        seen += 1;
        let Some(services) = held.take() else {
            told(&format!(
                "hold: sample {seen} ({left}s left): not taken, an earlier reading was never answered"
            ));
            continue;
        };
        let (reading, back) = sample(services, GIVEN);
        let reading = reading.unwrap_or_else(|e| format!("a reading that was not taken ({e:#})"));
        told(&format!("hold: sample {seen} ({left}s left): {reading}"));
        held = back;
    }
}

/// One reading of the modem's counters, waited for no longer than `within`, and
/// the dial's socket handed back for the next one.
///
/// The request carries a timeout of its own, and what that covers is a reply
/// that does not come. What it cannot cover is a send or a receive the kernel
/// has stuck on: those never come back to be timed out, and a thread calling
/// one waits on it for ever. So the reading is taken on a thread of its own and
/// abandoned at `within` — the thread is let go, and the dial's socket with it,
/// which ends the readings rather than the window.
fn sample(services: Services, within: Duration) -> (Result<String>, Option<Services>) {
    let started = std::thread::Builder::new()
        .name(String::from("hold-sample"))
        .spawn(move || {
            let reading = bearer_stats(&services);
            (services, reading)
        });
    let handle = match started {
        Ok(handle) => handle,
        Err(e) => return (Err(anyhow!("no thread to take the reading on: {e}")), None),
    };
    let until = Instant::now() + within;
    while !handle.is_finished() && Instant::now() < until {
        std::thread::sleep(POLL);
    }
    if !handle.is_finished() {
        return (
            Err(anyhow!(
                "the modem answered nothing within {} s, so the reading is abandoned",
                within.as_secs()
            )),
            None,
        );
    }
    match handle.join() {
        Ok((services, reading)) => (reading, Some(services)),
        Err(_) => (Err(anyhow!("the thread that took the reading panicked")), None),
    }
}

/// Say what the data path looks like now, for a run that did not make it:
/// the rmnet interfaces the kernel has, what each holds, and the routes
/// through them.
///
/// This starts nothing, so it can be run beside a dial that went wrong, or
/// after one, without touching the call it left. The modem is asked only for
/// its own packet counters, which is a reading and not a request.
pub fn status(modem: &Modem) -> Result<()> {
    told(&format!("status: interfaces named {}*", modem.interface_prefix));
    let links = rmnet::links(&modem.interface_prefix);
    if links.is_empty() {
        told("  the kernel has none");
    }
    for link in &links {
        let held: Vec<String> = rmnet::addresses(&link.name).iter().map(|(address, prefix)| format!("{address}/{prefix}")).collect();
        told(&format!(
            "  {} is {}, addresses {}",
            link.name,
            if link.up { "up" } else { "down" },
            if held.is_empty() { String::from("none") } else { held.join(" ") }
        ));
    }
    let ipa: Vec<String> = rmnet::links("rmnet_ipa").into_iter().map(|link| link.name).collect();
    told(&format!(
        "  rmnet_ipa*: {}",
        if ipa.is_empty() { String::from("none, so a call would have nothing to ride on") } else { ipa.join(" ") }
    ));
    told(&format!("  the IPA platform device is {}", ipa_bound()));
    told(&format!("  {PING_GROUPS} is {}", ping_range()));
    for route in rmnet::routes() {
        if route.destination.is_unspecified() {
            told(&format!(
                "  default through {} on {} at metric {}",
                route.gateway, route.interface, route.metric
            ));
        } else if route.interface.starts_with(&modem.interface_prefix) {
            told(&format!("  {} on {} at metric {}", route.destination, route.interface, route.metric));
        }
    }
    told(&format!("  the modem's counters: {}", bearer_line()));
    Ok(())
}

/// The modem's packet counters, read from a client of this run's own: the
/// socket a dial used is gone once that run ends, so this is a second client,
/// and the line says which of the two readings it is.
fn bearer_line() -> String {
    match Services::wait(&[service::WDS], &[service::WDS], POLL * 2).and_then(|services| bearer_stats(&services)) {
        Ok(said) => said,
        Err(e) => format!("not read: {e:#}"),
    }
}

/// The steps a modem comes up in, in the order they have to happen.
fn bring_up(modem: &Modem) -> Result<Services> {
    step("firmware", || mount_firmware(modem))?;
    // Before the modem, not after: it reaches for its RAM storage as it
    // starts, and a modem that finds none there resets the phone whole a few
    // seconds later.
    step("storage", || start_program(&modem.storage, &modem.libraries))?;
    step("tftp", || start_program(&modem.tftp, &modem.libraries))?;
    // The switch is moved here, and stays where it is put for the rest of the
    // boot: it names a folder this run builds that holds the modem's images
    // and the IPA's alike. It used to be left alone and put back after the
    // modem ran, which is what made a modem crash a panic — see
    // [`STAGED_FIRMWARE`].
    step("firmware-path", || stage_firmware(modem))?;
    let loader_was = loader_path().ok();
    // How the modem was started: with the loader's switch untouched, or, when
    // that failed, with the switch pointed at the modem's own images and put
    // back. What was written is kept so that it is put back either way.
    let mut pointed: Option<String> = None;
    match start_subsystem(modem) {
        Ok(done) => told(&format!("remoteproc: {done}")),
        Err(refused) => {
            told(&format!("remoteproc: FAILED: {refused:#}"));
            match point_loader(modem) {
                Ok(wrote) => {
                    told(&format!("firmware-path-fallback: {wrote}"));
                    pointed = Some(wrote);
                    match start_subsystem(modem) {
                        Ok(done) => told(&format!("remoteproc-retry: {done}")),
                        Err(again) => {
                            told(&format!("remoteproc-retry: FAILED: {again:#}"));
                            told(&format!("firmware-path-restored: {}", unpoint(loader_was.as_deref())));
                            return Err(again.context("the modem did not start even with the fallback"));
                        }
                    }
                }
                Err(e) => {
                    told(&format!("firmware-path-fallback: FAILED: {e:#}"));
                    return Err(refused);
                }
            }
        }
    }
    // As soon as the modem runs, and before anything else is started: a
    // switch left pointing at the modem's partition takes `ipa_fws.mdt` out of
    // the loader's search for the rest of this boot.
    if pointed.is_some() {
        told(&format!("firmware-path-restored: {}", unpoint(loader_was.as_deref())));
    }
    // What the log says of the IPA's own firmware, which is loaded before the
    // modem is and from a folder of its own: it is read here because a phone
    // whose IPA never loaded it is a phone that resets, and the reading is
    // what says whether the mount above and the switch above left it alone.
    step("ipa-firmware", ipa_firmware)?;
    step("modules", || load_modules(modem))?;
    let services = step("qrtr", || Services::wait(&ASKED, &NEEDED, SERVICES))?;
    // Last, because it is the one step that needs everything above it: the
    // link the data path hangs under is made by a module's start-up, and that
    // start-up only makes it while the modem runs.
    step("ipa-link", ipa_link)?;
    // And after the link, because the driver behind it is what has to look at
    // the modem again: its probe ran before the modem was powered, and the
    // handshake the downlink needs is the one that probe makes. It is off, and
    // the reason is said in the log: the modules the kernel says hold the
    // driver are the Wi-Fi chain's own, so the reload walks into them, and
    // taking those out is a crashed subsystem and a whole phone reset.
    if IPA_REPROBE {
        step("ipa-reprobe", ipa_reprobe)?;
    } else {
        told(
            "reprobe-off: the IPA driver was left as it is, since the modules the kernel says hold it are the \
             Wi-Fi chain's own and taking those out resets the phone; the link above is what the call rides on",
        );
    }
    // Last, since it is what every reading of the driver taken after this is
    // read from: a recovery mounts no debugfs, so the folder its counters live
    // in was never there, and the runs before this one said nothing of them.
    step("debugfs", || Ok(mount_debugfs()))?;
    Ok(services)
}

/// Mount the kernel's debug filesystem, which a recovery leaves unmounted, and
/// say what the driver's own folder holds once it is there.
///
/// Every reading of the driver's counters is taken from under it, so a run
/// that did not mount it read a folder that was not there and reported
/// nothing. It is idempotent: a debugfs already mounted is found and left as
/// it is, and one that is not is mounted. A mount that fails is said and left
/// at that — the counters are a reading of a call, not a part of making one —
/// so the run carries on either way.
fn mount_debugfs() -> String {
    let folder = Path::new(rmnet::IPA_STATS).parent().unwrap_or(Path::new(DEBUGFS));
    let at = Path::new(DEBUGFS);
    let listed = std::fs::read_dir(folder).is_ok();
    let mounted = skyward_block::mount::is_mount_point(at).unwrap_or(false);
    let mut said = if listed || mounted {
        format!("{DEBUGFS} is mounted already")
    } else {
        match mount_debugfs_at(at) {
            Ok(()) => format!("mounted {DEBUGFS_DEVICE} at {DEBUGFS}"),
            Err(e) => format!("{DEBUGFS} was not mounted, so its counters cannot be read ({e:#})"),
        }
    };
    let shown = folder.display().to_string();
    match std::fs::read_dir(folder) {
        Ok(_) => {
            let files = entries(&shown);
            if files.is_empty() {
                said.push_str(&format!("; {shown} holds nothing"));
            } else {
                said.push_str(&format!("; {shown} holds {}", files.join(", ")));
            }
        }
        Err(e) => said.push_str(&format!("; {shown} cannot be read ({e})")),
    }
    said
}

/// Mount debugfs at its own folder, making the folder first.
fn mount_debugfs_at(at: &Path) -> Result<()> {
    std::fs::create_dir_all(at).with_context(|| format!("make {} for {DEBUGFS_DEVICE}", at.display()))?;
    skyward_block::mount::mount(Path::new(DEBUGFS_DEVICE), at, DEBUGFS_DEVICE, &[])
        .with_context(|| format!("mount {DEBUGFS_DEVICE} at {}", at.display()))
}

/// Mount the partition the modem's firmware is on, read-only, where the loader
/// and the phone's own programs can read it, and say what the folder the other
/// subsystems' images are in holds.
///
/// The phone has two firmware partitions and they are not the same one:
/// `modemfirmware_a` holds the modem's own images, `modem_a` holds `ipa_fws`
/// and the DSPs'. The first is mounted here, at [`Modem::firmware_mount`]. The
/// second is mounted by the recovery's own init at [`VENDOR_FIRMWARE`], and an
/// earlier run of this step mounted the first one's image folder *over* the
/// second's, which covered `ipa_fws.mdt`, left the IPA without its firmware for
/// the whole boot, and made the data call unmakeable. So nothing is mounted
/// over that folder here: it is used as it is found, mounted from its own
/// partition only where the recovery has left it unmounted, and the image the
/// IPA asks for is read back afterwards and said, the step failing where none
/// of the loader's folders has it.
fn mount_firmware(modem: &Modem) -> Result<String> {
    let at = Path::new(&modem.firmware_mount);
    let device = Path::new(skyward_block::BY_NAME).join(&modem.firmware_partition);
    let mut said = Vec::new();
    if skyward_block::mount::is_mount_point(at)? {
        said.push(format!("{} ({}) is mounted already at {}", reached(&device), mounted_at(at), at.display()));
    } else {
        std::fs::create_dir_all(at).with_context(|| format!("make {} for the firmware", at.display()))?;
        let filesystem = skyward_block::mount::mount_ro(&device, at)
            .with_context(|| format!("mount {} at {}", device.display(), at.display()))?;
        let images = at.join(&modem.firmware_path);
        let held = std::fs::read_dir(&images)
            .with_context(|| format!("read {} on {}", modem.firmware_path, modem.firmware_partition))?
            .count();
        ensure!(held > 0, "{} holds no image", images.display());
        said.push(format!(
            "mounted {} ({filesystem}) at {}, {held} images, and nothing else is mounted over it",
            reached(&device),
            at.display()
        ));
    }
    said.push(vendor_firmware(modem));
    said.push(ipa_reach()?);
    Ok(said.join("; "))
}

/// What the folder the other subsystems' images are in is mounted from, and
/// what the folder the loader searches is, as one line: mounted here where the
/// recovery has left it unmounted, and left exactly as it is where it has not.
///
/// A folder already mounted is never mounted over: the recovery's init mounts
/// `modem_a` there, and covering that mount is what an earlier run of this step
/// did.
fn vendor_firmware(modem: &Modem) -> String {
    let at = Path::new(VENDOR_FIRMWARE);
    let mounted = skyward_block::mount::is_mount_point(at).unwrap_or(false);
    let mut said = match mounted {
        true => format!("{VENDOR_FIRMWARE} ({}) is mounted already and is left as it is", mounted_at(at)),
        false => match mount_vendor_firmware(modem, at) {
            Ok(now) => now,
            Err(e) => format!("{VENDOR_FIRMWARE} is NOT mounted and was not mounted ({e:#})"),
        },
    };
    said.push_str(&format!(
        "; {}; it holds {}, and {VENDOR_LINK} is {}",
        partition_at(&modem.vendor_firmware_partition),
        held(at),
        link_at()
    ));
    said
}

/// Mount the partition the other subsystems' images are on where the recovery
/// has left the folder they are read from unmounted: the partition's own
/// device, read-only, found by the name the phone's own table gives it and by
/// its slot where the table names it without one.
///
/// This is normally never made, since this phone's init mounts the partition at
/// [`VENDOR_FIRMWARE`] and binds its image folder at [`VENDOR_LINK`] before
/// anything of this recovery's runs. A mount made here carries none of the label
/// that one does, which is what the loader's own rules read by while the phone
/// enforces them.
fn mount_vendor_firmware(modem: &Modem, at: &Path) -> Result<String> {
    let partition = &modem.vendor_firmware_partition;
    ensure!(
        !partition.is_empty(),
        "the phone's own table names no partition of its own to mount at {}, and a boot without the images there is one \
         whose IPA never starts",
        at.display()
    );
    let device = match skyward_block::fstab::partition(partition) {
        Ok(Some(entry)) => PathBuf::from(skyward_block::fstab::device(&entry)?),
        _ => Path::new(skyward_block::BY_NAME).join(partition),
    };
    std::fs::create_dir_all(at).with_context(|| format!("make {} for the firmware", at.display()))?;
    let filesystem = skyward_block::mount::mount_ro(&device, at)
        .with_context(|| format!("mount {} at {}", device.display(), at.display()))?;
    Ok(format!("mounted {} ({filesystem}) at {}", reached(&device), at.display()))
}

/// Read the image the IPA driver asks the firmware loader for out of every
/// folder the loader of a recovery searches, and say which of them has it.
///
/// The step fails where none of them does, and says which folder each was
/// looked for in: an IPA that never loaded its firmware makes no `rmnet_ipa0`,
/// and the call this run dials then has no link under it. Failing here, at the
/// mount, is what names the folder that was covered and by what, which a
/// failure at the link does not.
fn ipa_reach() -> Result<String> {
    let folders = [format!("{VENDOR_FIRMWARE}/image"), String::from(VENDOR_LINK), String::from("/firmware/image")];
    let mut said = Vec::new();
    let mut read = false;
    for folder in &folders {
        let file = Path::new(folder).join(IPA_FIRMWARE);
        match std::fs::File::open(&file) {
            Ok(opened) => {
                let size = opened.metadata().map(|m| m.len()).unwrap_or(0);
                said.push(format!("{IPA_FIRMWARE} is read from {} ({size} bytes)", file.display()));
                read = true;
            }
            Err(e) => said.push(format!("{} cannot be read ({e})", file.display())),
        }
    }
    ensure!(
        read,
        "{IPA_FIRMWARE} is in none of the folders the firmware loader searches, so the IPA never starts and the call has \
         nothing to ride on: {}",
        said.join("; ")
    );
    Ok(said.join("; "))
}

/// What the kernel's own table says is mounted at `at`, as the filesystem it is.
fn mounted_at(at: &Path) -> String {
    match skyward_block::mount::visible(at) {
        Ok(Some(shown)) => shown.filesystem,
        Ok(None) => String::from("nothing"),
        Err(e) => format!("unreadable ({e:#})"),
    }
}

/// How many entries a folder holds, or that it cannot be read.
fn held(at: &Path) -> String {
    match std::fs::read_dir(at) {
        Ok(entries) => format!("{} entries", entries.flatten().count()),
        Err(e) => format!("nothing that can be read ({e})"),
    }
}

/// What [`VENDOR_LINK`] is: the recovery's own init binds [`VENDOR_FIRMWARE`]'s
/// image folder there, so it is a mount of that folder and not a link, and a
/// mount made over that folder is one made over this one too — which is what
/// left the IPA without its firmware while this step bound the modem's images
/// there.
fn link_at() -> String {
    let at = Path::new(VENDOR_LINK);
    if skyward_block::mount::is_mount_point(at).unwrap_or(false) {
        return format!("a mount of {VENDOR_FIRMWARE}/image ({})", mounted_at(at));
    }
    match std::fs::read_link(at) {
        Ok(to) => format!("a link to {}", to.display()),
        Err(_) => match std::fs::symlink_metadata(at) {
            Ok(_) => String::from("a folder of its own"),
            Err(_) => String::from("not there"),
        },
    }
}

/// The partition the phone's own table mounts the other subsystems' images
/// from, as the phone has it now: its name, the device the table reaches it by,
/// and where the table mounts it.
fn partition_at(name: &str) -> String {
    let Ok(Some(entry)) = skyward_block::fstab::partition(name) else {
        return format!("{name}, which the phone's own table does not name");
    };
    let device = match skyward_block::fstab::device(&entry) {
        Ok(device) => reached(Path::new(&device)),
        Err(e) => format!("{e:#}"),
    };
    format!("{device} at {}", entry.mount_point)
}

/// A partition as the phone has it now, by the name the kernel gives it: the
/// table reaches its partitions by links, and `sde7` is what the link leads to.
fn reached(device: &Path) -> String {
    std::fs::canonicalize(device).map(|p| file_name(&p)).unwrap_or_else(|_| device.display().to_string())
}

/// Start one of the programs that serve the modem its storage, and say which
/// process serves it: a second copy would serve the same storage twice.
///
/// It is started in a session of its own, so that this program ending does
/// not end it. That is the whole point of starting it here: the modem reads
/// its own file system through it, and a modem that finds it gone asserts,
/// which on this kernel is a reset of the whole phone. A terminal that closes
/// takes the foreground group of its session with it, so a program started
/// from a shell would go down with that shell.
fn start_program(path: &str, libraries: &[String]) -> Result<String> {
    let kept = kept_pid(path);
    if let Some(pid) = crate::services::running(path) {
        // The pid file is what a later run reads, not what makes this work:
        // failing to write it fails nothing.
        let _ = std::fs::create_dir_all(skyward_sys::RUN);
        let _ = std::fs::write(&kept, format!("{pid}\n"));
        return Ok(format!("{path} is running already as {pid}{}", in_session(pid)));
    }
    // What the program says goes to a log rather than nowhere: a program that
    // ends at once says why in it, and that is the whole finding.
    let log_path = Path::new(skyward_sys::RUN).join(format!("{}.log", called(path)));
    std::fs::create_dir_all(skyward_sys::RUN).with_context(|| format!("make {}", skyward_sys::RUN))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("open {}", log_path.display()))?;
    let mut command = Process::new(path);
    if !libraries.is_empty() {
        command.env("LD_LIBRARY_PATH", libraries.join(":"));
    }
    // SAFETY: setsid takes no arguments and reads and writes no memory of
    // ours; a failure fails the child before the program is run.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().with_context(|| format!("keep {}", log_path.display()))?))
        .stderr(Stdio::from(log))
        .spawn()
        .with_context(|| format!("start {path}"))?;
    let pid = child.id();
    // The pid is kept where a later run can read it: what was started here
    // outlives this run, so where it is has to be written down. Failing to
    // write it is said nowhere and fails nothing — the modem's storage is
    // running either way, and that is what this step is for.
    let _ = std::fs::write(&kept, format!("{pid}\n"));
    // A program that ends at once has left the modem without its storage, and
    // the modem's own start is what pays for it seconds later.
    std::thread::sleep(POLL);
    if let Some(status) = child.try_wait().with_context(|| format!("look at {path}"))? {
        bail!("{path} ended as it started ({status}), and said why in {}", log_path.display());
    }
    // The child is not waited on: it is not this run's to end, and dropping
    // the handle here leaves it running.
    Ok(format!(
        "{path} is running as {pid}{}, and says what it does in {}",
        in_session(pid),
        log_path.display()
    ))
}

/// Say which of the programs that serve the modem its storage are running as
/// this run ends, and as which pid.
///
/// They are started to outlive the run that starts them, so a run that ends
/// with one of them gone is the one that leaves the modem to assert. Saying it
/// is not the same as stopping it from happening, but it is what makes the
/// next reset's rawdump readable.
fn helpers(modem: &Modem) {
    let said: Vec<String> = [modem.storage.as_str(), modem.tftp.as_str()].into_iter().map(helper).collect();
    told(&format!("helpers: {}", said.join("; ")));
}

/// Where one of those programs is now: the pid it runs as and the session it
/// is in, or that it is gone and the pid its own file names is gone with it.
fn helper(path: &str) -> String {
    let kept = kept_pid(path);
    let named = std::fs::read_to_string(&kept).ok().and_then(|held| held.trim().parse::<u32>().ok());
    match crate::services::running(path) {
        Some(pid) => format!("{path} is running as {pid}{}", in_session(pid)),
        None => match named {
            Some(pid) => format!("{path} is NOT running: {pid} was it, as {} says", kept.display()),
            None => format!("{path} is NOT running, and nothing here started it"),
        },
    }
}

/// A program's own name, for the files named after it.
fn called(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// Where a program's pid is kept, for a later run to name what it left.
fn kept_pid(path: &str) -> PathBuf {
    Path::new(skyward_sys::RUN).join(format!("{}.pid", called(path)))
}

/// How a program's session is said on its line: a program that called
/// `setsid` is in a session numbered with its own pid, and one that did not
/// is in the session of whatever started it.
fn in_session(pid: u32) -> String {
    session(pid).map(|at| format!(" in session {at}")).unwrap_or_default()
}

/// The session a process is in, as the kernel's own record of it says.
///
/// The program's name in that record may hold anything, spaces and brackets
/// among it, so the fields are counted from the last bracket: the state, its
/// parent's pid, its group's, then the session's.
fn session(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat[stat.rfind(')')? + 1..].split_whitespace().nth(3)?.parse().ok()
}

/// What that switch holds now, without the newline the switch keeps at the
/// end of it: empty is the kernel's own default.
fn loader_path() -> Result<String> {
    std::fs::read_to_string(LOADER_PATH).map(|text| text.trim().to_string()).with_context(|| format!("read {LOADER_PATH}"))
}

/// Build the one folder the loader's switch is left naming for the rest of
/// this boot: a link to every image in the modem's folder and every image in
/// the other subsystems' folder, then the switch pointed at it.
///
/// The switch is left there on purpose, not put back. The kernel asks the
/// loader for `modem.mdt` again whenever the modem asserts and its subsystem is
/// recovered, and for `ipa_fws.mdt` when the IPA driver probes; a switch that
/// names a folder holding neither makes the first of those a panic.
fn stage_firmware(modem: &Modem) -> Result<String> {
    let modem_images = Path::new(&modem.firmware_mount).join(&modem.firmware_path);
    let vendor_images = Path::new(VENDOR_FIRMWARE).join("image");
    let farm = Path::new(STAGED_FIRMWARE);
    if farm.exists() {
        std::fs::remove_dir_all(farm).with_context(|| format!("clear {}", farm.display()))?;
    }
    std::fs::create_dir_all(farm).with_context(|| format!("make {}", farm.display()))?;
    let mut linked = 0usize;
    for images in [&modem_images, &vendor_images] {
        let entries = std::fs::read_dir(images).with_context(|| format!("read {}", images.display()))?;
        for entry in entries {
            let entry = entry.with_context(|| format!("read an entry of {}", images.display()))?;
            let link = farm.join(entry.file_name());
            if link.exists() {
                continue;
            }
            std::os::unix::fs::symlink(entry.path(), &link)
                .with_context(|| format!("link {} at {}", entry.path().display(), link.display()))?;
            linked += 1;
        }
    }
    ensure!(linked > 0, "{} and {} hold nothing to link", modem_images.display(), vendor_images.display());
    let wanted = farm.to_str().with_context(|| format!("{} is not a path a switch can hold", farm.display()))?;
    std::fs::write(LOADER_PATH, wanted).with_context(|| format!("write {wanted} to {LOADER_PATH}"))?;
    Ok(format!(
        "{LOADER_PATH} names {wanted} and is left there: {linked} images linked from {} and {}, so the modem's own firmware is found again when its subsystem is recovered and the IPA's is found when its driver probes",
        modem_images.display(),
        vendor_images.display()
    ))
}

/// Point the kernel's firmware loader at the modem's own images, as the
/// fallback for a modem that did not start with the switch as it was found.
///
/// This is the one place the switch is moved, and what it wrote is kept by
/// the caller so that [`restore_loader`] can put it back.
fn point_loader(modem: &Modem) -> Result<String> {
    let images = Path::new(&modem.firmware_mount).join(&modem.firmware_path);
    let wanted = images.to_str().with_context(|| format!("{} is not a path a switch can hold", images.display()))?;
    let was = match loader_path() {
        Ok(text) => text,
        Err(e) => format!("unreadable ({e})"),
    };
    if was == wanted {
        return Ok(format!("{LOADER_PATH} names it already, which is the fallback the modem did not start with"));
    }
    // The switch holds the path and nothing else: a newline in it is part of
    // the path the loader would then look in.
    std::fs::write(LOADER_PATH, wanted).with_context(|| format!("write {wanted} to {LOADER_PATH}, which names {was}"))?;
    Ok(format!("as the fallback, {LOADER_PATH} names {wanted}, not {was}; it is put back once the modem runs"))
}

/// Put that switch back where it was found, and say that it is.
fn restore_loader(was: &str) -> Result<String> {
    std::fs::write(LOADER_PATH, was).with_context(|| format!("write {was} back to {LOADER_PATH}"))?;
    let now = loader_path()?;
    ensure!(now == was, "{LOADER_PATH} says {now} after being written back as {was}");
    Ok(format!(
        "{LOADER_PATH} names {} again",
        if was.is_empty() { "no folder, the kernel's own default," } else { was }
    ))
}

/// Put the switch back and say how that went, as the one line a run says of
/// it: a run that ends with the switch moved is a run whose IPA is gone.
///
/// Where the switch could not be read before it was moved, nothing is
/// written: a guessed value is worse than the one that is there.
fn unpoint(was: Option<&str>) -> String {
    let Some(was) = was else {
        return format!("{LOADER_PATH} could not be read before it was moved, so where it was is not put back");
    };
    match restore_loader(was) {
        Ok(said) => said,
        Err(e) => format!("FAILED: {e:#}"),
    }
}

/// What the kernel's log says of the IPA's own firmware: whether the loader
/// found it, and whether the driver took it.
///
/// This is the reading that a run ending in a reset is read against. The
/// driver asks for `ipa_fws.mdt` as it is loaded, and a loader that cannot
/// find it says `Unable to MDT load FW for sub_sys=ipa_fws` once per attempt,
/// which the WLAN subsystem's MHI start then turns into a reset of the phone.
fn ipa_firmware() -> Result<String> {
    let log = skyward_sys::kernel_log().context("read the kernel log")?;
    let said: Vec<&str> = log.lines().filter(|line| mentions_ipa_firmware(line)).collect();
    if said.is_empty() {
        return Ok(format!("the kernel log says nothing of it yet, and {LOADER_PATH} names {}", loader_path().unwrap_or_default()));
    }
    let refused = said.iter().filter(|line| line.to_ascii_lowercase().contains("fail")).count();
    let mut last: Vec<String> = said.iter().rev().take(4).map(|line| line.trim().to_string()).collect();
    last.reverse();
    Ok(format!(
        "{} lines of the kernel log name it, {refused} of them a failure; the last of them say: {}",
        said.len(),
        last.join(" | ")
    ))
}

/// Whether a line of the kernel log is about the IPA's own firmware, under
/// either of the two names the driver and the loader give it.
fn mentions_ipa_firmware(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("ipa_fws") || lower.contains("ipa3_mdt_load")
}

/// Start the subsystem the modem is on, and wait for it to say it runs.
fn start_subsystem(modem: &Modem) -> Result<String> {
    let at = instance(&modem.remoteproc)?;
    let name = at.join("name");
    let shown = std::fs::read_to_string(&name).map(|n| n.trim().to_string()).unwrap_or_default();
    let state = at.join("state");
    let read = || std::fs::read_to_string(&state).map(|s| s.trim().to_string());
    let before = read().with_context(|| format!("read {}", state.display()))?;
    // Before the start, not after: what a fault escalates to is read when the
    // fault happens, and the level this recovery finds is the kernel's own,
    // which takes the whole phone with it. The last run's reset was exactly
    // that — a modem assert, and a phone that restarted instead of a modem.
    let restart = subsystem_restart(&at);
    if before != "running" {
        // A subsystem the bootloader already started is left running: telling
        // it to start again is what the kernel refuses.
        std::fs::write(&state, "start").with_context(|| format!("write start to {}, which says {before}", state.display()))?;
    }
    let until = Instant::now() + STARTING;
    loop {
        let now = read().with_context(|| format!("read {}", state.display()))?;
        if now == "running" {
            // Some firmware writes the level back as it starts, so it is read
            // again here: a run whose restart level was reset says so now
            // rather than after the next fault.
            let kept = match std::fs::read_to_string(at.join("recovery")) {
                Ok(text) if text.trim() == "enabled" => String::new(),
                Ok(text) => format!(
                    "; {} now says {}, so a fault in it resets the whole phone",
                    at.join("recovery").display(),
                    text.trim()
                ),
                Err(_) => String::new(),
            };
            return Ok(format!("{shown} ({}) is running, and was {before}; {restart}{kept}", at.display()));
        }
        if now.starts_with("crashed") {
            bail!("the modem crashed as it started ({} says {now}): its firmware or its storage is missing", state.display());
        }
        ensure!(
            Instant::now() < until,
            "the modem never started: {} says {now} after {} s",
            state.display(),
            STARTING.as_secs()
        );
        std::thread::sleep(POLL);
    }
}

/// Tell the subsystem to restart itself on a fault rather than the phone.
///
/// `recovery` is the node that decides it on this kernel: `enabled` restarts
/// the subsystem and leaves the phone running, and the kernel's own default
/// is the whole phone. The phone's own system sets it as it boots, and a
/// recovery is not that system, so it holds the default here until it is
/// written — which is why a modem assert during a recovery run has been a
/// kernel panic and a reboot.
///
/// Failing to write it is said and not fatal: a modem that is never started
/// is a worse outcome than a fault that takes the phone with it, and the run
/// that follows is the one that would find out.
fn subsystem_restart(at: &Path) -> String {
    let file = at.join("recovery");
    let shown = file.display();
    let was = match std::fs::read_to_string(&file) {
        Ok(text) => text.trim().to_string(),
        Err(e) => return format!("{shown} cannot be read ({e}), so a fault in it resets the whole phone"),
    };
    if was == "enabled" {
        return String::from("its faults restart it alone already");
    }
    if let Err(e) = std::fs::write(&file, "enabled") {
        return format!("{shown} cannot be written ({e}), so a fault in it resets the whole phone");
    }
    match std::fs::read_to_string(&file).map(|text| text.trim().to_string()) {
        Ok(now) if now == "enabled" => format!("its faults restart it alone, not the whole phone (was {was})"),
        Ok(now) => format!("{shown} was written enabled and says {now}, so a fault in it resets the whole phone"),
        Err(e) => format!("{shown} cannot be read back ({e})"),
    }
}

/// The instance the kernel gave the subsystem, found by its name.
///
/// The kernel numbers those instances and numbers them afresh at every boot,
/// so the folder a phone's modem is in cannot be named in a configuration;
/// what names it is the subsystem's own name under it. The name sysfs holds
/// carries the address the node is at, `4080000.remoteproc-mss`, so a
/// configuration may name the name whole or its last part — `remoteproc-mss`
/// — and either finds the node, which is what leaves a configuration written
/// for one phone readable on the next.
fn instance(want: &str) -> Result<PathBuf> {
    let root = Path::new(REMOTEPROC);
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let at = entry.with_context(|| format!("read {}", root.display()))?.path();
        let file = at.join("name");
        let name = std::fs::read_to_string(&file).with_context(|| format!("read {}", file.display()))?;
        let name = name.trim();
        let folder = at.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name == want {
            return Ok(at);
        }
        if named(want, name) {
            found.push((folder.clone(), name.to_string(), at.clone()));
        }
        seen.push(format!("{folder}={name}"));
    }
    ensure!(!seen.is_empty(), "{} holds no subsystem, so this kernel has no remote processors", root.display());
    match found.len() {
        // One subsystem ends in the name the configuration gives: it is the
        // one. More than one would leave the choice to the order the kernel
        // happens to list them in, so the configuration has to say which.
        1 => Ok(found.remove(0).2),
        _ => {
            let ends: Vec<String> = found.iter().map(|(folder, name, _)| format!("{folder}={name}")).collect();
            bail!(
                "no subsystem named {want} in {}: it holds {}",
                root.display(),
                if ends.is_empty() {
                    seen.join(" ")
                } else {
                    format!("{} — {} end in that name, so name the one meant whole", seen.join(" "), ends.join(" "))
                }
            )
        }
    }
}

/// Whether a subsystem's own name is `want`, or ends in it past the address
/// it is at: `remoteproc-mss` names `4080000.remoteproc-mss`, and never
/// `a3380000.remoteproc-soccp`, whose tail is another name's. Only the
/// address is dropped, so a name has to be a whole part of the name it finds
/// and not the end of one.
fn named(want: &str, name: &str) -> bool {
    match name.strip_suffix(want) {
        Some(head) => head.is_empty() || head.ends_with('.'),
        None => false,
    }
}

/// Load the modules the data path needs, which a recovery does not load.
///
/// The order is the phone's own, read from its `modules.dep`: one module
/// asks the kernel for symbols another one brings, and a list written in a
/// configuration cannot know which — `rmnet_core` wants `rmnet_ctl`, and
/// loaded before it the kernel refuses it with an `ENOENT` that names no
/// module at all. The configuration names what is to be loaded; where the
/// phone says what depends on what is where it comes from.
fn load_modules(modem: &Modem) -> Result<String> {
    let dir = skyward_modules::source_dir("vendor")?;
    ensure!(dir.is_dir(), "{} is not there: the vendor partition is not mounted", dir.display());
    let (order, noted) = load_order(&dir, &modem.modules);
    let (mut loaded, mut held) = (Vec::new(), Vec::new());
    for name in &order {
        // A module the kernel already has is loaded, and loading it again is
        // what the kernel refuses; the configuration names the whole set
        // either way, so the ones it already has are said and left.
        if Path::new(&format!("/sys/module/{name}")).exists() {
            held.push(name.as_str());
            continue;
        }
        let file = dir.join(format!("{name}.ko"));
        match skyward_modules::insmod(&file, "") {
            Ok(()) => loaded.push(name.as_str()),
            Err(e) => return Err(module_refused(name, e).context(format!("load {name} from {}", dir.display()))),
        }
    }
    let interfaces = interfaces(&modem.interface_prefix);
    // The modules the kernel already had are named and not just counted: one
    // of them is the module whose start-up makes the IPA's link, and a run
    // that finds it already loaded has to load it again itself.
    Ok(format!(
        "loaded {} ({}); interfaces named {}*: {}{}",
        if loaded.is_empty() { "none".to_string() } else { loaded.join(" ") },
        if held.is_empty() {
            String::from("nothing was in the kernel already")
        } else {
            format!("{} were in the kernel already: {}", held.len(), held.join(" "))
        },
        modem.interface_prefix,
        if interfaces.is_empty() { "none".to_string() } else { interfaces.join(" ") },
        noted.map(|why| format!("; {why}")).unwrap_or_default(),
    ))
}

/// The modules in the order they have to be loaded in: those the
/// configuration names, each after the ones the phone's `modules.dep` says it
/// depends on, and their dependencies too.
fn load_order(dir: &Path, names: &[String]) -> (Vec<String>, Option<String>) {
    let graph = match skyward_modules::parse_dep(dir) {
        Ok(graph) => graph,
        // A folder without the list leaves only the configuration's order,
        // which is wrong as soon as one module wants another's symbols.
        Err(e) => return (names.to_vec(), Some(format!("the order is the configuration's, since {e:#}"))),
    };
    let requested: Vec<String> = names.iter().map(|name| format!("{name}.ko")).collect();
    let order = graph.load_order(&requested).iter().map(|file| file.trim_end_matches(".ko").to_string()).collect();
    (order, None)
}

/// The error a refused module load carries, with the reason the kernel log
/// gives where the load's own error names none.
///
/// `finit_module` answers `ENOENT` for a module whose symbols the kernel
/// cannot find, which reads as a file that is not there and is not one; the
/// symbol it wanted is named only in the kernel's own log.
fn module_refused(name: &str, error: anyhow::Error) -> anyhow::Error {
    let absent = error.chain().find_map(|cause| cause.downcast_ref::<std::io::Error>()).is_some_and(|e| e.raw_os_error() == Some(libc::ENOENT));
    if !absent {
        return error;
    }
    match unknown_symbol(name) {
        Some(said) => error.context(format!("the kernel log says {said}")),
        None => error.context("the kernel log names no symbol the module wanted"),
    }
}

/// What the kernel's log last said of the symbols a module asked for.
fn unknown_symbol(name: &str) -> Option<String> {
    let log = skyward_sys::kernel_log().ok()?;
    let named = format!("{name}:");
    log.lines()
        .rev()
        .find(|line| line.contains("Unknown symbol") && line.contains(&named))
        .map(|line| line.trim().to_string())
}

/// The network interfaces the kernel has, by the prefix the data path's are
/// named with.
fn interfaces(prefix: &str) -> Vec<String> {
    entries("/sys/class/net").into_iter().filter(|name| name.starts_with(prefix)).collect()
}

/// The names of what a folder of sysfs holds, in order, or none where the
/// folder is not there.
fn entries(dir: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| entries.flatten().filter_map(|entry| entry.file_name().to_str().map(str::to_string)).collect())
        .unwrap_or_default();
    found.sort();
    found
}

/// The last part of a path, for a name to be said by.
fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// One of the ways the link is chased once the wait has run out: the letter it
/// is said by in the log, and what it does.
type Way = (&'static str, fn() -> String);

/// Make the link the data path hangs under appear.
///
/// `rmnet_ipa0` is made once, by the start-up of the module that registers the
/// IPA's rmnet link with the modem, and that start-up is not a service: it
/// runs when the module is loaded and never again. A recovery's Wi-Fi chain
/// loads the same module seconds after the recovery starts, which is before
/// the modem has been brought up, so the driver finds no modem, makes no link,
/// and nothing retries it — which is what a run ending in `no rmnet_ipa link`
/// looks like.
///
/// So the module is taken out and put back once here, after the modem is
/// running, and the link is waited for. A link that still does not appear is
/// chased through three more ways, each tried only once the one before it has
/// failed: the same reload again, the IPA's platform device bound to its
/// driver by hand, and the driver's own control device written to. Which of
/// them worked, how long each took and what the kernel said of it go in the
/// log as they happen, because the run that reads them back has no console.
fn ipa_link() -> Result<String> {
    let started = Instant::now();
    let mut seen = 0;
    // A link this boot already has is left as it is: the module that made it
    // is held by the ones the data path uses, and taking it out again would
    // pull the link out from under a call that is riding it.
    if let Some(link) = rmnet::ipa_link() {
        return Ok(format!("{link} is there already, from an earlier load of {RMNET_CTL} this boot"));
    }
    let reloaded = reload_ctl();
    told(&format!("ipa-link: {reloaded} ({} ms in)", started.elapsed().as_millis()));
    if let Some(link) = wait_link(IPA_LINK) {
        return Ok(format!(
            "{link} is there {} ms after the modem came up, on the reload of {RMNET_CTL}: {reloaded}{}",
            started.elapsed().as_millis(),
            ipa_log(&mut seen)
        ));
    }
    // The first reload is the one that has to happen; this one is here because
    // a probe that lost its race with the modem's own start is retried by
    // nothing else, and loading the module is the only way to run it again.
    let mut tried: Vec<String> = Vec::new();
    let ways: [Way; 3] = [("a", reload_ctl), ("b", bind_ipa), ("c", poke_ipa)];
    for (way, trigger) in ways {
        let outcome = trigger();
        told(&format!("ipa-link {way}: tried {outcome}"));
        match wait_link(IPA_TRIGGER) {
            Some(link) => {
                return Ok(format!(
                    "{link} is there {} ms after the modem came up, on {way} ({outcome}){}",
                    started.elapsed().as_millis(),
                    ipa_log(&mut seen)
                ));
            }
            None => {
                told(&format!("ipa-link {way}: no rmnet_ipa link {} s later{}", IPA_TRIGGER.as_secs(), ipa_log(&mut seen)));
                tried.push(format!("{way} ({outcome})"));
            }
        }
    }
    bail!(
        "no rmnet_ipa link appeared, so the call would have nothing to ride on: {}. \
         The driver's own lines are in the kernel log; a boot whose `{PLATFORM_DEVICES}` holds no device \
         named for the IPA has no driver to bind and wants the modem brought up before the modules are loaded",
        tried.join("; ")
    )
}

/// Wait for the link the data path hangs under, and say which one it is.
fn wait_link(budget: Duration) -> Option<&'static str> {
    let until = Instant::now() + budget;
    loop {
        if let Some(link) = rmnet::ipa_link() {
            return Some(link);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(IPA_LINK_POLL);
    }
}

/// Take the module the IPA's link is registered from out of the kernel and put
/// it back, which runs its start-up once more.
///
/// What it did, or what stood in the way, is said as one line: a module
/// another one holds is refused, and the modules that hold it are named so
/// that the next run knows what would have to be taken out first.
fn reload_ctl() -> String {
    let file = match module_file(RMNET_CTL) {
        Ok(file) => file,
        Err(e) => return format!("{RMNET_CTL} was not reloaded, since {e:#}"),
    };
    let mut said = String::new();
    if Path::new(&format!("/sys/module/{RMNET_CTL}")).exists() {
        match unload(RMNET_CTL) {
            Ok(()) => said.push_str(&format!("{RMNET_CTL} was taken out and ")),
            Err(e) => {
                let held = holders(RMNET_CTL);
                return format!(
                    "{RMNET_CTL} could not be taken out ({e:#}){}, so its start-up did not run again",
                    if held.is_empty() { String::new() } else { format!(": {} hold it", held.join(" ")) }
                );
            }
        }
    } else {
        said.push_str(&format!("{RMNET_CTL} was not in the kernel, and "));
    }
    match skyward_modules::insmod(&file, "") {
        Ok(()) => said.push_str(&format!("loaded from {}", file.display())),
        Err(e) => said.push_str(&format!("could not be loaded from {} ({e:#})", file.display())),
    }
    said
}

/// Where a module's own file is: the folder the data path's modules are loaded
/// from, or under it where the phone keeps them in subfolders.
fn module_file(name: &str) -> Result<PathBuf> {
    let dir = skyward_modules::source_dir("vendor")?;
    let file = format!("{name}.ko");
    let direct = dir.join(&file);
    if direct.is_file() {
        return Ok(direct);
    }
    skyward_modules::parse_dep(&dir)
        .ok()
        .and_then(|graph| graph.resolve_path(&file))
        .ok_or_else(|| anyhow!("{file} is in neither {} nor a folder under it", dir.display()))
}

/// The modules the kernel says are holding a module, which are the ones that
/// refuse its removal.
fn holders(name: &str) -> Vec<String> {
    entries(&format!("/sys/module/{name}/holders"))
}

/// Whether the kernel has a module of that name at all: one built into it
/// keeps a folder in sysfs, and a loaded one is in the list of them as well.
fn in_kernel(name: &str) -> bool {
    Path::new(&format!("/sys/module/{name}")).exists()
}

/// Whether the kernel has that module loaded rather than built into it.
fn loaded(name: &str) -> bool {
    std::fs::read_to_string("/proc/modules")
        .map(|list| list.lines().any(|line| line.split_whitespace().next() == Some(name)))
        .unwrap_or(false)
}

/// The modules that hold a module, and those that hold them, deepest first:
/// the order they have to come out in, since the kernel refuses to take out a
/// module another one holds.
///
/// A module no unload of this run may take out ends the walk: it is named in
/// `refused` and nothing under it is looked at, since the point of walking
/// into it would be to take it out.
fn dependents(name: &str, seen: &mut Vec<String>, order: &mut Vec<String>, refused: &mut Vec<String>) {
    for holder in holders(name) {
        if seen.contains(&holder) {
            continue;
        }
        seen.push(holder.clone());
        if never_unload(&holder) {
            refused.push(holder);
            continue;
        }
        dependents(&holder, seen, order, refused);
        order.push(holder);
    }
}

/// Put the modules that came out back, in the order they are loaded in — the
/// ones they depend on first — and say what happened to each.
fn restore(taken: &[(String, Option<PathBuf>)]) -> (String, Vec<String>) {
    if taken.is_empty() {
        return (String::from("nothing had come out, so nothing was put back"), Vec::new());
    }
    let (mut said, mut failed) = (Vec::new(), Vec::new());
    for (name, file) in taken.iter().rev() {
        let outcome = match file {
            Some(file) => skyward_modules::insmod(file, "")
                .map_err(|e| format!("{name} could not be loaded back from {} ({e:#})", file.display())),
            None => Err(format!("{name} was loaded by no file this run found, so it is not back")),
        };
        match outcome {
            Ok(()) => said.push(format!("{name} is back")),
            Err(why) => {
                failed.push(name.clone());
                said.push(why);
            }
        }
    }
    (said.join(", "), failed)
}

/// Have the IPA driver look at the modem again, which is the one thing that
/// makes the downlink work on a boot whose driver came up first.
///
/// The driver's probe runs once, when it is loaded, and never again. A
/// recovery's Wi-Fi chain loads it seconds after the recovery starts, which is
/// tens of seconds before the modem is powered, so the probe finds no modem,
/// makes no channel, and the indication it sends the modem of the pipes it
/// made goes to a modem that is not there yet. Nothing retries it, so the
/// driver is taken out and put back here, once the modem is running and before
/// anything is programmed on the channel. Where it cannot be taken out, what
/// stands in the way is said and nothing is assumed away.
///
/// This does not run by default and must not be turned on: the modules the
/// kernel says hold the driver on this phone are the Wi-Fi chain's own, so the
/// unload takes `qca_cld3_peach_v2` out, the kernel reads that as a crashed
/// `wlan` subsystem, `subsys-restart` resets the SoC and the phone panics. The
/// link `ipa-link` leaves behind is there already on every boot that needs it,
/// so nothing here is asked for.
fn ipa_reprobe() -> Result<String> {
    let started = Instant::now();
    let mut seen = 0;
    let driver = match IPA_DRIVER.into_iter().find(|name| in_kernel(name) || loaded(name)) {
        Some(driver) => driver,
        None => {
            return Ok(format!(
                "no module named {} is in the kernel at all, so there is nothing to reload; {}",
                IPA_DRIVER.join(" or "),
                ipa_bound()
            ));
        }
    };
    // Built in is not loaded: the kernel keeps a folder for it in sysfs and no
    // line for it in the list of loaded modules, and nothing takes it out.
    if !loaded(driver) {
        return built_in(driver);
    }
    let mut order = Vec::new();
    let mut refused = Vec::new();
    dependents(driver, &mut Vec::new(), &mut order, &mut refused);
    order.push(driver.to_string());
    // Nothing is taken out when the walk met a module it may not take out: the
    // order the kernel gave would end in a Wi-Fi driver coming out, and that is
    // the reset. Nothing has come out at this point, so nothing has to go back.
    if !refused.is_empty() {
        told(&format!(
            "ipa-reprobe: {} {} the way, so nothing was taken out",
            refused.join(" "),
            if refused.len() == 1 { "stands in" } else { "stand in" }
        ));
        return Ok(format!(
            "{driver} was not reloaded and nothing was taken out: {} hold{} it, and a module named for {} is \
             never taken out by this run, since taking it out is a crashed subsystem and a whole phone reset; \
             rmnet_ipa0 is left as it is",
            refused.join(" "),
            if refused.len() == 1 { "s" } else { "" },
            NEVER_UNLOAD.join(" or ")
        ));
    }
    told(&format!(
        "ipa-reprobe: {driver} is a module; the kernel's holders say {} must come out first",
        if order.len() > 1 { order[..order.len() - 1].join(" ") } else { String::from("nothing") }
    ));
    // What holds the driver comes out before it, and the file each came from
    // is read before it is out: after that, nothing says where it was loaded
    // from.
    let mut taken: Vec<(String, Option<PathBuf>)> = Vec::new();
    for name in &order {
        if !loaded(name) {
            continue;
        }
        let file = module_file(name).ok();
        match unload(name) {
            Ok(()) => told(&format!(
                "ipa-reprobe: {name} is out{}",
                if file.is_some() { String::new() } else { String::from(", and no file of it was found to load it back from") }
            )),
            Err(e) => {
                let held = holders(name);
                let (back, _) = restore(&taken);
                told(&format!("ipa-reprobe: {name} was not taken out ({e:#})"));
                return Ok(format!(
                    "{driver} was not reloaded, so its probe did not run again: {name} could not be taken out ({e:#}), {}; {back}",
                    if held.is_empty() {
                        String::from("and no module holds it, so something other than a module is using it")
                    } else {
                        format!("it is held by {}", held.join(" "))
                    }
                ));
            }
        }
        taken.push((name.clone(), file));
    }
    let (back, failed) = restore(&taken);
    told(&format!("ipa-reprobe: {back}"));
    match wait_link(IPA_LINK) {
        Some(link) => Ok(format!(
            "{} was taken out and put back, and {link} is there {} ms in{}",
            taken.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(" "),
            started.elapsed().as_millis(),
            ipa_log(&mut seen)
        )),
        None => bail!(
            "{driver} was taken out and put back, but no rmnet_ipa link came back within {} s, so the data path this run had is gone: {}",
            IPA_LINK.as_secs(),
            if failed.is_empty() {
                String::from("every module of it was loaded again, so the driver's probe ran and made no link")
            } else {
                format!("{} could not be loaded again: {}", failed.len(), failed.join(" "))
            }
        ),
    }
}

/// What can be done where the IPA driver is built into the kernel: it cannot
/// be taken out and put back, so its platform device is handed away from it and
/// back instead, which runs its probe again — that is the only thing that runs
/// a built-in driver's probe a second time. What the folder of its own control
/// nodes holds is said as well, since a node that asks it to look again would
/// be the cheaper way where one is there.
fn built_in(driver: &str) -> Result<String> {
    let started = Instant::now();
    let mut seen = 0;
    told(&format!(
        "ipa-reprobe: {driver} is built into the kernel, since it is in /sys/module and not in /proc/modules, \
         so it cannot be taken out: its device is handed away from it and back"
    ));
    let tried = rebind_ipa();
    told(&format!("ipa-reprobe: {tried}"));
    let nodes = writable(IPA_DEBUG);
    let mut said = format!("{driver} is built into the kernel and was not reloaded; {tried}");
    said.push_str(&if nodes.is_empty() {
        format!("; {IPA_DEBUG} holds no node open for writing, so nothing there asks it to look again")
    } else {
        format!("; {IPA_DEBUG} holds {} open for writing: {}", nodes.len(), nodes.join(" "))
    });
    match wait_link(IPA_LINK) {
        Some(link) => Ok(format!(
            "{said}; {link} is there {} ms in{}",
            started.elapsed().as_millis(),
            ipa_log(&mut seen)
        )),
        None => bail!(
            "{said}; no rmnet_ipa link came back within {} s, so the data path this run had is gone, and a driver \
             built into the kernel leaves nothing here to reload it with: this boot needs another way of having it \
             look at the modem",
            IPA_LINK.as_secs()
        ),
    }
}

/// Have the driver look at its device again by handing the device away from it
/// and back: the probe runs on the bind, and a driver built into the kernel has
/// no module to load a second time.
fn rebind_ipa() -> String {
    let mut said = Vec::new();
    for driver in ipa_drivers() {
        let name = file_name(&driver);
        for device in ipa_devices() {
            if !driver.join(&device).exists() {
                said.push(format!("{name} does not have {device} bound"));
                continue;
            }
            if let Err(e) = std::fs::write(driver.join("unbind"), &device) {
                said.push(format!("{name} would not let go of {device} ({e})"));
                continue;
            }
            said.push(match std::fs::write(driver.join("bind"), &device) {
                Ok(()) => format!("{name} let go of {device} and took it back"),
                Err(e) => format!("{name} let go of {device} and would not take it back ({e})"),
            });
        }
    }
    if said.is_empty() {
        return format!("no driver under {PLATFORM_DRIVERS} named for the IPA has a device of its own to hand back");
    }
    said.join("; ")
}

/// The names in a folder that are open for writing, as the kernel's own modes
/// say: a node nothing may write to is one nothing here can ask anything of,
/// and opening one to find out would ask it.
fn writable(dir: &str) -> Vec<String> {
    entries(dir)
        .into_iter()
        .filter(|name| {
            std::fs::metadata(format!("{dir}/{name}"))
                .map(|held| held.permissions().mode() & 0o222 != 0)
                .unwrap_or(false)
        })
        .collect()
}

/// Bind the IPA's platform device to its driver by hand, which runs the probe
/// that makes the link where the driver's own load did not.
fn bind_ipa() -> String {
    let drivers = ipa_drivers();
    let devices = ipa_devices();
    let mut said = Vec::new();
    if drivers.is_empty() {
        said.push(format!("no driver under {PLATFORM_DRIVERS} is named for the IPA"));
    }
    if devices.is_empty() {
        said.push(format!("no device under {PLATFORM_DEVICES} is named for the IPA"));
    }
    for driver in &drivers {
        let name = file_name(driver);
        for device in &devices {
            // A device the driver already has is not bound again: the kernel
            // refuses it, and it says nothing new.
            if driver.join(device).exists() {
                said.push(format!("{name} has {device} bound already"));
                continue;
            }
            match std::fs::write(driver.join("bind"), device) {
                Ok(()) => said.push(format!("{name} took {device} by hand")),
                Err(e) => said.push(format!("{name} would not take {device} ({e})")),
            }
        }
    }
    said.join("; ")
}

/// Write the one byte to the IPA driver's control device that asks it to start
/// its own work, which is the last of the three ways.
fn poke_ipa() -> String {
    match std::fs::write(IPA_DEVICE, b"1") {
        Ok(()) => format!("{IPA_DEVICE} took the byte 1"),
        Err(e) => format!("{IPA_DEVICE} would not take it ({e})"),
    }
}

/// Which driver holds the IPA's platform device, or that none does: a device
/// no driver bound is one whose probe never ran, which is what a boot with no
/// `rmnet_ipa` link looks like.
fn ipa_bound() -> String {
    let drivers = ipa_drivers();
    if drivers.is_empty() {
        return format!("bound to no driver, since {PLATFORM_DRIVERS} holds no driver named for the IPA");
    }
    let devices = ipa_devices();
    let said: Vec<String> = drivers
        .iter()
        .map(|driver| {
            let bound: Vec<&String> = devices.iter().filter(|device| driver.join(device).exists()).collect();
            if bound.is_empty() {
                format!("{} is bound to nothing", file_name(driver))
            } else {
                format!("{} is bound to {}", file_name(driver), bound.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(" "))
            }
        })
        .collect();
    said.join("; ")
}

/// The platform drivers the IPA's device can be bound to: those named for it,
/// and, where the kernel names none that way, any driver named for the IPA.
fn ipa_drivers() -> Vec<PathBuf> {
    let root = Path::new(PLATFORM_DRIVERS);
    let named: Vec<String> = entries(PLATFORM_DRIVERS).into_iter().filter(|name| for_ipa(name)).collect();
    let chosen: Vec<String> = if named.is_empty() {
        entries(PLATFORM_DRIVERS).into_iter().filter(|name| name.to_ascii_lowercase().contains("ipa")).collect()
    } else {
        named
    };
    chosen.into_iter().map(|name| root.join(name)).collect()
}

/// The platform devices named for the IPA, by the names the kernel gives them:
/// `soc:qcom,rmnet-ipa` here, and whatever address another phone puts it at.
fn ipa_devices() -> Vec<String> {
    entries(PLATFORM_DEVICES).into_iter().filter(|name| for_ipa(name)).collect()
}

/// Whether a name on the platform bus is one of the IPA's: both `rmnet` and
/// `ipa` in it, which is what its driver and its device are called.
fn for_ipa(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("rmnet") && lower.contains("ipa")
}

/// The lines the kernel wrote about the IPA since this was last asked, for the
/// run to be read back against: which of the ways made the link is told only
/// by the driver's own words.
fn ipa_log(seen: &mut usize) -> String {
    let Ok(log) = skyward_sys::kernel_log() else {
        return String::new();
    };
    let lines: Vec<&str> = log.lines().filter(|line| mentions_ipa(line)).collect();
    if lines.len() <= *seen {
        return String::new();
    }
    let fresh = &lines[*seen..];
    *seen = lines.len();
    let mut said: Vec<&str> = fresh.iter().rev().take(6).map(|line| line.trim()).collect();
    said.reverse();
    let more = fresh.len().saturating_sub(said.len());
    format!(
        "; the kernel log said: {}{}",
        said.join(" | "),
        if more == 0 { String::new() } else { format!(" (and {more} more)") }
    )
}

/// Whether a line of the kernel log is about the IPA: the word whole, so that
/// a line about something whose name merely holds those letters is not read as
/// one.
fn mentions_ipa(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let free = |byte: Option<&u8>| !byte.is_some_and(|byte| byte.is_ascii_alphabetic());
    let mut at = 0;
    while let Some(found) = lower[at..].find("ipa") {
        let start = at + found;
        if free(start.checked_sub(1).and_then(|before| bytes.get(before))) && free(bytes.get(start + 3)) {
            return true;
        }
        at = start + 1;
    }
    false
}

/// The group ids a program that pings may belong to, as the kernel has it.
fn ping_range() -> String {
    std::fs::read_to_string(PING_GROUPS).map(|held| held.trim().to_string()).unwrap_or_else(|e| format!("unreadable ({e})"))
}

/// Let every group ping, which the range a recovery finds in the kernel does
/// not: `toybox ping` answers `Permission denied` before it sends anything
/// while the range is empty, which reads as a network that is down.
fn allow_ping() -> String {
    let was = ping_range();
    match std::fs::write(PING_GROUPS, PING_RANGE) {
        Ok(()) => format!("{PING_GROUPS} was {was} and is {}, so a terminal's ping is not refused", ping_range()),
        Err(e) => format!("{PING_GROUPS} is {was} and could not be written ({e}), so a terminal's ping is refused"),
    }
}

/// The modem's QMI services, as the QRTR nameserver named them this boot.
struct Services {
    sock: Socket,
    found: Vec<qmi::Service>,
}

impl Services {
    /// Wait for the services the dial needs to register.
    ///
    /// The modem registers them seconds after the subsystem reports itself
    /// running, so one look finds none; the lookups are re-armed until every
    /// one the dial needs is there or `budget` passes, and what is missing is
    /// named — which is what says whether the modem answered at all.
    fn wait(asked: &[u16], needed: &[u16], budget: Duration) -> Result<Self> {
        let sock = Socket::open().context("open a QRTR socket")?;
        let until = Instant::now() + budget;
        loop {
            let found = qmi::discover(&sock, asked, POLL * 2);
            let missing: Vec<&str> = needed
                .iter()
                .filter(|want| !found.iter().any(|s| s.service == **want))
                .map(|want| name(*want))
                .collect();
            if missing.is_empty() {
                return Ok(Self { sock, found });
            }
            if Instant::now() >= until {
                let answered = if found.is_empty() {
                    "none answered".to_string()
                } else {
                    found.iter().map(|s| format!("{}={}/{}", name(s.service), s.ep.node, s.ep.port)).collect::<Vec<_>>().join(" ")
                };
                bail!(
                    "the modem registered no {} in {} s ({answered})",
                    missing.join(", "),
                    budget.as_secs()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    /// Look the services up again until every one of `needed` is there.
    ///
    /// The data path's own services register later than the ones the call
    /// itself needs, and a lookup only names what answered at the moment it
    /// was sent; so a step that needs one asks again rather than reading the
    /// lookup the bring-up made.
    fn register(&mut self, needed: &[u16], budget: Duration) -> Result<String> {
        let until = Instant::now() + budget;
        loop {
            for found in qmi::discover(&self.sock, needed, POLL * 2) {
                if !self.found.iter().any(|held| held.service == found.service) {
                    self.found.push(found);
                }
            }
            let missing: Vec<&str> = needed
                .iter()
                .filter(|want| !self.found.iter().any(|s| s.service == **want))
                .map(|want| name(*want))
                .collect();
            if missing.is_empty() {
                let there: Vec<&str> = needed.iter().map(|want| name(*want)).collect();
                return Ok(format!("{} is there", there.join(" and ")));
            }
            ensure!(
                Instant::now() < until,
                "the modem registered no {} in {} s",
                missing.join(", "),
                budget.as_secs()
            );
            std::thread::sleep(POLL);
        }
    }

    /// Look the services up again and take the ports they answer at now.
    ///
    /// A subsystem that restarts registers its services again at ports of its
    /// own, so an endpoint read before the restart names a port nothing
    /// answers at any more. What is held is re-read rather than kept, and
    /// what is still missing is waited for.
    fn refresh(&mut self, needed: &[u16], budget: Duration) -> Result<String> {
        let until = Instant::now() + budget;
        let mut moved: Vec<String> = Vec::new();
        loop {
            for found in qmi::discover(&self.sock, needed, POLL * 2) {
                match self.found.iter_mut().find(|held| held.service == found.service) {
                    Some(held) => {
                        if (held.ep.node, held.ep.port) != (found.ep.node, found.ep.port) {
                            moved.push(format!("{} {}/{} -> {}/{}", name(found.service), held.ep.node, held.ep.port, found.ep.node, found.ep.port));
                            held.ep = found.ep;
                        }
                    }
                    None => self.found.push(found),
                }
            }
            let missing: Vec<&str> = needed
                .iter()
                .filter(|want| !self.found.iter().any(|s| s.service == **want))
                .map(|want| name(*want))
                .collect();
            if missing.is_empty() {
                return Ok(if moved.is_empty() {
                    String::from("the services are at the ports they were at")
                } else {
                    format!("the services moved: {}", moved.join(", "))
                });
            }
            ensure!(
                Instant::now() < until,
                "the modem registered no {} in {} s after it restarted",
                missing.join(", "),
                budget.as_secs()
            );
            std::thread::sleep(POLL);
        }
    }

    /// Where one service is, which is not the port its id names.
    fn endpoint(&self, service: u16) -> Result<Endpoint> {
        self.found
            .iter()
            .find(|s| s.service == service)
            .map(|s| s.ep)
            .ok_or_else(|| anyhow!("no {} service on the bus", name(service)))
    }

    fn client(&self) -> Client<'_> {
        Client::new(&self.sock)
    }
}

impl std::fmt::Display for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let listed: Vec<String> = self.found.iter().map(|s| format!("{}={}/{}", name(s.service), s.ep.node, s.ep.port)).collect();
        write!(f, "registered: {}", listed.join(" "))
    }
}

/// A QMI service's name, for what the log says about it.
fn name(service: u16) -> &'static str {
    match service {
        service::CTL => "ctl",
        service::WDS => "wds",
        service::DMS => "dms",
        service::NAS => "nas",
        service::UIM => "uim",
        service::WDA => "wda",
        service::DPM => "dpm",
        _ => "service",
    }
}

/// Send one QMI request and give the whole reply packet, so that a reply that
/// cannot be read can be named as it came.
fn sent(c: &mut Client<'_>, ep: Endpoint, msg_id: u16, body: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    c.raw(ep, msg_id, body, timeout)
        .with_context(|| format!("send {msg_id:#06x} to the modem at node {} port {}", ep.node, ep.port))
}

/// Send one QMI request and read the answer, naming the service and message
/// when it fails and the code the modem gave when it refuses.
fn ask(c: &mut Client<'_>, ep: Endpoint, msg_id: u16, body: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    let reply = sent(c, ep, msg_id, body, timeout)?;
    match qmi::outcome(qmi::body(&reply)) {
        qmi::Outcome::Done => Ok(qmi::body(&reply).to_vec()),
        _ => Err(refused(&format!("{msg_id:#06x}"), &reply)),
    }
}

/// What a reply packet says of the request it answers: done, refused, or that
/// it carries no result TLV at all.
fn said(reply: &[u8]) -> qmi::Outcome {
    qmi::outcome(qmi::body(reply))
}

/// One QMI TLV: its type, its little-endian length, its bytes.
fn tlv(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value);
}

/// One TLV of a reply, if the modem sent it.
fn field(reply: &[u8], tag: u8) -> Option<Vec<u8>> {
    qmi::tlvs(reply).into_iter().find(|(t, _)| *t == tag).map(|(_, v)| v)
}

/// Name a refusal: the code the modem gave, which says why it refused, and
/// the reply as it came, for the ones the code does not name.
///
/// A reply that carries no result TLV at all is not a refusal, and is not
/// said as one: an earlier run read one as `QMI_ERR_0` and went looking for a
/// refusal that was never given. The reply is named as the packet it is
/// instead — its kind, its transaction and message, and each of its TLVs —
/// which is what the next run needs to tell one framing failure from another.
fn refused(what: &str, reply: &[u8]) -> anyhow::Error {
    match qmi::outcome(qmi::body(reply)) {
        qmi::Outcome::Refused(_) => anyhow!(
            "{what} was refused: {} — {}",
            qmi::verdict(qmi::body(reply)),
            qmi::described(reply)
        ),
        _ => anyhow!(
            "{what} was answered without a result TLV, which is a protocol error and not a refusal: {}",
            qmi::described(reply)
        ),
    }
}

/// Say one reply packet whole: the packet as one line, what its result TLV
/// says, then every TLV it carries with its bytes.
///
/// A reply the modem accepts without acting on it reads as nothing at all on
/// this side, so the ids it names back and the code it gave are the only way
/// to tell a request that was carried out from one that was taken and
/// dropped. It is said here rather than left in the step's own line because
/// the step's line is one line, and this is the packet.
fn told_reply(what: &str, reply: &[u8]) {
    told(&format!("{what} reply: {}", qmi::described(reply)));
    told(&format!("{what} reply says: {}", qmi::verdict(qmi::body(reply))));
    for (tag, value) in qmi::tlvs(qmi::body(reply)) {
        let mut line = format!("{what} reply {tag:#04x}: {}", hex::encode(&value));
        // The result TLV is a result and a code rather than one word, so it is
        // left to the verdict said above.
        let word = if tag == 0x02 { None } else { value.get(..4).and_then(|head| <[u8; 4]>::try_from(head).ok()) };
        if let Some(word) = word {
            line.push_str(&format!(" = {}", u32::from_le_bytes(word)));
        }
        told(&line);
    }
}

/// The code a reply's result TLV names, as a log carries it: zero for a
/// request the modem did, and the code it gave for one it refused.
fn code_said(reply: &[u8]) -> String {
    match qmi::outcome(qmi::body(reply)) {
        qmi::Outcome::Done => String::from("0"),
        qmi::Outcome::Refused(Some(code)) => code.to_string(),
        qmi::Outcome::Refused(None) => String::from("no code"),
        qmi::Outcome::NoResult => String::from("no result TLV"),
    }
}

/// Send one QMI request, say the whole reply as it came, and give its body:
/// what `ask` gives, with the packet said on the way.
fn ask_told(
    c: &mut Client<'_>,
    ep: Endpoint,
    msg_id: u16,
    body: &[u8],
    timeout: Duration,
    what: &str,
) -> Result<Vec<u8>> {
    let reply = sent(c, ep, msg_id, body, timeout)?;
    told_reply(what, &reply);
    match said(&reply) {
        qmi::Outcome::Done => Ok(qmi::body(&reply).to_vec()),
        _ => Err(refused(what, &reply)),
    }
}

/// One card, as UIM's card status describes it.
struct Card {
    slot: u8,
    state: &'static str,
    retries: u8,
    /// Whether the card carries the universal application, whose PIN is a
    /// different one to the modem than a SIM's.
    universal: bool,
}

/// What `sim` found: the line said of the cards, and the card the call goes on.
#[derive(Debug)]
struct Sim {
    /// The line said of the cards, as the run logs it.
    said: String,
    /// The card the call is put on: the one it was bound to, or the other
    /// where the bound one is not up and the other one is ready.
    subscription: u32,
}
impl std::fmt::Display for Sim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}
/// What one look at the cards says of the card the call goes on.
enum Pick<'a> {
    /// A card that is ready, and the one the call is put on.
    Ready(&'a Card),
    /// The card the call is bound to wants its PIN entered.
    Pin(&'a Card),
    /// The card the call is bound to wants its PUK.
    Puk,
    /// The card the call is bound to is blocked.
    Blocked,
    /// No card will serve the call yet; the look after this one may find one.
    Wait,
}
/// The card one look at the cards puts the call on.
///
/// The bound card is taken wherever that card will serve the call, and the
/// other card only where the bound one is not up yet: two ready cards leave
/// the call on the one it was bound to. A card that wants a PIN, a PUK, or
/// that is blocked is never taken — those are the bound card's own to answer,
/// and the call does not go on a card whose PIN has not been entered.
fn picked(cards: &[Card], bound: u8) -> Pick<'_> {
    let this = cards.iter().find(|card| card.slot == bound);
    match this {
        Some(card) if card.state == "ready" => Pick::Ready(card),
        Some(card) if card.state == "pin_required" => Pick::Pin(card),
        Some(card) if card.state == "puk_required" => Pick::Puk,
        Some(card) if card.state == "blocked" => Pick::Blocked,
        // The bound card is not up yet — still initializing, absent from the
        // status, or in a state this phone's modem has not named. The other
        // card, where it is ready, is what the call goes on rather than a wait
        // for a card that may take the whole budget.
        _ => match cards.iter().find(|card| card.slot != bound && card.state == "ready") {
            Some(other) => Pick::Ready(other),
            None => Pick::Wait,
        },
    }
}
/// Read the cards' own state, and stop where no card will serve the network.
///
/// The PIN is entered only where a file named one: a wrong PIN is counted
/// against the card by the phone's own system, and a recovery that guesses it
/// takes tries away from the card's owner. The card in the other slot is said
/// as it is and does not stop the call, which is bound to one card alone.
///
/// The cards are read until one is ready, and not once: a modem this run has
/// just started answers `initializing` for as long as its own card work takes,
/// which the first run of this step read as the card's answer and stopped on.
/// What the wait goes through is a card coming up; what ends it early is a
/// state only the card's owner can change — a PIN it wants, a PUK, or a card
/// that is blocked — and a wait that runs out says both slots and every look
/// it took.
///
/// The card the call is bound to is the one it stays on wherever that card
/// will serve the call. Where the bound card is not up yet and the other one
/// is ready, the call goes on the other one rather than spend the whole wait
/// on a card that may not come up in it. The switch is said in the answer and
/// never silent, and the bind that follows takes the card named here.
fn sim(services: &Services, subscription: u32, pin: Option<&Pin>) -> Result<Sim> {
    watch(subscription, pin, SIM_READY, || card_status(services), |card, pin| unlock(services, card, pin))
}
/// Wait for a card that will serve the call, and say the one it put the call
/// on: `subscription` is the card the call is bound to, `budget` is how long
/// the wait may take, and the two closures are all this asks of the modem —
/// the cards' own state, and the entry of a PIN where a card asked for one.
/// They are what a test of this wait supplies instead of a phone.
fn watch(
    subscription: u32,
    pin: Option<&Pin>,
    budget: Duration,
    mut status: impl FnMut() -> Result<Vec<Card>>,
    mut enter: impl FnMut(&Card, &Pin) -> Result<u8>,
) -> Result<Sim> {
    let slot = u8::try_from(subscription).with_context(|| format!("{subscription} is not a card's slot"))?;
    let started = Instant::now();
    let until = started + budget;
    let mut looks = 0u32;
    // What a PIN this run entered left, said with the answer: the tries are
    // the card's own count, and they are read after the entry and not before.
    let mut entered: Option<String> = None;
    loop {
        looks += 1;
        let cards = match status() {
            Ok(cards) => cards,
            // A status that cannot be read says nothing of the card: a modem
            // in the middle of its own reset answers none, and the look after
            // it is what says whether the card is there.
            Err(e) => {
                let why = format!("{e:#}");
                told(&format!("sim: {looks} the card status cannot be read yet ({why}); waited {} s", started.elapsed().as_secs()));
                ensure!(
                    Instant::now() < until,
                    "the card status could not be read in {} looks over {} s, so no data call is started: {why}",
                    looks,
                    started.elapsed().as_secs()
                );
                std::thread::sleep(SIM_POLL);
                continue;
            }
        };
        let said = cards_said(&cards);
        match picked(&cards, slot) {
            Pick::Ready(card) => {
                let unlocked = match &entered {
                    Some(what) => format!("{what}; {said}"),
                    None => said,
                };
                let waited = format!("{unlocked}; waited {} s", started.elapsed().as_secs());
                let used = u32::from(card.slot);
                // A call that went on the other card says so: the line the run
                // logs and the bind that follows both name the card in use, and
                // a switch nobody said is one the log cannot be read against.
                let said = if used == subscription {
                    waited
                } else {
                    format!("{waited}; the card is changed: the call goes on slot {used}, not the slot it was bound to ({slot})")
                };
                return Ok(Sim { said, subscription: used });
            }
            Pick::Pin(card) => {
                let Some(pin) = pin else {
                    bail!(
                        "{said}: the card wants its PIN, and none is entered here — name its file with --pin-file, or unlock it in the system, then run this again"
                    )
                };
                // Offered once, and only where the card asked for it: a second
                // entry is a second try taken from the card's owner.
                if entered.is_none() {
                    entered = Some(format!("unlocked, {} tries left", enter(card, pin)?));
                }
            }
            Pick::Puk => bail!("{said}: the card wants its PUK, which only the system can take"),
            Pick::Blocked => bail!("{said}: the card is blocked, and nothing here opens it"),
            Pick::Wait => told(&format!("sim: {looks} {said}; waited {} s", started.elapsed().as_secs())),
        }
        ensure!(
            Instant::now() < until,
            "the card the call is bound to (slot {subscription}) is not ready in {looks} looks over {} s, and no other card is ready to take the call, so no data call is started: {said}",
            started.elapsed().as_secs()
        );
        std::thread::sleep(SIM_POLL);
    }
}

/// The cards, both slots, on one line, as UIM described them.
fn cards_said(cards: &[Card]) -> String {
    if cards.is_empty() {
        return String::from("the card status names no card: nothing is in the phone");
    }
    cards.iter().map(|card| format!("slot {} is {} ({} tries)", card.slot, card.state, card.retries)).collect::<Vec<_>>().join("; ")
}

/// The cards, as UIM's card status describes them this time.
fn card_status(services: &Services) -> Result<Vec<Card>> {
    let uim = services.endpoint(service::UIM)?;
    let mut c = services.client();
    let reply = ask(&mut c, uim, 0x002f, &[], REPLY).context("UIM GetCardStatus")?;
    let status = field(&reply, 0x10).ok_or_else(|| anyhow!("UIM named no card status"))?;
    cards(&status)
}

/// The session UIM Verify PIN names: the first card's, and the second's.
const SESSION_FIRST_CARD: u8 = 6;
const SESSION_SECOND_CARD: u8 = 7;
/// PIN1, of a SIM and of a USIM: what a card's owner is asked for, and not
/// its PIN2, which guards the card's own files.
const PIN1: u8 = 1;
const PIN1_UNIVERSAL: u8 = 3;

/// Enter the card's PIN, once, and say the tries the card has left.
///
/// A wrong PIN is counted against the card, so it is offered once and its
/// refusal is the answer: nothing here offers the same PIN again.
fn unlock(services: &Services, card: &Card, pin: &Pin) -> Result<u8> {
    let uim = services.endpoint(service::UIM)?;
    let mut c = services.client();
    // UIM Verify PIN (0x0026), the TLVs as AERA sends them to a phone's
    // modem (mobile_data_odin/session.cpp:85-94): the first names the card's
    // session — the first card's or the second's, with no application named —
    // and the second the PIN: PIN1 of a USIM (3) or of a SIM (1), then its
    // length and its digits.
    let mut body = Vec::new();
    tlv(&mut body, 0x01, &[if card.slot == 1 { SESSION_FIRST_CARD } else { SESSION_SECOND_CARD }, 0]);
    let mut info = vec![if card.universal { PIN1_UNIVERSAL } else { PIN1 }, pin.digits().len() as u8];
    info.extend_from_slice(pin.digits());
    tlv(&mut body, 0x02, &info);
    // The request holds the PIN, so what was built of it is overwritten where
    // it lies as soon as the request is sent: no copy of the digits outlives
    // the one write.
    info.fill(0);
    let sent = c.request(uim, 0x0026, &body, REPLY);
    body.fill(0);
    let reply = sent.with_context(|| format!("send 0x0026 to the modem at node {} port {}", uim.node, uim.port))?;
    if qmi::result_ok(&reply) {
        // The reply counts the tries itself, and the card is asked where the
        // modem's own count is not in it.
        return Ok(tries_left(&reply).or_else(|| card_status(services).ok().and_then(|cards| tries_of(&cards, card.slot))).unwrap_or(card.retries));
    }
    let code = qmi::verdict(&reply);
    let tries = tries_left(&reply).or_else(|| card_status(services).ok().and_then(|cards| tries_of(&cards, card.slot))).unwrap_or(0);
    if tries == 0 {
        bail!("wrong PIN, 0 tries left: the card is blocked now, and only its PUK opens it ({code})");
    }
    bail!("wrong PIN, {tries} tries left ({code}), and nothing is retried here")
}

/// The tries a card has left, as UIM's own count of them says.
fn tries_left(reply: &[u8]) -> Option<u8> {
    field(reply, 0x02).and_then(|v| v.first().copied())
}

/// The tries the card in `slot` has left, as its own status says.
fn tries_of(cards: &[Card], slot: u8) -> Option<u8> {
    cards.iter().find(|card| card.slot == slot).map(|card| card.retries)
}

/// A card's PIN, read from a file, and held so that nothing said about it
/// carries its digits: what it says of itself is where it came from and how
/// many digits it has.
struct Pin {
    digits: String,
    from: PathBuf,
}

impl Pin {
    fn digits(&self) -> &[u8] {
        self.digits.as_bytes()
    }

    /// The PIN typed on the pages' keyboard, held the way a file's is: the
    /// digits are wiped where they lie once it has been sent.
    fn held(digits: &str) -> Pin {
        Pin { digits: digits.to_string(), from: PathBuf::from("the pages' keyboard") }
    }
}

impl std::fmt::Display for Pin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PIN from {} ({} digits)", self.from.display(), self.digits.len())
    }
}

impl Drop for Pin {
    /// The digits are overwritten where they lie, as the phone's own system
    /// wipes a PIN once it has entered it, so the memory this process leaves
    /// behind holds none of them.
    fn drop(&mut self) {
        // SAFETY: the buffer is owned here and goes out of scope next; zeros
        // are valid UTF-8, so the String stays one until it is dropped.
        unsafe {
            for digit in self.digits.as_bytes_mut() {
                std::ptr::write_volatile(digit, 0);
            }
        }
    }
}

/// Read the PIN from the file a command named.
///
/// From a file and never from the command line: a command line is in `ps`
/// for every program on the phone while this runs, and in every shell's
/// history afterwards.
fn read_pin(path: &Path) -> Result<Pin> {
    let mut held = std::fs::read(path).map_err(|e| unreadable(path, e))?;
    let text = std::str::from_utf8(&held).with_context(|| format!("{} does not hold text", path.display()))?;
    let digits = text.trim();
    ensure!(
        (4..=8).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()),
        "{} holds {} bytes, and a PIN is four to eight digits: nothing of it is said here, and nothing of it was sent",
        path.display(),
        held.len()
    );
    let pin = Pin { digits: digits.to_string(), from: path.to_path_buf() };
    held.fill(0);
    Ok(pin)
}

/// Why a PIN's file could not be read, with the file's own reason: a file
/// whose mode keeps this program out is one to change the mode of.
fn unreadable(path: &Path, error: std::io::Error) -> anyhow::Error {
    let why = match error.raw_os_error() {
        Some(libc::EACCES) => " (its mode has to let this program read it)",
        _ => "",
    };
    anyhow!("read the PIN from {}{why}: {error}", path.display())
}

/// Pull the cards out of UIM's card status.
///
/// Its status TLV is the two indexes the modem assigned, then a count of
/// physical slots, then each slot's own record: whether a card is in it, the
/// PIN state it holds, and each application on the card.
fn cards(status: &[u8]) -> Result<Vec<Card>> {
    ensure!(status.len() >= 9, "the card status is {} bytes, too short to read", status.len());
    let mut cursor = Cursor { bytes: status, at: 9 };
    let mut out = Vec::new();
    for slot in 1..=status[8] {
        let present = cursor.byte()?;
        let pin = cursor.byte()?;
        let retries = cursor.byte()?;
        cursor.take(2)?;
        let applications = cursor.byte()?;
        for _ in 0..applications {
            let kind = cursor.byte()?;
            let state = cursor.byte()?;
            cursor.take(4)?;
            let aid = cursor.byte()? as usize;
            cursor.take(aid)?;
            let universal = cursor.byte()? != 0;
            let (mut application_pin, mut application_retries) = (cursor.byte()?, cursor.byte()?);
            cursor.take(4)?;
            // A USIM carries the PIN state the slot reports, not the one its
            // own application does.
            if universal {
                application_pin = pin;
                application_retries = retries;
            }
            // Only the SIM and USIM applications are what serves a network.
            if (kind == 1 || kind == 2) && present == 1 {
                out.push(Card { slot, state: card_state(state, application_pin), retries: application_retries, universal });
            }
        }
    }
    Ok(out)
}

/// Name the state a card is in, from the bytes UIM gives for it.
fn card_state(state: u8, pin: u8) -> &'static str {
    match (pin, state) {
        (5, _) => "blocked",
        (4, _) | (_, 3) | (_, 5) => "puk_required",
        (1, 2) => "pin_required",
        (2, 7) | (3, 7) => "ready",
        (_, 6) => "blocked",
        _ => "initializing",
    }
}

/// A walk over bytes a modem's reply holds, which stops where they end
/// rather than reading past them.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.at + count;
        ensure!(end <= self.bytes.len(), "the card status ends in the middle of a record");
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
}

/// Put the modem in its online mode, which it does not come up in: a modem
/// left in low power registers nothing and reads no card.
fn online(services: &Services) -> Result<String> {
    let dms = services.endpoint(service::DMS)?;
    let mut c = services.client();
    // Setting the mode restarts the modem's network selection, so a modem
    // this boot already put online is only asked what its mode is.
    if let Ok(reply) = sent(&mut c, dms, 0x002d, &[], REPLY)
        && said(&reply) == qmi::Outcome::Done
        && field(qmi::body(&reply), 0x01).map(|mode| mode == [0x00]).unwrap_or(false)
    {
        return Ok("the modem is online already".to_string());
    }
    let mut body = Vec::new();
    tlv(&mut body, 0x01, &[0x00]);
    let mut attempt = 0;
    loop {
        attempt += 1;
        match sent(&mut c, dms, 0x002e, &body, REPLY) {
            Ok(reply) if said(&reply) == qmi::Outcome::Done => return Ok(format!("the modem is online (after {attempt})")),
            Ok(reply) if said(&reply) == qmi::Outcome::Refused(Some(NOT_READY)) && attempt < 5 => {
                std::thread::sleep(Duration::from_secs(1));
            }
            Ok(reply) => return Err(refused("DMS SetOperatingMode", &reply)),
            Err(e) => return Err(e).context("DMS SetOperatingMode"),
        }
    }
}

/// How many looks without a radio the wait goes on before the modem's mode is
/// cycled to start its network selection again.
const FORCE_ONLINE_AFTER: u32 = 10;

/// Take the modem down to low power and back online, whatever mode it says it
/// is in.
///
/// Asking a modem that already reports `online` to be online again is a no-op:
/// the reply is a plain success and the network selection never starts, which
/// is exactly the state a modem that booted into this recovery with no radio
/// sits in — `registration=not registered packet=detached radio=none` for as
/// long as the wait lasts, `rf=online` all the while. Only leaving the online
/// mode and coming back to it restarts the search, so this does both: low
/// power, a moment to settle, then online.
fn force_online(services: &Services) -> Result<String> {
    let dms = services.endpoint(service::DMS)?;
    let mut c = services.client();
    let mut set = |mode: u8, what: &str| -> Result<u32> {
        let mut body = Vec::new();
        tlv(&mut body, 0x01, &[mode]);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match sent(&mut c, dms, 0x002e, &body, REPLY) {
                Ok(reply) if said(&reply) == qmi::Outcome::Done => return Ok(attempt),
                Ok(reply) if said(&reply) == qmi::Outcome::Refused(Some(NOT_READY)) && attempt < 5 => {
                    std::thread::sleep(Duration::from_secs(1));
                }
                Ok(reply) => return Err(refused(what, &reply)),
                Err(e) => return Err(e).context(what.to_string()),
            }
        }
    };
    set(0x01, "DMS SetOperatingMode(low power)")?;
    std::thread::sleep(Duration::from_secs(2));
    let attempt = set(0x00, "DMS SetOperatingMode(online)")?;
    Ok(format!(
        "the modem was taken to low power and back online (after {attempt}), so its network selection starts again"
    ))
}

/// Name the card the call is for.
///
/// A phone with two cards has two subscriptions, and both the APN and the
/// call belong to one of them; the modem's default selects neither.
fn bind(services: &Services, subscription: u32) -> Result<String> {
    ensure!(subscription == 1 || subscription == 2, "{subscription} is not a card's subscription");
    let (wds, nas) = (services.endpoint(service::WDS)?, services.endpoint(service::NAS)?);
    let mut c = services.client();
    let mut body = Vec::new();
    tlv(&mut body, 0x01, &subscription.to_le_bytes());
    ask(&mut c, wds, 0x00af, &body, REPLY).context("WDS SetDataService")?;
    let bound = ask(&mut c, wds, 0x00b0, &[], REPLY).context("WDS GetDataService")?;
    let selected = field(&bound, 0x10).and_then(|v| <[u8; 4]>::try_from(&v[..4.min(v.len())]).ok()).map(u32::from_le_bytes);
    ensure!(selected == Some(subscription), "the modem bound the data path to {selected:?}, not {subscription}");
    let mut body = Vec::new();
    tlv(&mut body, 0x01, &[(subscription - 1) as u8]);
    ask(&mut c, nas, 0x0045, &body, REPLY).context("NAS SetSubscription")?;
    Ok(format!("the data path and the network are both bound to subscription {subscription}"))
}

/// Wait for the modem to be registered and attached, saying what it reports
/// meanwhile, and never say it is when it is not.
///
/// This is the gate in front of the data call, so nothing here may end in
/// "close enough": only a serving system that says registered and attached
/// passes, and the wait running out is a failure with the last state in it.
///
/// Every look is said in the kernel log as the wait goes on, because the state
/// a wait is waiting through is the whole finding when the phone resets before
/// the wait ends: a modem that says searching and detached is doing its own
/// work, and a data call started ahead of that is what it asserts on.
///
/// The modem's own restart is waited through rather than counted against the
/// budget: a modem that has just come back registers nothing for as long as
/// its firmware takes to load its card and find the network, so the wait
/// starts again from the restart instead of ending on the state the restart
/// left it in. What that costs is bounded — a modem that restarts `SSR_RESTARTS`
/// times under one wait is one nothing here can dial.
fn registration(services: &mut Services, modem: &Modem, budget: Duration) -> Result<String> {
    let at = instance(&modem.remoteproc).ok();
    let mut wait = Waiting::new(budget, subsystem_state(at.as_deref()));
    let mut forced = false;
    loop {
        wait.looked += 1;
        // The subsystem's own state is read before anything is asked of the
        // modem: the ports its services were at are gone with the firmware,
        // and a look sent to one of those says nothing of the network.
        if let Some(now) = wait.went_down(subsystem_state(at.as_deref())) {
            wait.restart(services, at.as_deref(), &now)?;
            continue;
        }
        let asked = {
            let nas = services.endpoint(service::NAS)?;
            let mut c = services.client();
            ask_serving(&mut c, nas)
        };
        let (found, seen, last) = match asked {
            Ok(answered) => answered,
            // A look that fails rather than goes unanswered is what a modem
            // that restarted under it looks like: its own state is read once
            // more before the failure is believed.
            Err(e) => {
                if let Some(now) = wait.went_down(subsystem_state(at.as_deref())) {
                    wait.restart(services, at.as_deref(), &now)?;
                    continue;
                }
                let said = match subsystem_state(at.as_deref()) {
                    Some(state) if state != "running" => format!("; the modem's subsystem says {state}"),
                    _ => String::new(),
                };
                return Err(e).context(format!("NAS GetServingSystem{said}"));
            }
        };
        if found {
            return Ok(format!("{last}; waited {} s, restarted {} time(s) after SSR", wait.started.elapsed().as_secs(), wait.restarts));
        }
        // What the line carries of the modem, the card and its radio mode, so
        // that a wait that ends in `radio=none` says whether the modem was
        // online at all and whether its card was ever read.
        told(&format!(
            "registration: {} {seen}; waited {} s, restarted {} time(s) after SSR; rf={} card={}",
            wait.looked,
            wait.started.elapsed().as_secs(),
            wait.restarts,
            operating_mode(services),
            card_line(services)
        ));
        // A modem that says it is online and still has no radio is one whose
        // network selection stopped while it was left online: the mode it
        // reports is the very one that makes `online` skip the call that would
        // restart the search. So once the wait has gone on without a radio,
        // the mode is set again rather than only asked for.
        if !forced && wait.looked == FORCE_ONLINE_AFTER {
            forced = true;
            match force_online(services) {
                Ok(said) => told(&format!("registration: {said}")),
                Err(e) => told(&format!("registration: setting the mode again failed: {e:#}")),
            }
        }
        if Instant::now() >= wait.until {
            let seen = format!("{} looks, {} restarts after SSR", wait.looked, wait.restarts);
            return Err(anyhow!(
                "the modem is not registered with its packet domain attached in {} s ({seen}), so no data call is started: {last}; rf={}; card={}",
                budget.as_secs(),
                operating_mode(services),
                card_line(services)
            ));
        }
        std::thread::sleep(REGISTERING_POLL);
    }
}

/// The wait for the modem's own registration, as it goes: how many looks it
/// has taken, how many times the modem restarted itself under it, and the
/// budget counted again from the last restart.
struct Waiting {
    budget: Duration,
    until: Instant,
    started: Instant,
    looked: u32,
    restarts: u32,
    /// What the subsystem said of itself at the last look.
    state: Option<String>,
}

impl Waiting {
    fn new(budget: Duration, state: Option<String>) -> Self {
        let started = Instant::now();
        Self { budget, until: started + budget, started, looked: 0, restarts: 0, state }
    }

    /// Whether the modem left `running` since the last look, and what it says
    /// now. A node that stops answering is a modem that went as well.
    fn went_down(&mut self, now: Option<String>) -> Option<String> {
        let went = (self.state.as_deref() == Some("running") && now.as_deref() != Some("running"))
            .then(|| now.clone().unwrap_or_else(|| String::from("a node that cannot be read")));
        self.state = now;
        went
    }

    /// Start the budget again after the modem restarted itself.
    ///
    /// The ports its services were at are gone with the firmware, and a
    /// subsystem that comes back comes back in low power, which registers
    /// nothing and reads no card: both are put right here, before the wait
    /// goes on, or the looks after it are looks at a modem that cannot answer.
    fn restart(&mut self, services: &mut Services, at: Option<&Path>, now: &str) -> Result<()> {
        self.restarts += 1;
        ensure!(
            self.restarts <= SSR_RESTARTS,
            "the modem restarted itself {} times under one wait, the last time to {now}, and is still not registered ({} looks over {} s), so no data call is started",
            self.restarts,
            self.looked,
            self.started.elapsed().as_secs()
        );
        told(&format!(
            "registration: the modem went from running to {now} after {} looks; it has restarted {} time(s) under this wait, and the {} s budget starts again",
            self.looked,
            self.restarts,
            self.budget.as_secs()
        ));
        told(&format!("registration: {}", wait_running(at, STARTING)?));
        told(&format!("registration: {}", services.refresh(&NEEDED, SERVICES)?));
        told(&format!(
            "registration: {}",
            online(services).unwrap_or_else(|e| format!("the modem could not be put online again: {e:#}"))
        ));
        self.until = Instant::now() + self.budget;
        self.looked = 0;
        self.state = subsystem_state(at);
        Ok(())
    }
}

/// Wait for a subsystem to say it runs again, and say how long that took.
fn wait_running(at: Option<&Path>, budget: Duration) -> Result<String> {
    let Some(at) = at else {
        return Ok(String::from("the modem's own state cannot be read here, so the wait goes on without it"));
    };
    let started = Instant::now();
    loop {
        let now = subsystem_state(Some(at)).unwrap_or_else(|| String::from("a node that cannot be read"));
        if now == "running" {
            return Ok(format!("{} is running again after {} s", at.display(), started.elapsed().as_secs()));
        }
        ensure!(
            started.elapsed() < budget,
            "the modem never came back after it restarted: {} says {now} {} s later",
            at.join("state").display(),
            started.elapsed().as_secs()
        );
        std::thread::sleep(POLL);
    }
}

/// What a subsystem says of itself now — `running`, `crashed`, `offline`,
/// `stopped` — or nothing where the node cannot be read.
///
/// This is what a modem's own restart leaves behind: the state leaves
/// `running` as the firmware is loaded again, and the services it registered
/// go with it.
fn subsystem_state(at: Option<&Path>) -> Option<String> {
    std::fs::read_to_string(at?.join("state")).ok().map(|state| state.trim().to_string())
}

/// Ask the modem's network service what the serving system is.
///
/// The answer is whether it says registered and attached, what one line of the
/// log carries of it, and the whole of what the modem said.
fn ask_serving(c: &mut Client<'_>, nas: Endpoint) -> Result<(bool, String, String)> {
    let reply = match sent(c, nas, 0x0024, &[], REPLY) {
        Ok(reply) => reply,
        // A look that goes unanswered says nothing of the modem's own state,
        // so it is waited through as well: whether the modem ever answers is
        // what the wait as a whole says, and one silent look is not the end
        // of it.
        Err(e) if unanswered(&e) => {
            let why = format!("{e:#}");
            return Ok((false, why.clone(), why));
        }
        Err(e) => return Err(e).context("NAS GetServingSystem"),
    };
    let body = qmi::body(&reply);
    match said(&reply) {
        qmi::Outcome::Done => {
            let system = field(body, 0x01).unwrap_or_default();
            let last = serving(&system);
            if registered(&system) {
                return Ok((true, last.clone(), last));
            }
            if system.first() == Some(&3) {
                bail!("the network denies the modem registration, so no data call is started: {last}");
            }
            Ok((false, gate(&system), last))
        }
        // The modem's service is up and its state is not yet, which a wait
        // goes through instead of reading as a refusal.
        qmi::Outcome::Refused(Some(NOT_YET)) => {
            let last = String::from("not available yet");
            Ok((false, last.clone(), last))
        }
        // A reply that carries no result TLV is the framing failing, not the
        // modem refusing, and the refusal it is not is said as one. Where the
        // reply holds a serving system, that is what the modem says of itself
        // and it is read as it is: a modem saying searching and detached is
        // the state this wait is for, not a reason to stop.
        qmi::Outcome::NoResult => match field(body, 0x01) {
            Some(system) if serving_system(&system) => Ok((false, gate(&system), serving(&system))),
            _ => Err(refused("NAS GetServingSystem", &reply)),
        },
        _ => Err(refused("NAS GetServingSystem", &reply)),
    }
}

/// What the modem says its radio mode is, which says whether it is online at
/// all: a modem in low power registers nothing, and one that has just come
/// back from a restart comes back in low power.
fn operating_mode(services: &Services) -> String {
    let dms = match services.endpoint(service::DMS) {
        Ok(dms) => dms,
        Err(e) => return format!("unreadable ({e:#})"),
    };
    let mut c = services.client();
    match sent(&mut c, dms, 0x002d, &[], REPLY) {
        Ok(reply) if said(&reply) == qmi::Outcome::Done => match field(qmi::body(&reply), 0x01).and_then(|mode| mode.first().copied()) {
            Some(mode) => mode_name(mode).to_string(),
            None => String::from("unnamed"),
        },
        Ok(reply) => format!("refused ({})", qmi::verdict(&reply)),
        Err(e) => format!("unreadable ({e:#})"),
    }
}

/// The radio mode a modem reports, as DMS names it.
fn mode_name(mode: u8) -> &'static str {
    match mode {
        0 => "online",
        1 => "low power",
        2 => "factory test",
        3 => "offline",
        4 => "resetting",
        5 => "shutting down",
        _ => "unnamed",
    }
}

/// What the cards say of themselves, on one line, for a failure that needs it.
fn card_line(services: &Services) -> String {
    match card_status(services) {
        Ok(cards) => cards_said(&cards),
        Err(e) => format!("unreadable ({e:#})"),
    }
}

/// Whether a failure is a wait running out rather than the socket failing:
/// a look that was never answered says nothing of the modem's own state, so
/// the wait goes through it.
fn unanswered(e: &anyhow::Error) -> bool {
    e.chain()
        .find_map(|cause| cause.downcast_ref::<io::Error>())
        .is_some_and(|e| matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock))
}

/// Whether a reply's 0x01 TLV is a serving system rather than something else
/// that tag holds in another message: the registration state, the two attach
/// states, the selected network, then the radio interfaces behind their
/// count, which has to fit in what the modem sent.
fn serving_system(system: &[u8]) -> bool {
    system.len() >= 5 && system[4] as usize + 5 <= system.len()
}

/// The two fields the gate reads, on one line: what each look says while the
/// wait goes on, and nothing else of the serving system.
fn gate(system: &[u8]) -> String {
    let state = system.first().copied().unwrap_or(0xff);
    let packet = system.get(2).copied().unwrap_or(0xff);
    format!("registration={} packet={}", registration_name(state), attach_name(packet))
}

/// Whether the serving system says the modem is registered and its packet
/// domain attached, which is the only state a data call may be started in.
fn registered(system: &[u8]) -> bool {
    system.first() == Some(&1) && system.get(2) == Some(&1)
}

/// The serving system's fields on one line, as the modem gave them.
fn serving(system: &[u8]) -> String {
    let state = system.first().copied().unwrap_or(0xff);
    let packet = system.get(2).copied().unwrap_or(0xff);
    let radios = system
        .get(4)
        .map(|count| system.get(5..5 + *count as usize).unwrap_or(&[]))
        .unwrap_or(&[]);
    let radios: Vec<&str> = radios.iter().map(|radio| radio_name(*radio)).collect();
    format!(
        "registration={} packet={} radio={}",
        registration_name(state),
        attach_name(packet),
        if radios.is_empty() { "none".to_string() } else { radios.join("+") }
    )
}

fn registration_name(state: u8) -> String {
    match state {
        0 => "not registered".to_string(),
        1 => "registered".to_string(),
        2 => "searching".to_string(),
        3 => "denied".to_string(),
        4 => "unknown".to_string(),
        5 => "registered roaming".to_string(),
        other => format!("state {other:#04x}"),
    }
}

fn attach_name(state: u8) -> &'static str {
    match state {
        0x00 => "unknown",
        0x01 => "attached",
        0x02 => "detached",
        _ => "unnamed",
    }
}

fn radio_name(radio: u8) -> &'static str {
    match radio {
        0x00 => "none",
        0x01 => "cdma1x",
        0x02 => "cdma1xevdo",
        0x04 => "gsm",
        0x05 => "umts",
        0x08 => "lte",
        0x09 => "tdscdma",
        0x0c => "5gnr",
        _ => "unnamed",
    }
}

/// The APN the card's own subscription names, read from the modem.
///
/// Never a name written here: the APN belongs to the card that is in the
/// phone. The modem's own answer for the current subscription is asked
/// first, and the profile store after it, since a card without a default
/// profile keeps its APN there.
fn resolve_apn(services: &Services) -> Result<String> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    let mut skipped = Vec::new();
    // Get Default Settings takes a profile type as its input, and the values
    // of that type are not in the IDL this phone's modem was built against:
    // it is asked with none first, which the modem answers for the current
    // subscription, then with the three values the type covers.
    for attempt in 0..4u8 {
        let mut body = Vec::new();
        let label = if attempt == 0 {
            String::from("0x002c without a profile type")
        } else {
            tlv(&mut body, 0x01, &[attempt - 1]);
            format!("0x002c profile type {}", attempt - 1)
        };
        match c.request(wds, 0x002c, &body, REPLY) {
            Ok(reply) if qmi::result_ok(&reply) => match field(&reply, 0x14).map(|v| candidate(&v)) {
                Some(Ok(apn)) => return Ok(with_skipped(&apn, &label, &skipped)),
                Some(Err(why)) => skipped.push(format!("{label} ({why})")),
                None => skipped.push(format!("{label} (no APN name)")),
            },
            Ok(reply) => skipped.push(format!("{label} ({})", qmi::verdict(&reply))),
            Err(e) => skipped.push(format!("{label} ({e})")),
        }
    }
    // The profile store: what it holds per profile type, then each profile
    // read back by the type and index that list gives.
    for ptype in [1u8, 0u8] {
        let mut body = Vec::new();
        tlv(&mut body, 0x10, &[ptype]);
        let Ok(list) = c.request(wds, 0x002a, &body, REPLY) else { continue };
        if !qmi::result_ok(&list) {
            skipped.push(format!("0x002a profile type {ptype} ({})", qmi::verdict(&list)));
            continue;
        }
        for (kind, index, named) in profiles(&field(&list, 0x01).unwrap_or_default()) {
            // A profile the store names for IMS, MMS, XCAP or SOS carries no
            // internet traffic, and asking for it would only waste a call.
            if let Err(why) = candidate(named.as_bytes()) {
                skipped.push(format!("0x002a type {kind} index {index} {named:?} ({why})"));
                continue;
            }
            let mut request = Vec::new();
            tlv(&mut request, 0x01, &[kind, index]);
            let Ok(reply) = c.request(wds, 0x002b, &request, REPLY) else { continue };
            if !qmi::result_ok(&reply) {
                skipped.push(format!("0x002b type {kind} index {index} ({})", qmi::verdict(&reply)));
                continue;
            }
            match field(&reply, 0x14).map(|v| candidate(&v)) {
                Some(Ok(apn)) => return Ok(with_skipped(&apn, &format!("0x002b type {kind} index {index}"), &skipped)),
                Some(Err(why)) => skipped.push(format!("0x002b type {kind} index {index} ({why})")),
                None => skipped.push(format!("0x002b type {kind} index {index} (no APN name)")),
            }
        }
    }
    bail!(
        "no APN to dial with, and one written here would not be the card's: {}. Name one with --apn",
        if skipped.is_empty() { String::from("the modem named none") } else { skipped.join("; ") }
    )
}

/// The APN found, with what was passed over to find it: a rejected candidate
/// is the whole finding when the APN that was dialed carried no traffic.
fn with_skipped(apn: &str, from: &str, skipped: &[String]) -> String {
    if skipped.is_empty() {
        format!("{apn}, from {from}")
    } else {
        format!("{apn}, from {from} (passed over: {})", skipped.join("; "))
    }
}

/// The profiles a store list names: each is its type, its index, and a name
/// that ends where its NUL does.
fn profiles(list: &[u8]) -> Vec<(u8, u8, String)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 2 < list.len() {
        let Some(end) = list[at + 2..].iter().position(|b| *b == 0).map(|n| at + 2 + n) else { break };
        out.push((list[at], list[at + 1], String::from_utf8_lossy(&list[at + 2..end]).into_owned()));
        at = end + 1;
    }
    out
}

/// The name to dial for one APN candidate, or why it cannot be dialed.
///
/// The modem appends the realm after an `@` (`ctnet@mycdma.cn` is dialed as
/// `ctnet`), and the profiles that carry no internet traffic — IMS, MMS,
/// XCAP and emergency — are the ones that answer connected and then drop
/// every packet.
fn candidate(value: &[u8]) -> std::result::Result<String, &'static str> {
    // A QMI string ends in a NUL, which is part of the wire form and not of
    // the name.
    let raw: Vec<u8> = value.iter().copied().take_while(|b| *b != 0).collect();
    if raw.is_empty() {
        return Err("empty");
    }
    let text = String::from_utf8_lossy(&raw);
    let name = text.find('@').map_or(&text[..], |at| &text[..at]);
    if name.is_empty() {
        return Err("nothing before @");
    }
    if name.len() > 100 {
        return Err("longer than 100 bytes");
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
        return Err("characters outside [A-Za-z0-9.-_]");
    }
    let upper = name.to_ascii_uppercase();
    for dedicated in ["IMS", "MMS", "XCAP", "SOS"] {
        if upper == dedicated || upper.starts_with(&format!("{dedicated}.")) {
            return Err("a dedicated IMS/MMS/XCAP/SOS profile");
        }
    }
    Ok(name.to_string())
}

/// Start the call with the APN the card names.
///
/// Only ever after [`registration`] said the modem is registered and its
/// packet domain attached: this is the request the modem's firmware asserts
/// on when it is not, and the assert is a reset of the whole phone here.
fn start_call(services: &Services, apn: &str) -> Result<String> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    let mut body = Vec::new();
    tlv(&mut body, 0x14, apn.as_bytes());
    tlv(&mut body, 0x19, &[0x04]);
    let reply = sent(&mut c, wds, 0x0020, &body, CALL).context("WDS StartNetworkInterface")?;
    let held = qmi::body(&reply);
    if said(&reply) != qmi::Outcome::Done {
        // The modem says why in its own TLVs, not in the result code: 0x10 is
        // the call's end reason and 0x11 the verbose one, and their absence
        // is itself the finding.
        let reason = |tag: u8| field(held, tag).map(|v| hex::encode(&v)).unwrap_or_else(|| String::from("none"));
        bail!(
            "the modem did not start the {apn} call: {} (call-end reason {}, verbose {}), {}",
            qmi::verdict(held),
            reason(0x10),
            reason(0x11),
            qmi::described(&reply)
        );
    }
    let handle = field(held, 0x01).ok_or_else(|| anyhow!("the modem started the call and named no handle"))?;
    Ok(format!("the {apn} call is up, handle {}", hex::encode(&handle)))
}

/// What the modem says of the call it started: a handle is not a live call.
fn call_state(services: &Services) -> Result<String> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    let reply = ask(&mut c, wds, 0x0022, &[], REPLY).context("WDS GetPacketServiceStatus")?;
    let state = field(&reply, 0x01).and_then(|v| v.first().copied());
    let said = match state {
        Some(0x01) => "disconnected",
        Some(0x02) => "connected",
        Some(0x03) => "suspended",
        Some(0x04) => "resuming",
        Some(other) => return Ok(format!("the modem named no state this knows ({other:#04x})")),
        None => return Ok(String::from("the modem named no state")),
    };
    ensure!(said == "connected", "the call is {said}");
    Ok(String::from(said))
}

/// The counters the modem keeps of the call's packets, as it counts them.
///
/// This is the only reading that says a downlink packet reached the modem at
/// all: the counters on this side move for what the phone sends and for what
/// the kernel takes off the link, while the modem's own move only for a packet
/// it received.
fn bearer_stats(services: &Services) -> Result<String> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    let mut body = Vec::new();
    tlv(&mut body, 0x01, &COUNTERS.to_le_bytes());
    let reply = sent(&mut c, wds, 0x0024, &body, REPLY).context("WDS GetPacketStatistics")?;
    let held = qmi::body(&reply);
    let counted = |tag: u8| counter(held, tag).map_or_else(|| String::from("none"), |n| n.to_string());
    // A client that holds no call of its own is refused, and given the
    // counters of the call the modem last had: a socket of this run's own is
    // such a client, and those counters are what it can still read.
    Ok(match said(&reply) {
        qmi::Outcome::Done => format!(
            "the modem counts rx_bytes {} in rx_packets {}, tx_bytes {} in tx_packets {}",
            counted(0x1a),
            counted(0x11),
            counted(0x19),
            counted(0x10)
        ),
        _ => format!(
            "this client holds no call ({}), so the modem's last call counted rx_bytes {} and tx_bytes {}",
            qmi::verdict(held),
            counted(0x1c),
            counted(0x1b)
        ),
    })
}

/// One counter of a reply, in the width the service gives it: the packet
/// counts are 32 bits and the byte counts 64.
fn counter(reply: &[u8], tag: u8) -> Option<u64> {
    let held = field(reply, tag)?;
    match held.len() {
        4 => Some(u64::from(u32::from_le_bytes(held[..].try_into().ok()?))),
        8 => Some(u64::from_le_bytes(held[..].try_into().ok()?)),
        _ => None,
    }
}

/// The IPA channel the call's data path is programmed with: the link the
/// driver made for it, the endpoint the call's port is opened on, and the two
/// pipes it is opened with.
struct Channel {
    link: &'static str,
    endpoint: u32,
    pipes: (u32, u32),
    /// Whether those came from the driver's own report or are the ids the
    /// phone's own data path uses, which is what a driver that answers
    /// nothing leaves to be assumed.
    measured: bool,
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.measured {
            write!(f, "{} reports endpoint {} on pipes {}/{}", self.link, self.endpoint, self.pipes.0, self.pipes.1)
        } else {
            write!(
                f,
                "{} answers nothing, so the endpoint {} and pipes {}/{} the phone's own path uses are taken",
                self.link, self.endpoint, self.pipes.0, self.pipes.1
            )
        }
    }
}

/// Ask the IPA driver what it holds for the data path.
///
/// The endpoint and the two pipes it reports are what the port is opened with
/// and what the mux is bound to, so they are read rather than written here. A
/// driver that answers nothing is programmed with the ids the phone's own
/// data path uses, which is what the report gives on this one anyway.
fn endpoint() -> Result<Channel> {
    let link = rmnet::ipa_link().context(
        "no rmnet_ipa link: the IPA driver made none, so the call has nothing to ride on",
    )?;
    let report = rmnet::ipa(link, [rmnet::IPA_REPORT, 0, 0, 0, 0, 0]);
    let pipes = rmnet::ipa(link, [rmnet::IPA_PIPES, 0, 0, 0, 0, 0]);
    let measured = report.is_ok() && pipes.is_ok();
    let endpoint = report.ok().map(|answer| answer.words[1]).filter(|held| *held != 0).unwrap_or(ENDPOINT);
    let (first, second) = pipes
        .ok()
        .map(|answer| (answer.words[1], answer.words[2]))
        .filter(|(first, second)| *first != 0 && *second != 0)
        .unwrap_or(PIPES);
    Ok(Channel { link, endpoint, pipes: (first, second), measured })
}

/// Open the port the call is carried on, through the modem's own data-port
/// service: the endpoint, its type, and the two pipes behind it.
fn data_port(services: &Services, channel: &Channel) -> Result<String> {
    let dpm = services.endpoint(service::DPM)?;
    let mut c = services.client();
    let mut port = vec![1u8];
    for word in [ENDPOINT_TYPE, channel.endpoint, channel.pipes.0, channel.pipes.1] {
        port.extend_from_slice(&word.to_le_bytes());
    }
    let mut body = Vec::new();
    tlv(&mut body, 0x11, &port);
    // What is sent is unchanged. What the reply is read for is changed: the
    // service describes this output as the operation result and nothing else,
    // so there is no port id in it to read. Reading `0x10` for one named a TLV
    // the modem never sends, so that reading was "no port id at all" on every
    // run — which said a port the modem took and mapped nothing for, and sent
    // earlier runs after a fault that was in this reading and not in the port.
    let reply = ask_told(&mut c, dpm, 0x0020, &body, CALL, "DPM OpenDataPort").context("DPM OpenDataPort")?;
    Ok(format!(
        "the port is open on endpoint {} with pipes {}/{}, and the modem answered code 0: {}",
        channel.endpoint,
        channel.pipes.0,
        channel.pipes.1,
        held_beside(&reply)
    ))
}

/// What a reply carries beside its operation result: each TLV's tag and how
/// many bytes it holds, or that it carries nothing else at all.
///
/// The result TLV is left out because it is the operation result said above,
/// not one of the things said beside it. The port mapper's open output is
/// described as that result and nothing else, so a reply holding only it is the
/// expected answer and is said as the answer it is rather than as something
/// missing from it.
fn held_beside(body: &[u8]) -> String {
    let held: Vec<String> = qmi::tlvs(body)
        .iter()
        .filter(|(tag, _)| *tag != 0x02)
        .map(|(tag, value)| format!("{tag:#04x} {}B", value.len()))
        .collect();
    if held.is_empty() {
        String::from("the reply is its operation result and carries no other TLV")
    } else {
        format!("the reply carries {}", held.join(" "))
    }
}

/// One candidate shape of the port mapper's open request: the name the log
/// carries it under, and the TLVs it is sent as.
struct PortShape {
    name: &'static str,
    tlvs: Vec<(u8, Vec<u8>)>,
}

/// A shape as the log names it: each TLV's tag and how many bytes it holds.
fn shape_said(shape: &PortShape) -> String {
    let parts: Vec<String> = shape.tlvs.iter().map(|(tag, value)| format!("{tag:#04x} {}B", value.len())).collect();
    format!("{}({})", shape.name, parts.join("+"))
}

/// The candidate shapes `--port-probe` tries, in the order it tries them.
///
/// The baseline comes first: it is the shape the dial itself opens the port
/// with, so its answer is the reading every other one is compared against, and
/// it is taken before any of them can leave the port mapper holding something
/// else. What follows are the ways a modem that answers `QMI_ERR_0` and opens
/// nothing could be reading the request differently: the array's count byte
/// present and absent, the element cut down to the two words that name a port,
/// the pipes named by a TLV of their own, and the control- and software-port
/// arrays the service describes beside the hardware one.
fn port_shapes(channel: &Channel) -> Vec<PortShape> {
    let ep = channel.endpoint;
    let (consumer, producer) = channel.pipes;
    // One element of a port array: the count the array sits behind, then the
    // element's own words.
    let array = |count: u8, words: &[u32]| {
        let mut value = vec![count];
        for word in words {
            value.extend_from_slice(&word.to_le_bytes());
        }
        value
    };
    // The four words the dial opens the port with: the endpoint's type, its
    // number, and the two pipes behind it.
    let hardware = array(1, &[ENDPOINT_TYPE, ep, consumer, producer]);
    let pair = array(1, &[ENDPOINT_TYPE, ep]);
    // A control port is the pair behind a name, which is a string and ends
    // where its NUL does: an empty one is the shortest there is.
    let mut control = vec![1u8, 0];
    control.extend_from_slice(&ENDPOINT_TYPE.to_le_bytes());
    control.extend_from_slice(&ep.to_le_bytes());
    let mut software = pair.clone();
    software.push(0);
    vec![
        PortShape { name: "E", tlvs: vec![(PORT_HARDWARE, hardware.clone())] },
        PortShape { name: "A", tlvs: vec![(PORT_CONTROL, pair.clone())] },
        PortShape { name: "B", tlvs: vec![(PORT_CONTROL, array(2, &[ENDPOINT_TYPE, ep]))] },
        PortShape { name: "C", tlvs: vec![(PORT_CONTROL, hardware.clone())] },
        PortShape { name: "D", tlvs: vec![(PORT_CONTROL, pair), (PORT_HARDWARE, consumer.to_le_bytes().to_vec())] },
        PortShape { name: "F", tlvs: vec![(PORT_CONTROL, control.clone())] },
        PortShape {
            name: "G",
            tlvs: vec![(PORT_CONTROL, control), (PORT_HARDWARE, hardware), (PORT_SOFTWARE, software)],
        },
    ]
}

/// A link layer protocol, said in the numbering the WDA service numbers it by:
/// libqmi's `QmiWdaLinkLayerProtocol` in `qmi-enums-wda.h`, where `0x00` is
/// unknown, `0x01` is 802.3, `0x02` is raw-ip and `0x03` is the ethernet PDU.
///
/// There is no 802.11 in this enum, and `0x04` is not one of its values: an
/// earlier reading of this file named `0x02` as 802.11, which is the numbering
/// of a different service, and said a port carrying raw-ip was carrying
/// something this side could not read.
fn link_said(word: Option<u32>) -> String {
    match word {
        Some(0x00) => String::from("0x00 unknown"),
        Some(0x01) => String::from("0x01 802.3"),
        Some(0x02) => String::from("0x02 raw-ip"),
        Some(0x03) => String::from("0x03 ethernet PDU"),
        Some(other) => format!("{other:#04x}, which this does not know"),
        None => String::from("none"),
    }
}

/// A QoS format, as the WDA service numbers it: one byte, which is the byte
/// `0x10` holds, and `none` where the service left it out of the reply.
fn qos_said(byte: Option<u8>) -> String {
    match byte {
        Some(value) => format!("{value:#04x}"),
        None => String::from("none"),
    }
}

/// What a `WDA GetDataFormat` reply names, said in the numbering its own
/// service describes: the QoS format is `0x10` and the link layer protocol is
/// `0x11`, whose `0x02` is the raw-ip data path this side reads.
///
/// The two are said apart because they are two different TLVs, and the value
/// the probe is judged by is the one the service actually puts the protocol in.
fn format_said(reply: &[u8]) -> String {
    let qos = qos_said(field(qmi::body(reply), 0x10).and_then(|value| value.first().copied()));
    let word = field(qmi::body(reply), 0x11)
        .and_then(|value| value.get(..4).and_then(|head| <[u8; 4]>::try_from(head).ok()))
        .map(u32::from_le_bytes);
    format!("qos {qos}, link {}", link_said(word))
}

/// Read the port's format back, say the packet as it came, and give the code
/// the modem answered with and the reply it answered in.
///
/// A reply is given back even where the code is a refusal: what the modem
/// refused with is the reading, and a packet that named nothing is said of
/// itself by the caller.
fn read_format(c: &mut Client<'_>, wda: Endpoint, what: &str) -> (String, Vec<u8>) {
    match sent(c, wda, 0x0021, &[], REPLY) {
        Ok(reply) => {
            told_reply(&format!("port-probe {what} GetDataFormat"), &reply);
            (code_said(&reply), reply)
        }
        Err(e) => {
            told(&format!("port-probe: {what} GetDataFormat no answer: {e:#}"));
            (String::from("no answer"), Vec::new())
        }
    }
}

/// Try every candidate shape of the port mapper's open request and say what
/// each answer was, for a run that asked for it with `--port-probe`.
///
/// The port id the port mapper's own description does not name cannot be the
/// judge: an open the modem takes and opens nothing for answers `QMI_ERR_0`
/// exactly like one it made. What is read after every shape is the format of
/// the port behind it instead — a format can only be read back from a port that
/// exists, so the shape after which the modem answers `GetDataFormat` is the
/// shape the data path was missing.
///
/// The reading taken before the loop is what the shapes are judged against: it
/// is the format of the port the dial itself opened, so a readback that would
/// have answered for that port anyway cannot be credited to a shape.
///
/// A shape that names a port, or that the format reads back after, is closed
/// again before the next is tried, so that what the next readback is compared
/// against is the mapper as it was found. One that shows neither is left alone,
/// and so is the port the dial opened: the close takes no argument, so the port
/// it takes back is the one the mapper holds for this client. Nothing here ends
/// the dial — it is a reading, and a run whose reading failed still has a call
/// to finish.
fn probe_port_shapes(services: &Services, channel: &Channel) -> Result<String> {
    let dpm = services.endpoint(service::DPM)?;
    let wda = services.endpoint(service::WDA)?;
    let mut c = services.client();
    let shapes = port_shapes(channel);
    let (before, _) = read_format(&mut c, wda, "before any shape");
    told(&format!("port-probe: before any shape, getfmt={before}"));
    let mut answered: Vec<String> = Vec::new();
    for shape in &shapes {
        let mut body = Vec::new();
        for (tag, value) in &shape.tlvs {
            tlv(&mut body, *tag, value);
        }
        let what = shape_said(shape);
        // A shape not answered in the time a reply takes is said as unanswered
        // rather than waited on: this is seven shapes, and one of them must not
        // hold the call up for a minute.
        let reply = match sent(&mut c, dpm, 0x0020, &body, REPLY) {
            Ok(reply) => reply,
            Err(e) => {
                told(&format!("port-probe: {what} no answer: {e:#}"));
                continue;
            }
        };
        told_reply(&format!("port-probe {what} open"), &reply);
        let port = field(qmi::body(&reply), PORT_ID)
            .and_then(|value| value.get(..4).and_then(|head| <[u8; 4]>::try_from(head).ok()))
            .map(u32::from_le_bytes);
        // The format behind the open, whatever the open itself said: it is the
        // one reading a port that exists answers and a port that does not
        // cannot.
        let (code, format) = read_format(&mut c, wda, &what);
        told(&format!("port-probe: {what} open={} getfmt={code}", code_said(&reply)));
        if let Some(port) = port {
            told(&format!("port-probe: {what} portid=0x{port:08x}"));
        }
        if code == "0" {
            told(&format!("port-probe: {what} format reads back: {}", format_said(&format)));
            answered.push(what.clone());
        }
        if port.is_none() && code != "0" {
            continue;
        }
        match sent(&mut c, dpm, CLOSE_PORT, &[], REPLY) {
            Ok(reply) => {
                told_reply(&format!("port-probe {what} close"), &reply);
                told(&format!("port-probe: {what} closed with DPM ClosePort: result={}", code_said(&reply)));
            }
            Err(e) => told(&format!("port-probe: {what} could not be closed: {e:#}")),
        }
    }
    // What the run was for, on one line: which shape, if any, left a port the
    // modem would read the format of, and whether the reading before the loop
    // already answered, which would make that credit unearned.
    let found = if answered.is_empty() {
        String::from("no shape made GetDataFormat answer")
    } else {
        format!("GetDataFormat answered after {}", answered.join(", "))
    };
    let credit = if before == "0" {
        ", but it answered before any shape was tried too, so that says nothing of the shapes"
    } else {
        ""
    };
    Ok(format!("{} shape(s) tried; {found}{credit}", shapes.len()))
}

/// Tell the modem the format the port's packets are in, and check it took the
/// one asked for: a call whose format the modem changed carries nothing this
/// side can read.
fn data_format(services: &Services, channel: &Channel) -> Result<String> {
    let wda = services.endpoint(service::WDA)?;
    let mut c = services.client();
    let mut body = Vec::new();
    tlv(&mut body, 0x10, &[0x00]);
    // The aggregation both ways, the most a datagram may be and the most of
    // them an aggregation may hold, in the numbering the service describes.
    for (tag, value) in [
        (0x11u8, 2u32),
        (0x12, 9),
        (0x13, 9),
        (0x15, MAX_DATAGRAMS),
        (0x16, MAX_SIZE),
        (0x1b, MAX_DATAGRAMS),
        (0x1c, MAX_SIZE),
    ] {
        tlv(&mut body, tag, &value.to_le_bytes());
    }
    let mut info = Vec::new();
    info.extend_from_slice(&ENDPOINT_TYPE.to_le_bytes());
    info.extend_from_slice(&channel.endpoint.to_le_bytes());
    tlv(&mut body, 0x17, &info);
    let reply = ask(&mut c, wda, 0x0020, &body, CALL).context("WDA SetDataFormat")?;
    for (tag, wanted) in [(0x11u8, 2u32), (0x12, 9), (0x13, 9)] {
        let held = field(&reply, tag)
            .and_then(|v| <[u8; 4]>::try_from(v.get(..4)?).ok())
            .map(u32::from_le_bytes);
        ensure!(
            held == Some(wanted),
            "the modem took another data format than the one asked for: {tag:#04x} is {held:?}, not {wanted}"
        );
    }
    // The link layer protocol went out as `0x02` — raw-ip, the protocol this
    // side reads — and was never read back: a modem holding another one carries
    // packets this side cannot read, and a downlink that never arrives is what
    // that looks like from here. So the format is read back rather than
    // assumed, and what is sent is left exactly as it was.
    //
    // The readback reads the TLV the service puts each value in: `0x10` is the
    // QoS format and `0x11` the link layer protocol. Reading `0x10` for the
    // protocol said the QoS byte as one, so a port set to raw-ip read back as
    // "0x00, unknown" — a fault in this reading, not in the port.
    //
    // A readback that cannot be read is said and not fatal: the call is the
    // thing being dialed, and a modem that answers nothing here still carries
    // the uplink this run has today.
    let (link, qos) = match sent(&mut c, wda, 0x0021, &[], CALL) {
        Ok(reply) => {
            told_reply("WDA GetDataFormat", &reply);
            let held = |tag: u8| field(qmi::body(&reply), tag);
            let word = held(0x11)
                .and_then(|value| value.get(..4).and_then(|head| <[u8; 4]>::try_from(head).ok()))
                .map(u32::from_le_bytes);
            let qos = held(0x10).and_then(|value| value.first().copied());
            (link_said(word), qos_said(qos))
        }
        Err(e) => (format!("not read back ({e:#})"), String::from("not read back")),
    };
    Ok(format!(
        "the port takes {MAX_DATAGRAMS} datagrams of {MAX_SIZE} bytes at most, aggregated; read back, its link layer protocol is {link} and its QoS format is {qos}"
    ))
}

/// Bind the call's mux to the IPA endpoint.
///
/// This is the request a call is refused without: the modem will not start a
/// data call on a mux no port is bound to, and the refusal is what the last
/// run's `0x0020` was. So it is sent for every call, right before it.
fn bind_mux(services: &Services, channel: &Channel) -> Result<String> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    // Endpoint Info is the endpoint's type and its number, then the mux the
    // call rides: the same mux the link and the channel registration name.
    let mut info = Vec::new();
    info.extend_from_slice(&ENDPOINT_TYPE.to_le_bytes());
    info.extend_from_slice(&channel.endpoint.to_le_bytes());
    let mut body = Vec::new();
    tlv(&mut body, 0x10, &info);
    tlv(&mut body, 0x11, &[u8::try_from(MUX_ID).expect("the mux is one byte")]);
    ask(&mut c, wds, 0x00a2, &body, CALL).context("WDS BindMuxDataPort")?;
    Ok(format!("mux {MUX_ID} is bound to endpoint {}", channel.endpoint))
}

/// Ask the modem for IPv4 on the call, before it is started.
fn ip_family(services: &Services) -> Result<String> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    let mut body = Vec::new();
    tlv(&mut body, 0x01, &[IPV4]);
    ask(&mut c, wds, 0x004d, &body, REPLY).context("WDS SetIPFamily")?;
    Ok(String::from("the call is IPv4"))
}

/// The address, router, name servers and MTU the modem gave the call.
fn runtime_settings(services: &Services) -> Result<qmi::Runtime> {
    let wds = services.endpoint(service::WDS)?;
    let mut c = services.client();
    let mut body = Vec::new();
    tlv(&mut body, 0x10, &REQUESTED_SETTINGS.to_le_bytes());
    let reply =
        ask_told(&mut c, wds, 0x002d, &body, REPLY, "WDS GetRuntimeSettings").context("WDS GetRuntimeSettings")?;
    // The address this call is given has come out as a new one on every run,
    // and the only way to tell a modem that hands out such an address from a
    // reader that reads the wrong bytes is to hold the bytes it sent. The body
    // is said whole and in the order it came, since a TLV read off its own
    // boundary still parses and still names a number.
    told(&format!("WDS GetRuntimeSettings body: {}", hex::encode(&reply)));
    qmi::runtime(&reply).ok_or_else(|| {
        anyhow!(
            "the modem named no address or no router for the call, which is a call no packet comes back from: {}",
            qmi::described(&reply)
        )
    })
}

/// Make the link the call's packets ride on.
///
/// It hangs under the IPA link, which the driver leaves down until something
/// asks for it. The mux is the one the call's bind named and the channel is
/// registered under: a link made at another mux is handed no packet.
fn link(parent: &str, mtu: u32) -> Result<String> {
    let mut said = String::new();
    // A link left by an earlier run is taken away first: it rides a call that
    // no longer exists, and the kernel refuses a second link by that name.
    if rmnet::exists(LINK) {
        rmnet::delete_link(LINK)?;
        said.push_str("took away the one an earlier run left, and ");
    }
    rmnet::create_link(LINK, parent, MUX_ID)?;
    rmnet::link_up(parent, None).with_context(|| format!("bring {parent} up, which the call rides under"))?;
    // The parent carries the modem's frames, so its mtu is raised where the
    // call's own would not fit under it and left alone where it already
    // does: lowering it would drop the frames the modem sends aggregated.
    // A change the driver will not take is said and not fatal, since the
    // call's packets are sized by the link's mtu and not by the parent's.
    let at = match rmnet::mtu(parent) {
        Some(held) if held >= mtu => format!("{parent} keeps its mtu of {held}"),
        _ => match rmnet::link_up(parent, Some(mtu)) {
            Ok(()) => format!("{parent} takes an mtu of {mtu}"),
            Err(e) => format!("{parent} would not take an mtu of {mtu} ({e:#}), so it keeps its own"),
        },
    };
    rmnet::link_up(LINK, Some(mtu))?;
    Ok(format!("{said}{LINK} is made under {parent} at mux {MUX_ID}, up with an mtu of {mtu}, and {at}"))
}

/// Give the link the address the modem gave the call, in the network the
/// modem's mask marks out.
fn address(settings: &qmi::Runtime) -> Result<String> {
    let prefix = rmnet::prefix(settings.mask)
        .ok_or_else(|| anyhow!("the mask the modem gave is not one: {}", settings.mask))?;
    rmnet::add_address(LINK, settings.address, prefix)?;
    Ok(format!("{LINK} holds {}/{prefix}", settings.address))
}

/// Programme the kernel's IPA channel for the link, which is what hands the
/// call's packets to it.
///
/// The aggregation and the formats are the channel's own, and the driver
/// answers `EINVAL` for both where it holds that programming already — a
/// second dial in the same boot starts from exactly that state. That answer is
/// only read that way where the kernel shows the channel's own CONS pipe: where
/// the driver's counters name none, the ingress side was never set up and the
/// `EINVAL` is the failure it looks like, which the answer itself refuses on.
/// The mux registration is the one that has to succeed: without it the packets
/// are handed to a link that is not there, and the call carries nothing.
///
/// Each of the three answers is said on its own line in the kernel's log, the
/// link's coalescing feature is turned on before them, and what the driver's
/// own counters hold of `con_clnt_bmap` is said after them. That is the whole
/// of what a call whose downlink carries nothing is read against; nothing of
/// it is concluded here.
fn programme(ipa: &str) -> Result<String> {
    // An answer read as the programming being held already rests on what the
    // kernel shows of the channel, so that is said with it: the run that reads
    // the log back has the counters the reading was made from on the same
    // line, not a word about an errno.
    let held = |answer: &rmnet::Answer| match (&answer.evidence, answer.already) {
        (Some(evidence), true) => format!(" (which it held already: {evidence})"),
        (_, true) => String::from(" (which it held already)"),
        _ => String::new(),
    };
    // The driver only coalesces what the modem sends where the link carries
    // the feature that says it can be, and this link is made without it. A
    // link without it gets an ingress pipe with no coalescing at all, and one
    // the driver never names to the modem, so it is turned on before the pipe
    // is asked for, and a refusal of it does not stop the dial.
    if std::env::var("SKYWARD_IPA_NO_GRO_HW").is_ok() {
        logged(
            "rx-gro-hw: the run asked for it to be left off, so the ingress pipe is the plain consumer one and not the coalescing one",
        );
    } else {
        match rmnet::enable_rx_gro_hw(ipa) {
            Ok(said) => logged(&format!("rx-gro-hw: {said}")),
            Err(e) => logged(&format!(
                "rx-gro-hw: could not be turned on ({e:#}), so the ingress pipe is set up without coalescing"
            )),
        }
    }
    let formats = rmnet::ipa(ipa, [rmnet::IPA_FORMATS, INGRESS_FORMATS, MAX_SIZE, MAX_DATAGRAMS, 0, 0])?;
    logged(&format!("request {} answered {:#x}{}", rmnet::IPA_FORMATS, formats.words[1], held(&formats)));
    // The clients the driver holds for the channel, as its own file writes
    // them. That file is counters only and never names a pipe, so this is said
    // as the driver wrote it and nothing is read out of it.
    let bmap = rmnet::stats()
        .as_deref()
        .and_then(|stats| stats.lines().find(|line| line.contains("con_clnt_bmap")))
        .map(|line| line.trim().to_string())
        .unwrap_or_else(|| String::from("con_clnt_bmap not present"));
    logged(&format!("ipa/stats: {bmap}"));
    let mut words = [rmnet::IPA_REGISTER, u32::from(MUX_ID), 0, 0, 0, 0];
    let mut name = [0u8; 16];
    ensure!(LINK.len() < name.len(), "{LINK} is too long a name for the driver to be handed");
    name[..LINK.len()].copy_from_slice(LINK.as_bytes());
    for (at, word) in name.chunks(4).enumerate() {
        words[2 + at] = u32::from_ne_bytes(word.try_into().expect("four bytes"));
    }
    // The modem's uplink filter rules arrive over QMI shortly after the call is
    // up, and they are given a moment to arrive before the request that
    // installs them: the driver installs them only at the moment a pipe is asked
    // for and never asks again, so a request sent before they are there is one
    // the uplink is lost for. The wait is bounded and the run goes on either
    // way, so a modem that never sends them costs the wait and no more.
    let mark = rmnet::log_mark();
    settle_for_uplink_rules();
    let registered = rmnet::ipa(ipa, words)?;
    logged(&format!("request {} answered {:#x}", rmnet::IPA_REGISTER, registered.words[1]));
    // The register request is where the driver says whether it holds them: it
    // prints one line there where they have arrived and nothing of the sort
    // where they have not, so that line is what the request after it is read
    // against.
    let held_rules = rmnet::log_says_since(mark, rmnet::UPLINK_RULES_SAID);
    logged(&format!(
        "uplink rules: the driver {} the modem's filter rules when the link was registered, so the request that installs them is {}",
        if held_rules { "held" } else { "did not hold" },
        if held_rules { "sent with them in hand" } else { "sent anyway, and the uplink is not expected to carry" }
    ));
    // The egress format is the last of the four, and it goes out as a V2
    // request. The older one is answered without the pipe being made on a
    // platform the driver reports as APQ, and the answer says nothing of it:
    // what that leaves behind is a link handing packets to an endpoint that was
    // never configured, which the driver logs as "pipe 2 not valid" and which
    // reads from here as a call that sends and never has a packet arrive.
    let pipe = rmnet::ipa_egress_v2(ipa)?;
    logged(&format!(
        "request {} is sent as a v2 request, and the driver says the uplink's pipe is {}",
        rmnet::IPA_AGGREGATION,
        match pipe {
            rmnet::PIPE_SUCCESS => String::from("set up"),
            rmnet::PIPE_EXISTS => String::from("already there"),
            rmnet::PIPE_FAILURE => String::from("not set up"),
            other => format!("in a state this does not know ({other})"),
        }
    ));
    Ok(format!(
        "formats {:#x}{}, mux {} is registered on {LINK}, and the uplink's pipe is {} ({pipe})",
        formats.words[1],
        held(&formats),
        registered.words[1],
        match pipe {
            rmnet::PIPE_SUCCESS => "set up",
            rmnet::PIPE_EXISTS => "already there",
            rmnet::PIPE_FAILURE => "not set up",
            _ => "in an unknown state",
        }
    ))
}

/// How long the modem's uplink filter rules are given to arrive, in
/// milliseconds, before the request that installs them is sent.
///
/// The rules are the modem's own: they come over QMI once the call is up, and
/// nothing on this side can make them come sooner. The register request is sent
/// first and prints a line where they were already held, so the wait after it
/// is only a margin on top of an answer that has already been given.
const UPLINK_RULES_SETTLE_MS: u64 = 500;

/// Give the modem's uplink filter rules a moment, having registered the link.
///
/// The register request is what the margin is measured against: it is the
/// request that prints whether the driver held the rules at that instant, and
/// the egress request that installs them is sent after it. A modem that never
/// sends them costs this margin and no more — the dial goes on either way.
fn settle_for_uplink_rules() {
    std::thread::sleep(std::time::Duration::from_millis(UPLINK_RULES_SETTLE_MS));
}

/// Write the two catch-all rules the downlink needs into the IPA's own filter
/// table, one per address family, and say what the driver answered.
///
/// The filter table is the one of the IPA's three that the kernel never
/// writes. The headers and the default WAN routing table are made when the
/// data path is programmed, but the rule that hands a downlink packet into
/// that routing table at all is IPACM's on a phone with its own system
/// running, and a recovery has no IPACM. So the two rules are sent from here,
/// on the pipe the downlink arrives by — the client holding that pipe is
/// looked for rather than written down — and the routing table they name is
/// looked up before a rule is sent: a run whose tables were never made ends
/// there rather than pointing a rule at nothing.
///
/// Nothing of the kernel's is touched: no header, no routing table, and no
/// module. The only thing added is a rule of this run's own.
fn flt() -> Result<String> {
    // The reading taken before the rules go in is dumped from under debugfs,
    // which the bring-up above mounts; a run that stopped before that step
    // would otherwise have no table to read back.
    let _ = mount_debugfs();
    ipa::install(ipa::flt_ep())
}

/// Try a v4 rule on the pipe of every client the driver says holds one, and
/// say what each answer was — the reading [`ipa::probe_rules`] takes, for a
/// run that asked for it with `--flt-probe`.
///
/// It guesses no pipe of its own and takes back what it puts in, so the rules
/// the run installs afterwards are counted against the table it found.
fn flt_probe_rules() -> Result<String> {
    // Same as above: the counts are dumped from under debugfs, which the
    // bring-up above mounts.
    let _ = mount_debugfs();
    ipa::probe_rules()
}

/// Only write those two rules, for a phone whose call is already up: it asks
/// the modem nothing, starts nothing, and takes nothing away.
///
/// This is what a run that lost its downlink is retried with, so that the
/// call it rides on is not dialed again to find out whether the rules are
/// what it was missing. `ep` is the client whose pipe they are installed on,
/// where a run names one of its own; without one the client holding the
/// downlink's pipe is looked for.
pub fn flt_only(ep: Option<u32>) -> Result<()> {
    let _ = mount_debugfs();
    let done = ipa::install(ep);
    match &done {
        Ok(said) => told(&format!("ipa-flt: {said}")),
        Err(e) => told(&format!("ipa-flt: FAILED: {e:#}")),
    }
    done.map(|_| ())
}

/// Say what the driver's own counters hold and what the kernel said of the
/// modem's handshake with it, which are the two readings a call that carries
/// nothing is judged by.
///
/// The counters are printed whole, since what this picks out of them is a
/// guess at the names another kernel gives the same readings; what it picks
/// out is said again on the step's own line, so that the run that reads the
/// log back has the counts it is judged by beside the step it stopped at.
/// `label` says which reading of the run this is: the run takes one before the
/// channel is programmed and one after, and the two only say something against
/// each other.
fn ipa_stats(label: &str) -> Result<String> {
    // The counters are read from under debugfs, which the bring-up above
    // mounts; this is what makes the reading possible in a run that stopped
    // before that step, where the folder would otherwise be missing.
    let _ = mount_debugfs();
    let counters = rmnet::stats();
    match &counters {
        Some(text) => {
            println!("ipa-stats {label}: {} holds {} lines", rmnet::IPA_STATS, text.lines().count());
            for line in text.lines() {
                println!("  {line}");
            }
        }
        None => println!("ipa-stats {label}: {} could not be read, or holds nothing", rmnet::IPA_STATS),
    }
    let watched: Vec<String> = counters
        .as_deref()
        .map(rmnet::counters)
        .unwrap_or_default()
        .into_iter()
        .filter(|(name, _)| is_watched(name))
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    let handshake = handshake();
    println!(
        "ipa-stats {label}: the kernel log holds {} line(s) naming the handshake, searched for {}",
        handshake.len(),
        HANDSHAKE_WORDS.join(", ")
    );
    for line in &handshake {
        println!("ipa-stats {label}: the kernel log says: {line}");
    }
    let cons = match counters.as_deref().map(rmnet::cons_named) {
        Some(true) => "names the CONS pipe",
        Some(false) => "names no CONS pipe",
        None => "could not be read, so nothing is said of the CONS pipe",
    };
    let mut said = format!(
        "{} {cons}, holding {}",
        rmnet::IPA_STATS,
        if watched.is_empty() { String::from("no reading this knows") } else { watched.join(" ") }
    );
    said.push_str(&match handshake.last() {
        Some(line) => format!(
            "; the kernel log's {} line(s) on the modem's handshake end: {line}",
            handshake.len()
        ),
        None => format!(
            "; the kernel log says nothing of the modem's handshake with the driver, over {} word(s) of it",
            HANDSHAKE_WORDS.len()
        ),
    });
    Ok(said)
}

/// Whether a reading is one the data path is judged by: what the two
/// directions of it moved, and what the two pipes behind them did.
fn is_watched(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["hw_tx", "hw_rx", "tx_compl", "rx_compl", "wan_rx", "wan_tx", "cons", "prod", "drop"]
        .iter()
        .any(|word| lower.contains(word))
}

/// The words the kernel writes when the modem and the driver handshake: the
/// indication the driver sends the modem of the pipes it made, the rule count
/// the modem sets on the driver — the gate a downlink waits behind — and the
/// rest of what that exchange is said of, from the IPA's own micro-controller
/// down to the ring the downlink is read off.
///
/// The list is read widely on purpose: a handshake the kernel says in words
/// that are not these would read as one that never happened, which is the one
/// finding that would send the next run looking in the wrong place.
const HANDSHAKE_WORDS: [&str; 12] = [
    "register to ipa",
    "num_q6_rules",
    "endp_desc",
    "ipa3_qmi",
    "ipa_uc",
    "gsi",
    "mhi",
    "mtu",
    "handshake",
    "ipa_rm",
    "ep_type",
    "ipa_ep",
];

/// The lines the kernel wrote of the modem's handshake with the IPA driver: the
/// indication the driver sends the modem of the pipes it made, and the rule
/// count the modem sets on the driver, which is the gate a downlink waits
/// behind. A handshake that never happened leaves nothing here at all, which
/// is itself the finding — but only if what was searched for is said with the
/// lines, so that a quiet log can be told from a narrow search.
fn handshake() -> Vec<String> {
    let Ok(log) = skyward_sys::kernel_log() else {
        return Vec::new();
    };
    log.lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            HANDSHAKE_WORDS.iter().any(|word| lower.contains(word))
        })
        .map(|line| line.trim().to_string())
        .collect()
}

/// Send everything the link does not know where else to go through the
/// modem's router, behind whatever a Wi-Fi link holds.
fn route(settings: &qmi::Runtime) -> Result<String> {
    let said = rmnet::add_default_route(LINK, settings.gateway, METRIC)?;
    Ok(format!("the default route goes {said} on {LINK} at metric {METRIC}, behind a Wi-Fi link's own"))
}

/// Point the resolver at the call's name servers, where nothing else holds it.
///
/// A Wi-Fi link that is up owns the resolver for as long as it is: its
/// carrier comes up before its address and its default route do, so waiting
/// for the association to finish would rewrite the file twice over on every
/// one of them. The cost is a carrier that comes up and never gets an address
/// keeping the call's name servers out; that is cheaper than rewriting it.
///
/// A file that cannot be written is said and not fatal: the call is up and
/// carries packets either way, and this is the last step of the run.
fn resolv(wifi: Option<&str>, servers: &[Ipv4Addr]) -> Result<String> {
    if let Some(wifi) = wifi.filter(|name| carrier(name)) {
        return Ok(format!("{wifi} holds the resolver, so {RESOLV} is left as it is"));
    }
    ensure!(!servers.is_empty(), "the modem named no name server for the call");
    let mut text = String::new();
    for server in servers.iter().take(2) {
        text.push_str(&format!("nameserver {server}\n"));
    }
    match std::fs::write(RESOLV, &text) {
        Ok(()) => Ok(format!("{RESOLV} names the call's {} name server(s)", servers.len().min(2))),
        Err(e) => Ok(format!("{RESOLV} could not be written ({e}), so the call's name servers are not in it")),
    }
}

/// Whether an interface's carrier is up, which is the first thing a Wi-Fi
/// association raises and the last it takes down.
fn carrier(interface: &str) -> bool {
    std::fs::read_to_string(format!("/sys/class/net/{interface}/carrier")).map(|carrier| carrier.trim() == "1").unwrap_or(false)
}

// ---------------------------------------------------------------------------
// What the pages show of the modem, and what they ask of it.
//
// The pages run on the thread that draws them, so nothing here makes them
// wait on the modem: the modem is worked on a thread of its own, which keeps a
// snapshot of how far it has come and what it found, and the pages read that
// snapshot once a second. The snapshot is plain data — no QMI type, no socket
// — so a page shows mobile data whether the modem is up or not, and whether
// this run dialled the call or a run of the CLI did before the pages came up.
// ---------------------------------------------------------------------------

/// One card, as the pages show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardView {
    /// The slot the card is in: 1 or 2.
    pub slot: u8,
    /// The subscription a call on this card is bound to: the slot itself, on
    /// this phone.
    pub subscription: u8,
    /// The state UIM reports of the card: `ready`, `pin_required`,
    /// `puk_required`, `blocked` or `initializing`, and `absent` for a slot no
    /// card answered in.
    pub state: String,
    /// The PIN attempts the card has left, where its status names them.
    pub retries: Option<u32>,
    /// The network the card is of, as the SIM names itself, where it names one.
    pub operator: Option<String>,
    /// The serving network's MCC and MNC as digits, where the modem named them,
    /// which is what the pages name the carrier by.
    pub plmn: Option<String>,
    /// The signal in four bars, and in dBm, where the modem answered for it.
    pub bars: Option<u32>,
    pub dbm: Option<i32>,
    /// The radio the modem is registered on, as the pages write it.
    pub technology: String,
}

/// A card whose PIN the user has to enter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinNeeded {
    pub slot: u8,
    pub retries: Option<u32>,
    /// The card is blocked: only its PUK opens it.
    pub blocked: bool,
    /// The card wants its PUK.
    pub puk: bool,
}

/// How mobile data stands, as the pages show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// The phone has a modem: the configuration names one and the kernel has
    /// its subsystem.
    pub available: bool,
    /// A data call is asked for, up or not.
    pub enabled: bool,
    /// The kernel holds the call's link with an address on it.
    pub connected: bool,
    /// The phase the run is in: `off`, `starting`, `connecting`,
    /// `pin_required`, `puk_required`, `blocked`, `connected` or `failed`.
    pub state: String,
    /// What the run last said: its last step, or why it stopped.
    pub message: String,
    /// The cards, one for each slot the modem has.
    pub cards: Vec<CardView>,
    /// The slot the call is on, once it is up.
    pub active_slot: Option<u8>,
    /// The APN asked for, empty where none was.
    pub apn: String,
    /// The APN the call was dialled on, as the card named it.
    pub effective_apn: String,
    /// The address the call was given, and the interface it rides on.
    pub address: Option<String>,
    pub interface: Option<String>,
    /// The name servers the call was given, as the modem named them: empty
    /// while no call is up.
    pub dns: Vec<Ipv4Addr>,
    /// The card waiting for its PIN.
    pub pin_needed: Option<PinNeeded>,
}

/// The snapshot before anything has been read: no modem, nothing asked for.
const EMPTY_VIEW: View = View {
    available: false,
    enabled: false,
    connected: false,
    state: String::new(),
    message: String::new(),
    cards: Vec::new(),
    active_slot: None,
    apn: String::new(),
    effective_apn: String::new(),
    address: None,
    interface: None,
    dns: Vec::new(),
    pin_needed: None,
};

/// What the session last found, which the pages read.
static SNAPSHOT: Mutex<View> = Mutex::new(EMPTY_VIEW);
/// Whether a session holds the modem.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// What the pages ask the session, while there is one.
static COMMANDS: Mutex<Option<Sender<Command>>> = Mutex::new(None);
/// The configuration's modem, read once: every look at the pages asks for it,
/// and it is the same answer every time.
static MODEM: OnceLock<Option<Modem>> = OnceLock::new();

/// The configuration a run of the CLI reads by default, which is the one the
/// pages were started with.
const DEVICE_CONFIG: &str = "/skyward/device.toml";
/// How often the session looks again at the cards while it waits for one to be
/// ready, and at the link while the call is up.
const SESSION_POLL: Duration = Duration::from_secs(2);
/// The cards the modem has, by slot.
const SLOTS: [u8; 2] = [1, 2];

/// What the pages ask the session thread.
enum Command {
    /// Let the call go and end the thread.
    Stop,
    /// Enter the PIN of the card in this slot.
    Verify { slot: u8, pin: String },
    /// Dial the call again on this APN.
    Apn(String),
}

/// How mobile data stands now, as the pages read it once a second.
///
/// Nothing here asks the modem anything and nothing waits on it: the modem is
/// worked on the session's thread, which leaves what it found in the snapshot
/// this reads, and what the kernel holds of the link is read from `/sys` and
/// `/proc`. So the pages show mobile data whether the modem is up or not, and
/// a call a run of the CLI dialled before them shows too.
pub fn view() -> View {
    let mut view = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let modem = held_modem();
    view.available = modem.as_ref().is_some_and(|modem| instance(&modem.remoteproc).is_ok());
    let (interface, address) = modem.as_ref().map(|modem| current_link(&modem.interface_prefix)).unwrap_or_default();
    view.connected = address.is_some();
    view.interface = interface;
    view.address = address;
    // A call that is not up names no server: the ones the last one was given
    // are no use to whoever looks a name up.
    if !view.connected {
        view.dns.clear();
    }
    // With no session on, the link the kernel holds is all there is: a call a
    // run of the CLI left up shows as connected and on, and the call a session
    // let go shows as off once the session has gone.
    if !RUNNING.load(Ordering::Relaxed) {
        view.enabled = view.connected;
        view.state = String::from(if view.connected { "connected" } else { "off" });
        view.pin_needed = None;
    }
    view
}

/// The configuration's modem, read from the device's file the first time it is
/// asked for.
fn held_modem() -> Option<Modem> {
    MODEM.get_or_init(|| skyward_config::DeviceConfig::load(DEVICE_CONFIG).ok().and_then(|device| device.modem)).clone()
}

/// The interface the kernel holds a call on now, and the address it was given:
/// the link under the modem's own prefix with an address on it.
fn current_link(prefix: &str) -> (Option<String>, Option<String>) {
    for link in rmnet::links(prefix) {
        let held: Vec<String> = rmnet::addresses(&link.name).into_iter().map(|(address, prefix)| format!("{address}/{prefix}")).collect();
        if !held.is_empty() {
            return (Some(link.name), Some(held.join(" ")));
        }
    }
    (None, None)
}

/// Put what the session found in the snapshot the pages read.
///
/// The line the run last said is left as [`note`] put it: it is written from
/// the run's own steps, which this is not.
fn publish(view: &View) {
    let mut held = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    held.available = view.available;
    held.enabled = view.enabled;
    held.connected = view.connected;
    held.state = view.state.clone();
    held.cards = view.cards.clone();
    held.active_slot = view.active_slot;
    held.apn = view.apn.clone();
    held.effective_apn = view.effective_apn.clone();
    held.address = view.address.clone();
    held.interface = view.interface.clone();
    held.dns = view.dns.clone();
    held.pin_needed = view.pin_needed.clone();
}

/// Say something in place of the line the run last said: what a PIN's entry
/// answered, or why the run stopped.
fn tell(line: String) {
    SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).message = line;
}

/// Bring the modem up and dial the data call, on a thread of its own, and keep
/// the call until [`stop`] is called: the pages' switch turns this on.
///
/// `subscription` is the card the call is for, 1 or 2, and `apn` names the call
/// where the card's own APN is not to be read from the modem. What the run
/// finds goes into the snapshot [`view`] reads, so the pages show it as it
/// comes; nothing here makes a page wait.
pub fn start(subscription: u8, apn: Option<String>) -> Result<()> {
    let modem = held_modem().context("the configuration describes no modem, so there is nothing to dial with")?;
    ensure!(SLOTS.contains(&subscription), "{subscription} is not a card's slot");
    let mut commands = COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
    if commands.is_some() {
        return Ok(());
    }
    // A session that was told to stop and has not gone yet still holds the
    // modem: one more on top of it would fight it over the call, so the pages
    // are told to ask again rather than the call being asked for twice.
    ensure!(!RUNNING.load(Ordering::Relaxed), "the session that held the modem is still ending, so the call is not asked for again yet");
    let (tx, rx) = mpsc::channel();
    *commands = Some(tx);
    RUNNING.store(true, Ordering::Relaxed);
    let started = std::thread::Builder::new().name(String::from("cellular-session")).spawn(move || {
        hold_session(modem, subscription, apn, rx);
        RUNNING.store(false, Ordering::Relaxed);
        *COMMANDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    });
    match started {
        Ok(_) => Ok(()),
        Err(e) => {
            RUNNING.store(false, Ordering::Relaxed);
            *commands = None;
            Err(anyhow!("no thread to work the modem on: {e}"))
        }
    }
}

/// Let the call go: the session that holds it ends, and the link goes with it.
///
/// With no session on, what the kernel holds of the call is taken away, which
/// is how a call a run of the CLI left is ended from the pages.
pub fn stop() -> Result<()> {
    let commands = COMMANDS.lock().unwrap_or_else(|e| e.into_inner()).take();
    match commands {
        Some(tx) => {
            let _ = tx.send(Command::Stop);
            Ok(())
        }
        None => {
            if rmnet::exists(LINK) {
                rmnet::delete_link(LINK).context("take the call's link away")?;
            }
            Ok(())
        }
    }
}

/// How long the session that held the modem is waited for as it ends, before
/// the call on another card is given up on.
const LET_GO: Duration = Duration::from_secs(15);
/// How often it is looked at meanwhile.
const LET_GO_POLL: Duration = Duration::from_millis(100);

/// Dial the call on another card: the one the session holds is let go first,
/// since the modem carries one call at a time, and the card asked for is
/// dialled once the session that held the modem has ended.
///
/// A session takes a moment to let the modem go, which the pages are drawn
/// through: this works on a thread of its own, and what comes of it shows in
/// the snapshot [`view`] reads, as everything else the session does.
pub fn switch_card(subscription: u8, apn: Option<String>) -> Result<()> {
    ensure!(SLOTS.contains(&subscription), "{subscription} is not a card's slot");
    let started = std::thread::Builder::new().name(String::from("cellular-switch")).spawn(move || {
        if let Err(e) = let_go() {
            told(&format!("the call was not moved to the card in slot {subscription}: {e:#}"));
            failed(view(), &e);
            return;
        }
        told(&format!("dialling the call on the card in slot {subscription}"));
        if let Err(e) = start(subscription, apn) {
            failed(view(), &e);
        }
    });
    match started {
        Ok(_) => Ok(()),
        Err(e) => Err(anyhow!("no thread to change the card on: {e}")),
    }
}

/// Let the call the session holds go, and wait until the session that held
/// the modem has ended: one asked for on top of another is refused, and the
/// link a run of the CLI left is taken away with nothing to wait for.
fn let_go() -> Result<()> {
    stop()?;
    let until = Instant::now() + LET_GO;
    while RUNNING.load(Ordering::Relaxed) {
        ensure!(Instant::now() < until, "the session that held the modem has not ended in {} s", LET_GO.as_secs());
        std::thread::sleep(LET_GO_POLL);
    }
    Ok(())
}

/// Dial the call on another APN: one that is up is dialled again on it, and
/// with nothing dialling the name is kept for the next call.
pub fn set_apn(subscription: u8, apn: String) -> Result<()> {
    SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).apn = apn.clone();
    let commands = COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
    match commands.as_ref() {
        Some(tx) => tx.send(Command::Apn(apn)).map_err(|_| anyhow!("the session that held the modem is gone")).map(|_| ()),
        None => {
            drop(commands);
            start(subscription, Some(apn))
        }
    }
}

/// Enter the card's PIN in `slot`, and say how many tries it has left.
///
/// A wrong PIN is counted against the card, so this is offered once: the
/// answer of a refusal is the tries it has left, and nothing retries it here.
pub fn verify_pin(slot: u8, pin: &str) -> Result<String> {
    let services = Services::wait(&[service::UIM], &[service::UIM], SERVICES).context("open a QRTR socket to the modem's UIM service")?;
    verify(&services, slot, pin)
}

/// Enter the PIN of the card in `slot`, on the client `services` holds.
fn verify(services: &Services, slot: u8, pin: &str) -> Result<String> {
    ensure!(
        (4..=8).contains(&pin.len()) && pin.bytes().all(|byte| byte.is_ascii_digit()),
        "a PIN is four to eight digits, and nothing of it is said here"
    );
    let cards = card_status(services).context("UIM GetCardStatus")?;
    let card = cards.iter().find(|card| card.slot == slot).with_context(|| format!("the card status names no card in slot {slot}"))?;
    let tries = unlock(services, card, &Pin::held(pin))?;
    Ok(format!("unlocked, {tries} tries left"))
}

/// Send a PIN the pages typed to the card in `slot`, on the thread that holds
/// the modem where there is one and on a thread of its own otherwise. What it
/// answers is left in the snapshot for the pages to read, so the pages are
/// never made to wait on the modem's reply.
pub fn submit_pin(slot: u8, pin: &str) {
    let commands = COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tx) = commands.as_ref()
        && tx.send(Command::Verify { slot, pin: pin.to_string() }).is_ok()
    {
        return;
    }
    drop(commands);
    let (slot, mut pin) = (slot, pin.to_string());
    let started = std::thread::Builder::new().name(String::from("cellular-pin")).spawn(move || {
        let answer = verify_pin(slot, &pin);
        wipe(&mut pin);
        match answer {
            Ok(said) => tell(said),
            Err(e) => tell(format!("{e:#}")),
        }
    });
    if started.is_err() {
        tell(String::from("no thread to send the PIN on"));
    }
}

/// Overwrite a PIN where it lies, as [`Pin`] does when it is dropped.
fn wipe(text: &mut str) {
    // SAFETY: the text is owned here and goes out of scope next; zeros are
    // valid UTF-8, so the string stays one until it is dropped.
    unsafe {
        for byte in text.as_bytes_mut() {
            std::ptr::write_volatile(byte, 0);
        }
    }
}

/// What the session thread runs: the modem up, the card ready, the call up,
/// and the call kept until the pages ask it to stop.
fn hold_session(modem: Modem, subscription: u8, apn: Option<String>, rx: Receiver<Command>) {
    let mut view = View {
        available: true,
        enabled: true,
        state: String::from("starting"),
        apn: apn.clone().unwrap_or_default(),
        ..View::default()
    };
    publish(&view);
    // The modem, by the steps a run of the CLI takes: all of them are
    // idempotent, so a modem an earlier run brought up is found and left as it
    // is.
    let services = match bring_up(&modem) {
        Ok(services) => services,
        Err(e) => return failed(view, &e),
    };
    // Awake before anything is read of it: a modem in low power reads no card.
    if let Err(e) = online(&services) {
        return failed(view, &e);
    }
    // The card the call is bound to has to be ready, and one that wants its
    // PIN, its PUK or that is blocked is the user's to answer: the pages show
    // it while this waits, and a PIN typed there comes in here.
    let Some(slot) = await_card(&services, subscription, &mut view, &rx) else {
        return ended(view);
    };
    view.cards = card_views(&services, None, None);
    // The APN the card names is read once the data path is bound to it, so
    // that the name the call is dialled on is the card's own and not what was
    // said of where it was found.
    let mut named = apn.filter(|named| !named.is_empty());
    loop {
        view.state = String::from("connecting");
        view.enabled = true;
        view.pin_needed = None;
        publish(&view);
        if let Err(e) = bind(&services, u32::from(slot)) {
            return failed(view, &e);
        }
        let apn = match named.clone() {
            Some(named) => named,
            None => match resolve_apn(&services) {
                Ok(found) => bare_apn(&found),
                Err(e) => return failed(view, &e),
            },
        };
        // The name the user gave, if any, is what the pages name as theirs;
        // the one dialled is the card's own where none was given.
        view.effective_apn = apn.clone();
        view.cards = card_views(&services, Some(slot), Some(&network_read(&services)));
        publish(&view);
        let held = match connect(&modem, None, Some(&apn), u32::from(slot), None, false, false) {
            Ok(held) => held,
            Err(e) => return failed(view, &e),
        };
        // Up: what the call was given, and the card it is on.
        let (interface, address) = current_link(&modem.interface_prefix);
        view.state = String::from("connected");
        view.connected = true;
        view.active_slot = Some(slot);
        view.interface = interface;
        view.address = address;
        view.dns = held.dns.clone();
        view.effective_apn = held.apn.clone();
        view.cards = card_views(&held.services, Some(slot), Some(&network_read(&held.services)));
        publish(&view);
        tell(String::new());
        // Keep the call until the pages ask it to stop, reading the link and
        // the cards again as it stands: the card can be taken out, and the
        // link can go while the modem still holds the call.
        let again;
        loop {
            match rx.recv_timeout(SESSION_POLL) {
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    drop(held);
                    let _ = rmnet::delete_link(LINK);
                    return ended(view);
                }
                Ok(Command::Verify { slot: asked, pin }) => {
                    let answer = verify(&held.services, asked, &pin);
                    tell(match answer {
                        Ok(said) => said,
                        Err(e) => format!("{e:#}"),
                    });
                    continue;
                }
                Ok(Command::Apn(next)) => {
                    // The name the user gave, which the pages name as theirs
                    // while the call is dialled again on it.
                    view.apn = next.clone();
                    again = Some(next);
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            let (interface, address) = current_link(&modem.interface_prefix);
            view.cards = card_views(&held.services, Some(slot), Some(&network_read(&held.services)));
            if address.is_none() {
                // The call is gone from the kernel: nothing to keep any more.
                drop(held);
                view.connected = false;
                view.state = String::from("failed");
                view.interface = None;
                view.address = None;
                view.dns.clear();
                publish(&view);
                tell(String::from("the call's link is gone from the kernel, so the call is not up any more"));
                return ended_after_failure(view);
            }
            view.interface = interface;
            view.address = address;
            publish(&view);
        }
        // Another APN: the call this one holds goes, and the next is dialled.
        drop(held);
        let _ = rmnet::delete_link(LINK);
        named = again;
    }
}

/// Wait for the card the call is bound to to be ready, saying what each look
/// found in `view` and reading the PIN the pages type.
///
/// It gives back the slot of the card the call goes on, and nothing where the
/// pages asked the call to stop: the two cards are looked at together, and a
/// card that will not serve the call does not hold it up while the other one
/// is ready.
fn await_card(services: &Services, subscription: u8, view: &mut View, rx: &Receiver<Command>) -> Option<u8> {
    loop {
        match card_status(services) {
            Ok(cards) => {
                view.cards = slot_views(&cards, None, None);
                match picked(&cards, subscription) {
                    Pick::Ready(card) => return Some(card.slot),
                    Pick::Pin(card) => {
                        view.state = String::from("pin_required");
                        view.pin_needed = Some(PinNeeded {
                            slot: card.slot,
                            retries: Some(u32::from(card.retries)),
                            blocked: false,
                            puk: false,
                        });
                    }
                    Pick::Puk => {
                        view.state = String::from("puk_required");
                        view.pin_needed = Some(PinNeeded { slot: subscription, retries: tries_of(&cards, subscription).map(u32::from), blocked: false, puk: true });
                    }
                    Pick::Blocked => {
                        view.state = String::from("blocked");
                        view.pin_needed = Some(PinNeeded { slot: subscription, retries: tries_of(&cards, subscription).map(u32::from), blocked: true, puk: false });
                    }
                    Pick::Wait => {
                        view.state = String::from("starting");
                        view.pin_needed = None;
                    }
                }
            }
            // A status that cannot be read says nothing of the cards: a modem
            // in the middle of its own reset answers none, and the look after
            // this one is what says whether the card is there.
            Err(e) => {
                view.state = String::from("starting");
                view.pin_needed = None;
                tell(format!("{e:#}"));
            }
        }
        publish(view);
        match rx.recv_timeout(SESSION_POLL) {
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return None,
            Ok(Command::Verify { slot, pin }) => {
                let answer = verify(services, slot, &pin);
                tell(match answer {
                    Ok(said) => said,
                    Err(e) => format!("{e:#}"),
                });
            }
            Ok(Command::Apn(named)) => view.apn = named,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The session stopped before the call was asked for: nothing is asked for any
/// more.
fn ended(mut view: View) {
    view.enabled = false;
    view.connected = false;
    view.state = String::from("off");
    view.pin_needed = None;
    view.interface = None;
    view.address = None;
    view.dns.clear();
    publish(&view);
    tell(String::new());
}

/// The call went while it was being kept: it is not asked for again by itself,
/// and what went is what the pages show.
fn ended_after_failure(mut view: View) {
    view.enabled = false;
    view.pin_needed = None;
    publish(&view);
}

/// The session stopped on an error: what went wrong is what the pages show
/// under the switch.
fn failed(mut view: View, error: &anyhow::Error) {
    view.enabled = false;
    view.connected = false;
    view.state = String::from("failed");
    view.pin_needed = None;
    view.dns.clear();
    publish(&view);
    tell(format!("{error:#}"));
}

/// What the pages show of the cards, with what the modem says of the network
/// only for the card the call is on.
fn card_views(services: &Services, active: Option<u8>, serving: Option<&Serving>) -> Vec<CardView> {
    match card_status(services) {
        Ok(cards) => slot_views(&cards, active, serving),
        Err(_) => Vec::new(),
    }
}

/// One entry per slot the modem has, whatever answered: a slot no card
/// answered in is said as `absent` rather than left out, so that a phone with
/// two cards shows both.
fn slot_views(cards: &[Card], active: Option<u8>, serving: Option<&Serving>) -> Vec<CardView> {
    SLOTS
        .iter()
        .map(|&slot| match cards.iter().find(|card| card.slot == slot) {
            Some(card) => {
                let mut view = CardView {
                    slot,
                    subscription: slot,
                    state: card.state.to_string(),
                    retries: Some(u32::from(card.retries)),
                    ..CardView::default()
                };
                if active == Some(slot)
                    && let Some(serving) = serving
                {
                    view.plmn = serving.plmn.clone();
                    view.dbm = serving.dbm;
                    view.bars = serving.bars;
                    view.technology = serving.technology.clone();
                }
                view
            }
            None => CardView { slot, subscription: slot, state: String::from("absent"), ..CardView::default() },
        })
        .collect()
}

/// What the modem says of the network it serves, for the card the call is on.
#[derive(Default)]
struct Serving {
    plmn: Option<String>,
    dbm: Option<i32>,
    bars: Option<u32>,
    technology: String,
}

/// Ask the modem's network service what it serves and how strongly: read once
/// the data path is bound to a card, since the network the modem serves is the
/// bound card's. A reading the modem does not answer leaves its field out
/// rather than guessed at.
fn network_read(services: &Services) -> Serving {
    let mut serving = Serving::default();
    let Ok(nas) = services.endpoint(service::NAS) else { return serving };
    let mut c = services.client();
    if let Ok(reply) = sent(&mut c, nas, 0x0024, &[], REPLY)
        && said(&reply) == qmi::Outcome::Done
    {
        let body = qmi::body(&reply);
        if let Some(system) = field(body, 0x01) {
            serving.technology = radio_of(&system);
        }
        serving.plmn = field(body, 0x02).map(|plmn| plmn_of(&plmn)).filter(|plmn| !plmn.is_empty());
    }
    if let Ok(reply) = sent(&mut c, nas, 0x0020, &[], REPLY)
        && said(&reply) == qmi::Outcome::Done
        && let Some(dbm) = field(qmi::body(&reply), 0x01)
            .and_then(|info| info.iter().take(4).map(|b| i32::from(*b as i8)).find(|d| (-150..=-30).contains(d)))
    {
        serving.dbm = Some(dbm);
        serving.bars = Some(bars_of(dbm));
    }
    serving
}

/// The radio the serving system names, as the pages write it: the last of
/// those it lists, which is the one the modem is registered on.
fn radio_of(system: &[u8]) -> String {
    let count = system.get(4).copied().unwrap_or(0) as usize;
    let radios = system.get(5..5 + count).unwrap_or(&[]);
    match radios.last() {
        Some(0x0c) => "5G NR",
        Some(0x08) => "LTE",
        Some(0x09) => "TD-SCDMA",
        Some(0x05) => "UMTS",
        Some(0x04) => "GSM",
        Some(0x02) => "EVDO",
        Some(0x01) => "CDMA1X",
        _ => "",
    }
    .to_string()
}

/// The PLMN as its digits, which is what the pages name the network by: the
/// MCC and the MNC, each digit a nibble of the three bytes the modem sent, and
/// a nibble of 0xF saying the MNC has no more digits. Anything else is no PLMN
/// at all rather than a guess at one.
fn plmn_of(plmn: &[u8]) -> String {
    let mut digits = String::new();
    for byte in plmn.iter().take(3) {
        for nibble in [byte & 0x0f, byte >> 4] {
            if nibble == 0x0f {
                continue;
            }
            if nibble > 9 {
                return String::new();
            }
            digits.push(char::from(b'0' + nibble));
        }
    }
    if digits.len() != 5 && digits.len() != 6 {
        return String::new();
    }
    // A modem that has no network to name answers with zeros; MCC 000 is not a
    // country, so that is no PLMN either.
    if digits.bytes().all(|digit| digit == b'0') {
        return String::new();
    }
    digits
}

/// The signal in four bars, out of the dBm the modem gave: the thresholds the
/// stock status bar draws its bars at.
fn bars_of(dbm: i32) -> u32 {
    match dbm {
        d if d >= -75 => 4,
        d if d >= -85 => 3,
        d if d >= -95 => 2,
        d if d >= -105 => 1,
        _ => 0,
    }
}

/// The APN the card names, without what [`with_skipped`] said of where it was
/// found: the name the modem is asked to dial.
fn bare_apn(said: &str) -> String {
    said.split(", from ").next().unwrap_or(said).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_opens_only_on_a_registered_attached_serving_system() {
        // The serving system is registration, CS attach, PS attach, the
        // selected network, then the radio interfaces behind their count.
        assert!(registered(&[1, 0, 1, 4, 1, 8]));
        assert!(!registered(&[1, 0, 0, 4, 1, 8]), "registered but not attached is not attached");
        assert!(!registered(&[1, 0, 2, 4, 1, 8]), "the packet domain says detached");
        assert!(!registered(&[2, 0, 1, 4, 1, 8]), "searching is not registered");
        assert!(!registered(&[5, 0, 1, 4, 1, 8]), "roaming is not the state the call is gated on");
        assert!(!registered(&[1, 0]), "a serving system too short to say it is not a yes");
        assert!(!registered(&[]), "no serving system is not a yes either");
    }

    #[test]
    fn a_card_status_is_said_of_both_slots_on_one_line() {
        let cards = [
            Card { slot: 1, state: "initializing", retries: 0, universal: false },
            Card { slot: 2, state: "ready", retries: 3, universal: true },
        ];
        assert_eq!(cards_said(&cards), "slot 1 is initializing (0 tries); slot 2 is ready (3 tries)");
        assert_eq!(cards_said(&[]), "the card status names no card: nothing is in the phone");
    }
    #[test]
    fn the_card_the_call_is_bound_to_is_used_where_it_is_ready() {
        let found = watch(
            1,
            None,
            SIM_READY,
            || {
                Ok(vec![
                    Card { slot: 1, state: "ready", retries: 3, universal: false },
                    Card { slot: 2, state: "ready", retries: 3, universal: false },
                ])
            },
            |_, _| Ok(0),
        )
        .expect("both cards are ready");
        assert_eq!(found.subscription, 1, "two ready cards leave the call on the one it was bound to");
        assert!(!found.said.contains("the card is changed"), "nothing was changed: {}", found.said);
    }
    #[test]
    fn the_other_card_takes_the_call_where_the_bound_one_is_not_up() {
        let found = watch(
            1,
            None,
            SIM_READY,
            || {
                Ok(vec![
                    Card { slot: 1, state: "initializing", retries: 0, universal: false },
                    Card { slot: 2, state: "ready", retries: 3, universal: false },
                ])
            },
            |_, _| Ok(0),
        )
        .expect("the other card is ready");
        assert_eq!(found.subscription, 2, "the call goes on the card that is ready");
        assert!(found.said.contains("the card is changed"), "the switch is said and not silent: {}", found.said);
        assert!(found.said.contains("slot 2"), "the card in use is named: {}", found.said);
    }
    #[test]
    fn a_wait_with_no_card_ready_runs_out_and_says_both_slots() {
        let failed = watch(
            2,
            None,
            Duration::ZERO,
            || {
                Ok(vec![
                    Card { slot: 1, state: "initializing", retries: 0, universal: false },
                    Card { slot: 2, state: "initializing", retries: 0, universal: false },
                ])
            },
            |_, _| Ok(0),
        )
        .expect_err("neither card is ready");
        let said = format!("{failed:#}");
        assert!(said.contains("slot 2"), "the card the call waited on is named: {said}");
        assert!(said.contains("no other card is ready"), "the other card is said too: {said}");
        assert!(said.contains("slot 1 is initializing"), "both slots are said as they are: {said}");
    }
    #[test]
    fn a_card_that_wants_its_pin_is_never_put_on_the_call() {
        // The bound card wants its PIN and none is entered here: the run stops
        // rather than go on the other card, which is ready.
        let failed = watch(
            1,
            None,
            SIM_READY,
            || {
                Ok(vec![
                    Card { slot: 1, state: "pin_required", retries: 3, universal: false },
                    Card { slot: 2, state: "ready", retries: 3, universal: false },
                ])
            },
            |_, _| Ok(0),
        )
        .expect_err("the bound card wants its PIN");
        assert!(format!("{failed:#}").contains("wants its PIN"), "{failed:#}");

        // The other card wants its PIN: a card that is not ready is not taken
        // in its place either, and the wait runs out instead.
        let failed = watch(
            1,
            None,
            Duration::ZERO,
            || {
                Ok(vec![
                    Card { slot: 1, state: "initializing", retries: 0, universal: false },
                    Card { slot: 2, state: "pin_required", retries: 3, universal: false },
                ])
            },
            |_, _| Ok(0),
        )
        .expect_err("the other card wants its PIN");
        let said = format!("{failed:#}");
        assert!(!said.contains("the card is changed"), "no card was taken: {said}");
        assert!(said.contains("slot 2 is pin_required"), "the card is said as it is: {said}");
    }
    #[test]
    fn a_card_that_wants_its_puk_or_is_blocked_stops_the_call() {
        for state in ["puk_required", "blocked"] {
            let failed = watch(
                1,
                None,
                SIM_READY,
                || {
                    Ok(vec![
                        Card { slot: 1, state, retries: 0, universal: false },
                        Card { slot: 2, state: "ready", retries: 3, universal: false },
                    ])
                },
                |_, _| Ok(0),
            )
            .expect_err("the bound card will not serve the call");
            let said = format!("{failed:#}");
            let want = if state == "puk_required" { "wants its PUK" } else { "is blocked" };
            assert!(said.contains(want), "{said}");
            assert!(!said.contains("the card is changed"), "{said}");
        }
    }

    #[test]
    fn a_modem_that_leaves_running_under_the_wait_is_one_that_restarted() {
        let mut wait = Waiting::new(REGISTERING, Some(String::from("running")));
        assert!(wait.went_down(Some(String::from("running"))).is_none(), "a modem still running has not restarted");
        assert_eq!(wait.went_down(Some(String::from("crashed"))).as_deref(), Some("crashed"));
        assert!(wait.went_down(Some(String::from("crashed"))).is_none(), "the same state twice is one restart, not two");
        assert!(wait.went_down(Some(String::from("running"))).is_none(), "coming back is not a restart");
        assert_eq!(wait.went_down(None).as_deref(), Some("a node that cannot be read"), "a node that stops answering went too");
    }

    #[test]
    fn the_radio_mode_a_modem_reports_is_named() {
        assert_eq!(mode_name(0), "online");
        assert_eq!(mode_name(1), "low power");
        assert_eq!(mode_name(3), "offline");
        assert_eq!(mode_name(9), "unnamed", "a mode this phone's modem does not use is said as it is");
    }

    #[test]
    fn a_subsystem_is_found_by_its_whole_name_or_by_the_part_past_its_address() {
        assert!(named("4080000.remoteproc-mss", "4080000.remoteproc-mss"));
        assert!(named("remoteproc-mss", "4080000.remoteproc-mss"), "the address the node is at is dropped");
        assert!(!named("remoteproc-mss", "a3380000.remoteproc-soccp"));
        assert!(!named("soccp", "a3380000.remoteproc-soccp"), "the end of a name is not the name");
        assert!(!named("remoteproc", "4080000.remoteproc-mss"), "a part of a name is not the name");
    }

    #[test]
    fn a_serving_system_is_read_from_a_reply_that_carries_no_result_tlv() {
        // The reply the last run could not read: registration 0x02 searching,
        // CS 0x02, PS 0x02 detached, the selected network 0x00, one radio,
        // which is 0x00. It is a serving system, so the wait goes on.
        let system = [0x02, 0x02, 0x02, 0x00, 0x01, 0x00];
        assert!(serving_system(&system));
        assert_eq!(gate(&system), "registration=searching packet=detached");
        assert!(!registered(&system), "searching and detached never opens the gate");
        assert!(serving_system(&[1, 0, 1, 4, 1, 8]), "the registered one is one too");
        assert!(!serving_system(&[0x02, 0x02]), "too short to hold the fields it is read by");
        assert!(!serving_system(&[0x02, 0x02, 0x02, 0x00, 0x04, 0x08]), "the radios it counts are not all there");
        assert!(!serving_system(&[]), "no serving system at all");
    }

    #[test]
    fn a_kernel_line_is_about_the_ipa_only_where_the_word_is_whole() {
        assert!(mentions_ipa("[   77.16] rmnet_ipa: ipa-wan probe"));
        assert!(mentions_ipa("rmnet_ipa3 started initialization"));
        assert!(mentions_ipa("ipa_uc: UC READY"));
        assert!(mentions_ipa("ipa"));
        assert!(!mentions_ipa("the principal wrote nothing"), "the letters inside another word are not the IPA");
        assert!(!mentions_ipa("participant skipped"), "nor are the ones at its front");
        assert!(!mentions_ipa(""));
    }

    #[test]
    fn a_platform_name_is_the_ipas_where_it_names_both_rmnet_and_ipa() {
        assert!(for_ipa("soc:qcom,rmnet-ipa"));
        assert!(for_ipa("qcom,rmnet-ipa"));
        assert!(for_ipa("4080000.qcom,rmnet-ipa"), "the address it is at is part of the name");
        assert!(!for_ipa("qcom,rmnet_ctl"), "an rmnet name with no IPA in it is another driver");
        assert!(!for_ipa("ipa_fm"), "and an IPA name with no rmnet is another one too");
    }

    #[test]
    fn the_modules_load_after_the_ones_the_phone_says_they_want() {
        let at = std::env::temp_dir().join(format!("skyward-dep-{}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        let list = "kernel/rmnet_core.ko: kernel/rmnet_ctl.ko\nkernel/rmnet_ctl.ko:\nkernel/rmnet_shs.ko:\n";
        std::fs::write(at.join("modules.dep"), list).unwrap();
        // Named in the order the configuration had, which the phone refused:
        // `rmnet_core` wants `rmnet_ctl`, and it was named first.
        let wanted: Vec<String> = ["rmnet_core", "rmnet_ctl", "rmnet_shs"].iter().map(|name| name.to_string()).collect();
        let (order, noted) = load_order(&at, &wanted);
        assert_eq!(order, ["rmnet_ctl", "rmnet_core", "rmnet_shs"]);
        assert!(noted.is_none());
        std::fs::remove_dir_all(&at).unwrap();
    }

    fn probed_channel() -> Channel {
        Channel { link: "rmnet_ipa0", endpoint: ENDPOINT, pipes: PIPES, measured: true }
    }

    /// A WDA GetDataFormat response holding the TLVs a format is read from: the
    /// header is there to be skipped, and only the TLVs are read.
    fn format_reply(qos: Option<u8>, link: Option<u32>) -> Vec<u8> {
        let mut raw = vec![0x02, 0x00, 0x00, 0x21, 0x00, 0x00, 0x00];
        if let Some(qos) = qos {
            tlv(&mut raw, 0x10, &[qos]);
        }
        if let Some(link) = link {
            tlv(&mut raw, 0x11, &link.to_le_bytes());
        }
        raw
    }

    #[test]
    fn a_format_reply_is_read_for_the_tlv_the_service_puts_the_protocol_in() {
        // The service puts the QoS format in 0x10 and the link layer protocol
        // in 0x11, and 0x02 there is the raw-ip path this side reads.
        assert_eq!(format_said(&format_reply(Some(0), Some(2))), "qos 0x00, link 0x02 raw-ip");
        assert_eq!(format_said(&format_reply(None, Some(1))), "qos none, link 0x01 802.3");
        assert_eq!(format_said(&format_reply(None, Some(3))), "qos none, link 0x03 ethernet PDU");
        assert_eq!(format_said(&format_reply(None, None)), "qos none, link none");
        let unknown = format_said(&format_reply(None, Some(0x07)));
        assert!(unknown.contains("does not know"), "a value outside the numbering is said as one: {unknown}");
        // A reply that only carries the QoS format names no protocol at all,
        // which is what a readback that reads 0x10 alone would report as one.
        assert_eq!(format_said(&format_reply(Some(0x01), None)), "qos 0x01, link none");
    }

    #[test]
    fn the_link_layer_protocol_is_numbered_as_the_wda_service_numbers_it() {
        // libqmi's QmiWdaLinkLayerProtocol, in qmi-enums-wda.h: 0x00 unknown,
        // 0x01 802.3, 0x02 raw-ip, 0x03 ethernet PDU. There is no 802.11 in
        // this enum, so a reading that names 0x02 as 802.11 is reading the
        // numbering of a different service and says raw-ip is unreadable.
        assert_eq!(link_said(Some(0x00)), "0x00 unknown");
        assert_eq!(link_said(Some(0x01)), "0x01 802.3");
        assert_eq!(link_said(Some(0x02)), "0x02 raw-ip");
        assert_eq!(link_said(Some(0x03)), "0x03 ethernet PDU");
        assert_eq!(link_said(None), "none");
        for value in 0x00u32..=0x03 {
            let said = link_said(Some(value));
            assert!(!said.contains("802.11"), "{value:#04x} is not 802.11: {said}");
        }
    }

    #[test]
    fn the_value_set_data_format_sends_is_the_protocol_this_side_reads() {
        // 0x02 is what SetDataFormat puts in 0x11, so the enum is what decides
        // whether the bytes sent name raw-ip: a numbering that moved 0x02 off
        // raw-ip would have this side asking for a format it cannot carry.
        assert_eq!(link_said(Some(0x02)), "0x02 raw-ip");
    }

    #[test]
    fn a_qos_format_is_the_byte_the_service_puts_in_its_own_tlv() {
        assert_eq!(qos_said(Some(0x00)), "0x00");
        assert_eq!(qos_said(Some(0x01)), "0x01");
        assert_eq!(qos_said(None), "none");
    }

    #[test]
    fn an_open_reply_is_read_for_what_it_holds_and_not_for_a_port_id() {
        // The port mapper's open output is described as the operation result
        // and nothing else, so a reply holding only that is the answer rather
        // than a fault, and no port id is read out of it.
        let mut only_result = Vec::new();
        tlv(&mut only_result, 0x02, &[0, 0, 0, 0]);
        let said = held_beside(&only_result);
        assert_eq!(said, "the reply is its operation result and carries no other TLV");
        assert!(!said.contains("port id"), "an open reply is not read for a port id: {said}");
        // Anything the modem does put beside the result is named by tag and
        // length, so the next run knows what came back without the phone.
        let mut with_more = only_result.clone();
        tlv(&mut with_more, 0x10, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(held_beside(&with_more), "the reply carries 0x10 8B");
    }

    #[test]
    fn the_baseline_shape_is_the_bytes_the_dial_sends() {
        let shapes = port_shapes(&probed_channel());
        let baseline = &shapes[0];
        assert_eq!(baseline.name, "E", "the baseline is tried first: the rest are read against its answer");
        let mut sent = Vec::new();
        for (tag, value) in &baseline.tlvs {
            tlv(&mut sent, *tag, value);
        }
        // One hardware data port behind a one-byte count: the endpoint's type,
        // its number, and the two pipes behind it, little-endian.
        let mut wanted = vec![PORT_HARDWARE, 17, 0, 1];
        for word in [ENDPOINT_TYPE, ENDPOINT, PIPES.0, PIPES.1] {
            wanted.extend_from_slice(&word.to_le_bytes());
        }
        assert_eq!(sent, wanted, "a probe run must send the dial's own shape byte for byte");
    }

    #[test]
    fn every_candidate_shape_is_named_and_sized_as_it_is_sent() {
        let said: Vec<String> = port_shapes(&probed_channel()).iter().map(shape_said).collect();
        assert_eq!(
            said,
            [
                "E(0x11 17B)",
                "A(0x10 8B)",
                "B(0x10 9B)",
                "C(0x10 17B)",
                "D(0x10 8B+0x11 4B)",
                "F(0x10 10B)",
                "G(0x10 10B+0x11 17B+0x12 10B)",
            ],
            "the log's name for a shape is what was sent: a tag and a length per TLV"
        );
    }

    #[test]
    fn the_control_port_shape_is_the_pair_behind_an_empty_name() {
        let shapes = port_shapes(&probed_channel());
        let control = &shapes.iter().find(|shape| shape.name == "F").expect("the control-port shape is tried");
        let value = &control.tlvs[0].1;
        assert_eq!(control.tlvs[0].0, PORT_CONTROL);
        // The count, then a name that ends where its NUL does, then the pair.
        assert_eq!(value[0], 1, "one element");
        assert_eq!(value[1], 0, "an empty name is a NUL and nothing else");
        assert_eq!(&value[2..6], &ENDPOINT_TYPE.to_le_bytes());
        assert_eq!(&value[6..10], &ENDPOINT.to_le_bytes());
    }
}

