//! The two rules the downlink needs in the IPA's own filter table.
//!
//! A call's packets are routed by the IPA's three tables. Two of them the
//! kernel makes by itself when the data path is programmed: the headers, and
//! the default WAN routing table `ipa_dflt_wan_rt`, whose own rules point at
//! the pipe the apps read the downlink from. The third — the filter table,
//! which is what sends a packet into that routing table at all — the kernel
//! never writes, because on a phone with its own system running it is IPACM
//! that writes it. A recovery has no IPACM, so the two catch-all rules that
//! point at the default WAN routing table are sent from here, one per address
//! family, through the driver's own control device.
//!
//! Nothing here creates a table, changes one, or removes a module: the
//! headers and the routing tables are the kernel's, and the only thing added
//! is a rule or two of this module's own: the filter rule `del` takes back out
//! again, and, where the driver takes it, one routing rule ahead of the rules
//! a default table already holds.
//!
//! What a table holds is not read from its file under debugfs: a read of one
//! writes the whole table into the kernel's log and answers with no bytes at
//! all, so the reading is taken from the log's own tail afterwards. The log is
//! never cleared to take one — it holds the only record of everything else
//! that went wrong in this boot.
//!
//! The layout of everything sent through the device is the kernel's own
//! `include/uapi/linux/msm_ipa.h`, copied field for field; the sizes and
//! offsets asserted at the bottom of this file were printed from that header
//! by a C compiler, not counted by hand.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail, ensure};

/// The driver's control device, which is what every request below goes to.
const IPA_DEVICE: &str = "/dev/ipa";

/// The ioctl numbers, as the kernel's own `_IOWR`/`_IOR` macros fold them:
/// the direction in the top two bits, the size of the pointer the macro was
/// given in the next fourteen, the magic `0xcf` below that, and the request
/// number at the bottom. Each is written with the request number it was
/// folded from, so that a kernel whose numbering moved is found by reading
/// this rather than by watching a call lose its downlink.
const IPA_IOC_ADD_FLT_RULE: u64 = 0xc008_cf04; // _IOWR(0xcf, 4, struct ipa_ioc_add_flt_rule *)
const IPA_IOC_DEL_FLT_RULE: u64 = 0xc008_cf05; // _IOWR(0xcf, 5, struct ipa_ioc_del_flt_rule *)
const IPA_IOC_ADD_RT_RULE: u64 = 0xc008_cf02; // _IOWR(0xcf, 2, struct ipa_ioc_add_rt_rule *)
const IPA_IOC_GET_RT_TBL: u64 = 0xc008_cf0d; // _IOWR(0xcf, 13, struct ipa_ioc_get_rt_tbl *)
const IPA_IOC_PUT_RT_TBL: u64 = 0x4004_cf0e; // _IOW(0xcf, 14, uint32_t)
const IPA_IOC_QUERY_EP_MAPPING: u64 = 0x8004_cf21; // _IOR(0xcf, 33, uint32_t)
const IPA_IOC_GET_HDR: u64 = 0xc008_cf13; // _IOWR(0xcf, 19, struct ipa_ioc_get_hdr *)
const IPA_IOC_PUT_HDR: u64 = 0x4004_cf14; // _IOW(0xcf, 20, uint32_t)

/// The longest name a table can be given.
const IPA_RESOURCE_NAME_MAX: usize = 32;

/// The routing table the kernel makes for the downlink: its own rules send
/// what it routes to the pipe the apps read the call from.
pub const WAN_RT_TABLE: &str = "ipa_dflt_wan_rt";

/// The two address families, numbered as the driver numbers them.
pub const V4: u32 = 0;
pub const V6: u32 = 1;

/// Pass the packet to the routing table the rule names, which is what a
/// catch-all rule for the downlink is for.
///
/// The number is the driver's `enum ipa_flt_action`, which has four members and
/// maps one for one onto the hardware's action field: routing is 0, source NAT
/// 1, destination NAT 2, and the exception path 3. This rule is built to name a
/// routing table, so it is 0; the validator refuses an exception rule that names
/// a table index at all, and an exception rule would hand the packet to the
/// endpoint's default output pipe instead of to the table the run installed.
///
/// A working Android on this phone holds a single rule on the same endpoint with
/// 3 and no table index, so it delivers the downlink through the default pipe
/// rather than through a table. That is a different design from this file's, and
/// worth trying only once packets are known to arrive.
const IPA_PASS_TO_ROUTING: u32 = 0;

/// The exception path: the packet goes to the endpoint's own output pipe
/// rather than to a table, so a rule naming it needs no table at all.
const IPA_PASS_TO_EXCEPTION: u32 = 3;

/// The driver's own clients, by the numbers it gives them. The names are the
/// header's, not this module's: a rule is installed on the pipe of one of
/// them, and which one carries the downlink is the one thing about this file
/// that a device has to answer.
pub const APPS_WAN_PROD: u32 = 34;
pub const APPS_WAN_CONS: u32 = 35;
/// The client the driver builds the downlink's ingress pipe for instead, once
/// hardware coalescing is on for the link: `NETIF_F_GRO_HW` makes the driver
/// override the client it was about to use (`rmnet_ipa.c:1800-1804`), and the
/// default pipe the other one would have carried is not made at all.
pub const APPS_WAN_COAL_CONS: u32 = 95;
pub const Q6_WAN_PROD: u32 = 52;
/// The client the uplink's packets leave by, on the modem's side.
pub const Q6_WAN_CONS: u32 = 53;

/// The routing table this module makes for the uplink.
///
/// The kernel makes none: the only table it builds is the downlink's, and the
/// rules that fill the uplink's belong to IPACM on a phone with its own system
/// running. A recovery has no IPACM, so the table is made here by naming it —
/// the driver creates a table the first time a rule names one that is not there
/// (`ipa_rt.c:1161`, `__ipa_add_rt_tbl` inside `__ipa_add_rt_rule`).
pub const UL_RT_TABLE: &str = "ipa_dflt_wan_ul_rt";

/// The file the driver lists its registered clients in, one a line, each with
/// the pipe it was given. It is the only reading that says which ingress pipe
/// the driver actually built: a lookup by client answers from a static table
/// and gives both of the downlink's clients a pipe whether one was made or
/// not.
const PM_STATS: &str = "/sys/kernel/debug/ipa/pm_stats";

/// The header the driver inserts on the downlink, by the name it registers it
/// under. A routing rule names its handle, and a rule naming none asks for a
/// packet with no header at all, which the link's own rmnet cannot read.
const QMAP_HDR: &str = "ipa_qmap_hdr";

/// The pipe the modem's downlink arrives on.
///
/// The routing table the rules name is the one whose own rules end at
/// `APPS_WAN_CONS`, so the rules belong on the pipe the downlink arrives by
/// and not on the one the uplink leaves by: a catch-all on the uplink's pipe
/// would send every packet the apps send back to the apps.
///
/// This is a pipe and not a client, because the client's number is the
/// driver's own and the downlink's is not one of the three the header names.
/// A rule put on the uplink's client was refused by the driver on the phone
/// this was learned on (`ep not connected`), so the two are different tables
/// and only one of them is where the downlink can be filtered.
pub const DOWNLINK_PIPE: i32 = 10;

/// The highest client number the probe asks the driver about.
const CLIENT_CANDIDATES: u32 = 63;

/// Where the rules go when no client holds the downlink's pipe.
///
/// It is the uplink's client, which is where the rules went before the
/// downlink's was looked for: a run that cannot find its pipe still installs
/// something rather than stopping, and says which one it used.
pub const FLT_EP_DEFAULT: u32 = Q6_WAN_PROD;

/// The client a run names of its own, if it names one.
///
/// A run can name one because the pipe a rule belongs on is the one thing
/// here that a device has to answer, and a run may know better than the
/// probe. Naming one skips the probe altogether.
pub fn flt_ep() -> Option<u32> {
    std::env::var("SKYWARD_IPA_FLT_EP")
        .ok()
        .and_then(|named| named.trim().parse().ok())
}

/// Which client holds the downlink's pipe, out of the clients that answered
/// with a pipe at all.
///
/// Pure, so that the choice can be tested without a driver behind it: what a
/// driver answers is a list of pairs, and the answer here is the one pair
/// whose pipe is the downlink's.
fn downlink_client(found: &[(u32, i32)]) -> Option<u32> {
    found.iter().find(|(_, pipe)| *pipe == DOWNLINK_PIPE).map(|(client, _)| *client)
}

/// Ask the driver for the pipe of every candidate client, and write the ones
/// that hold one to the log in one line.
///
/// Most numbers answer with no pipe at all, which is not a failure: the
/// driver refuses the ones it has no client for, and only the ones it has are
/// of any interest here.
fn probe_clients(ipa: &Ipa) -> Vec<(u32, i32)> {
    let mut found = Vec::new();
    let mut said = Vec::new();
    for candidate in 0..=CLIENT_CANDIDATES {
        let pipe = ipa.pipe_of(candidate).unwrap_or(-1);
        if pipe >= 0 {
            found.push((candidate, pipe));
            said.push(format!("{candidate}:{pipe}"));
        }
    }
    let line = if said.is_empty() {
        String::from("clients that hold a pipe: none")
    } else {
        format!("clients that hold a pipe (client:pipe): {}", said.join(" "))
    };
    log(&line);
    found
}

/// The client the rules are installed on, and the pipe it holds.
///
/// The pipe comes back with the client because the dump names endpoints by
/// pipe and the rule is installed by client, so a run that says where its own
/// rules ended up needs both.
///
/// A run that names one is obeyed as it is. Otherwise the client holding the
/// downlink's pipe is looked for, and where none holds it the rules fall back
/// to `FLT_EP_DEFAULT` with the fallback said plainly, rather than being
/// taken as found.
fn resolve_client(ipa: &Ipa, named: Option<u32>) -> (u32, i32) {
    if let Some(asked) = named {
        let pipe = ipa.pipe_of(asked).unwrap_or(-1);
        log(&format!("client {asked} ({}) is named by the run, so no pipe is looked for; it holds pipe {pipe}", client(asked)));
        return (asked, pipe);
    }
    match downlink_client(&probe_clients(ipa)) {
        Some(holder) => {
            log(&format!("the downlink's pipe {DOWNLINK_PIPE} is held by client {holder} ({})", client(holder)));
            (holder, DOWNLINK_PIPE)
        }
        None => {
            let pipe = ipa.pipe_of(FLT_EP_DEFAULT).unwrap_or(-1);
            log(&format!(
                "no client holds the downlink's pipe {DOWNLINK_PIPE}, so the rules fall back to client {FLT_EP_DEFAULT} ({}), which holds pipe {pipe}",
                client(FLT_EP_DEFAULT)
            ));
            (FLT_EP_DEFAULT, pipe)
        }
    }
}

/// Which of the two ingress clients the driver actually built the downlink's
/// pipe for, as the driver's own client list names it.
///
/// The list is the one reading that answers this. A lookup by client answers
/// from a static table and gives both of them a pipe whether one was made or
/// not, so it cannot tell the two apart; the list names only the one that was
/// registered.
fn built_ingress() -> Option<u32> {
    let held = std::fs::read_to_string(PM_STATS).ok()?;
    ingress_named(&held)
}

/// The client `held`, a client list, names as the downlink's ingress one.
///
/// Pure, so that the reading can be tested without a driver behind it. The
/// coalescing name is looked for first and not merely alongside: it contains
/// the other one's opening, so a list holding both would be read as the plain
/// client by a search that did not.
fn ingress_named(held: &str) -> Option<u32> {
    if held.contains("IPA_CLIENT_APPS_WAN_COAL_CONS") {
        return Some(APPS_WAN_COAL_CONS);
    }
    if held.contains("IPA_CLIENT_APPS_WAN_CONS") {
        return Some(APPS_WAN_CONS);
    }
    None
}

/// Put the downlink on the pipe the driver built for it, and say which client
/// it now ends at.
///
/// The kernel makes `ipa_dflt_wan_rt` itself, with rules handing the downlink
/// to `APPS_WAN_CONS` and carrying the QMAP header they were built with. That
/// is right as long as the driver built the pipe for that client — and it
/// stops being right once hardware coalescing is on for the link, because the
/// driver then builds the pipe for `APPS_WAN_COAL_CONS` instead and leaves the
/// other one unbuilt (`rmnet_ipa.c:1800-1804`). The kernel's rules keep
/// naming the pipe that is not there, and a catch-all of this run's own put in
/// front of them is what sends the downlink to the one that is.
///
/// The rule carries the QMAP header's handle, looked up by name: a rule that
/// names no header asks for a packet with none, and the link's own rmnet reads
/// the first bytes of what it is given as that header. A lookup that finds
/// nothing does not stop the rule being sent — a rule on the right pipe with
/// no header is a reading worth having, and one that says which of the two is
/// missing — but it is said plainly, because that rule cannot carry the
/// downlink on its own.
fn route_to(ipa: &Ipa) -> Result<String> {
    if let Some(dst) = rt_dst() {
        return add_catch_all(ipa, dst);
    }
    match built_ingress() {
        Some(built) if built == APPS_WAN_CONS => Ok(format!(
            "no routing rule of this run's own: {WAN_RT_TABLE} is used as the kernel built it, its own rules handing the downlink to client {built} ({}), which is the one {PM_STATS} names, with the header those rules were built with",
            client(built)
        )),
        Some(built) => add_catch_all(ipa, built).map(|line| {
            format!(
                "the driver built the downlink's pipe for client {built} ({}), which the kernel's own rules do not name: {line}",
                client(built)
            )
        }),
        None => Ok(format!(
            "no routing rule of this run's own: {PM_STATS} names neither of the downlink's two clients, so the table is left as the kernel built it"
        )),
    }
}

/// Add the two catch-all rules that hand everything to `dst`, carrying the
/// QMAP header the kernel inserts on the downlink.
///
/// The header's lookup counts a reference, so it is given back once both rules
/// have been sent and not before: a handle released while a rule still names
/// it is one the driver may reuse for something else.
fn add_catch_all(ipa: &Ipa, dst: u32) -> Result<String> {
    let found = ipa.hdr(QMAP_HDR);
    let hdr = match &found {
        Ok(handle) => *handle,
        Err(e) => {
            log(&format!(
                "the header {QMAP_HDR} was not found ({e:#}), so the rules are sent naming no header: a rule that names none asks for a packet with none, and the link's own rmnet reads the first bytes of what it is given as that header"
            ));
            0
        }
    };
    let mut said = Vec::new();
    for ip in [V4, V6] {
        match ipa.add_rt(ip, WAN_RT_TABLE, dst, hdr) {
            Ok(handle) => said.push(format!(
                "the {} routing rule is handle {handle}, handing everything to client {dst} ({}) with header {hdr}",
                family(ip),
                client(dst)
            )),
            Err(e) => said.push(format!("the {} routing rule was refused ({e:#})", family(ip))),
        }
    }
    if let Ok(handle) = found
        && let Err(e) = ipa.put_hdr(handle)
    {
        log(&format!("the header {handle} was not given back: {e:#}"));
    }
    Ok(said.join("; "))
}

/// Fill the uplink's filter table the way the downlink's is filled: a catch-all
/// on the pipe the uplink leaves by, handing everything to a table of this
/// module's own, whose rule hands it on to the modem.
///
/// The kernel does have a path for this — `handle3_egress_format` installs the
/// rules the modem sends over QMI, and it is the only caller of
/// `ipa3_wwan_add_ul_flt_rule_to_ipa` in the whole driver. But that path
/// returns before reaching them on a platform the driver reports as APQ, and on
/// this phone the uplink's table is left empty either way, which is what a
/// call that sends packets and never has one arrive looks like from here.
///
/// The rule names the exception path and no table. That is what a working
/// Android holds on the pipe this phone delivers a call through, and it hands
/// the packet to the endpoint's own output pipe: the routing table that was
/// tried before this carried the packet to client 53 by name, and the packets
/// that went that way were the ones that reached the hardware, came back as a
/// completion, and were never counted by the modem.
fn add_uplink_catch_all(ipa: &Ipa) -> Result<String> {
    let mut said = Vec::new();
    for ip in [V4, V6] {
        match ipa.add_flt_action(ip, APPS_WAN_PROD, IPA_PASS_TO_EXCEPTION, 0) {
            Ok(handle) => said.push(format!(
                "the {} uplink rule is handle {handle} on client {APPS_WAN_PROD} ({}), sent down the exception path with no table of its own",
                family(ip),
                client(APPS_WAN_PROD)
            )),
            Err(e) => said.push(format!("the {} uplink rule was refused ({e:#})", family(ip))),
        }
    }
    Ok(said.join("; "))
}

/// The client a routing rule of this run's own hands the downlink to, if a run
/// names one.
///
/// None is the normal answer, and the default: the client is read off the
/// driver's own list, so that a run says which of the two it ended at rather
/// than having one written down for it. Naming one here overrides that, which
/// is what a run that is finding out where the downlink goes is for.
pub fn rt_dst() -> Option<u32> {
    std::env::var("SKYWARD_IPA_RT_DST").ok().and_then(|named| named.trim().parse().ok())
}

/// One routing or filtering rule's attributes, all of them zero for a rule
/// that matches everything: a mask of zero is what makes a rule a catch-all.
#[repr(C)]
#[derive(Clone, Copy)]
struct Attrib {
    words: [u32; 38],
}

/// The equation form of a rule's attributes, likewise all zero for a rule
/// that asks nothing of the packet beyond its address family.
#[repr(C)]
#[derive(Clone, Copy)]
struct EqAttrib {
    words: [u32; 46],
}

/// `struct ipa_flt_rule`, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct FltRule {
    retain_hdr: u8,
    to_uc: u8,
    action: u32,
    rt_tbl_hdl: u32,
    attrib: Attrib,
    eq_attrib: EqAttrib,
    rt_tbl_idx: u32,
    eq_attrib_type: u8,
    max_prio: u8,
    hashable: u8,
    rule_id: u16,
    set_metadata: u8,
    pdn_idx: u8,
}

impl FltRule {
    /// A rule that matches every packet of its family and hands it to
    /// `rt_tbl_hdl`. Nothing is asked of the packet, so both the attribute
    /// mask and the equation are zero, and nothing is hashed: a rule that
    /// matches everything has no key to be looked up by.
    #[cfg(test)]
    fn catch_all(rt_tbl_hdl: u32) -> Self {
        Self::catch_all_with(IPA_PASS_TO_ROUTING, rt_tbl_hdl)
    }

    /// The same rule with the action chosen: the exception path is 3, and a
    /// rule that names it hands the packet to the endpoint's own output pipe
    /// instead of to a table, which is what a working Android holds on the
    /// pipe this phone delivers a call through.
    fn catch_all_with(action: u32, rt_tbl_hdl: u32) -> Self {
        Self {
            retain_hdr: 0,
            to_uc: 0,
            action,
            rt_tbl_hdl,
            attrib: Attrib { words: [0; 38] },
            eq_attrib: EqAttrib { words: [0; 46] },
            rt_tbl_idx: 0,
            eq_attrib_type: 0,
            max_prio: 0,
            hashable: 0,
            rule_id: 0,
            set_metadata: 0,
            pdn_idx: 0,
        }
    }
}

/// `struct ipa_flt_rule_add`, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct FltRuleAdd {
    rule: FltRule,
    at_rear: u8,
    flt_rule_hdl: u32,
    status: i32,
}

/// `struct ipa_ioc_add_flt_rule`, with room for the one rule it is sent with.
///
/// The kernel reads the header of a fixed size and then as many rules as
/// `num_rules` says follow it back to back, so a single rule is part of this
/// message rather than a second allocation behind a pointer.
#[repr(C)]
#[derive(Clone, Copy)]
struct AddFltRule {
    commit: u8,
    ip: u32,
    ep: u32,
    global: u8,
    num_rules: u8,
    rules: [FltRuleAdd; 1],
}

/// `struct ipa_rt_rule`, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct RtRule {
    dst: u32,
    hdr_hdl: u32,
    hdr_proc_ctx_hdl: u32,
    attrib: Attrib,
    max_prio: u8,
    hashable: u8,
    retain_hdr: u8,
    coalesce: u8,
}

/// `struct ipa_rt_rule_add`, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct RtRuleAdd {
    rule: RtRule,
    at_rear: u8,
    rt_rule_hdl: u32,
    status: i32,
}

/// `struct ipa_ioc_add_rt_rule`, with room for the one rule it is sent with.
#[repr(C)]
#[derive(Clone, Copy)]
struct AddRtRule {
    commit: u8,
    ip: u32,
    name: [u8; IPA_RESOURCE_NAME_MAX],
    num_rules: u8,
    rules: [RtRuleAdd; 1],
}

/// `struct ipa_flt_rule_del`, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct FltRuleDel {
    hdl: u32,
    status: i32,
}

/// `struct ipa_ioc_del_flt_rule`, with room for the one handle it is sent
/// with.
#[repr(C)]
#[derive(Clone, Copy)]
struct DelFltRule {
    commit: u8,
    ip: u32,
    num_hdls: u8,
    hdl: [FltRuleDel; 1],
}

/// `struct ipa_ioc_get_rt_tbl`, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct GetRtTbl {
    ip: u32,
    name: [u8; IPA_RESOURCE_NAME_MAX],
    hdl: u32,
}

impl GetRtTbl {
    /// The message a routing table is named in, for both of the requests that
    /// name one: the lookup, which fills the handle in, and the release,
    /// which has to carry it.
    ///
    /// The driver reads the whole message either way — it finds the table by
    /// its family and name, not by a handle alone — so a request that carried
    /// the handle and nothing else would have the driver read whatever
    /// follows it in memory as the name.
    fn new(ip: u32, name: &str, hdl: u32) -> Result<Self> {
        ensure!(
            name.len() < IPA_RESOURCE_NAME_MAX,
            "{name} is too long a name for a routing table"
        );
        let mut asked = Self {
            ip,
            name: [0; IPA_RESOURCE_NAME_MAX],
            hdl,
        };
        asked.name[..name.len()].copy_from_slice(name.as_bytes());
        Ok(asked)
    }
}

/// `struct ipa_ioc_get_hdr`, field for field.
///
/// The lookup takes the header's name and answers its handle, and it counts
/// the reference: the caller has to give the count back with
/// [`Ipa::put_hdr`] once it is done with the handle.
#[repr(C)]
#[derive(Clone, Copy)]
struct GetHdr {
    name: [u8; IPA_RESOURCE_NAME_MAX],
    hdl: u32,
}

impl GetHdr {
    fn new(name: &str) -> Result<Self> {
        ensure!(
            name.len() < IPA_RESOURCE_NAME_MAX,
            "{name} is too long a name for a header"
        );
        let mut asked = Self {
            name: [0; IPA_RESOURCE_NAME_MAX],
            hdl: 0,
        };
        asked.name[..name.len()].copy_from_slice(name.as_bytes());
        Ok(asked)
    }
}

/// Whether this kernel has already said that a table it made for itself
/// cannot be released by a caller: the driver's answer is `EINVAL` whatever
/// the message carries, so asking again on every dial would only fill the log
/// with a refusal that says nothing new. The count then stays where it is,
/// which changes nothing about the rules pointing at the table.
static NOT_RELEASABLE: AtomicBool = AtomicBool::new(false);

/// A rule the driver did not take, held as the driver said it: the errno
/// where the refusal came with one, and the words of the refusal either way.
struct Refused {
    errno: Option<i32>,
    said: String,
}

impl Refused {
    /// The answer a probe's row says for it: the errno as the number itself
    /// where the refusal came with one, and the words of the refusal where it
    /// did not — a rule the driver read and answered about carries no errno,
    /// and saying `errno=0` for that would be a reading of nothing.
    fn probe_said(&self) -> String {
        match self.errno {
            Some(value) => format!("refused errno={value} {}", errno(Some(value))),
            None => format!("refused errno=none, {}", self.said),
        }
    }
}

/// The driver's control device, held open for as long as its tables are being
/// asked about.
pub struct Ipa {
    fd: OwnedFd,
}

impl Ipa {
    /// Open the driver's control device, saying why where it cannot be.
    ///
    /// The device is `root` and mode `0600`, so a run that is not root is
    /// refused here rather than by the first request, which is the answer
    /// worth having: it says the rules were never asked for at all.
    pub fn open() -> Result<Self> {
        let path = std::ffi::CString::new(IPA_DEVICE).expect("the device path holds no NUL");
        // SAFETY: the path is a valid C string and the flags are ones open takes.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            let said = format!("{} could not be opened: {error} ({})", IPA_DEVICE, errno(error.raw_os_error()));
            log(&said);
            bail!("{said}");
        }
        // SAFETY: the fd was just made and nothing else holds it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self { fd })
    }

    /// The handle of the header the driver inserts on the downlink, named by
    /// [`QMAP_HDR`].
    ///
    /// A routing rule that names a header has the hardware put it in front of
    /// every packet the rule routes; a rule naming none asks for a packet with
    /// no header at all, and the link's own rmnet reads the first bytes of
    /// what it is given as that header. So the rule this module installs has
    /// to carry the same handle the kernel's own rules do, or the downlink it
    /// routes is one nothing on this side can read.
    ///
    /// The lookup counts the reference, so [`Ipa::put_hdr`] gives it back.
    pub fn hdr(&self, name: &str) -> Result<u32> {
        let mut asked = GetHdr::new(name)?;
        // SAFETY: the request is a struct the kernel reads and writes back in place.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_GET_HDR as _, &mut asked as *mut GetHdr) };
        if answered < 0 {
            let error = std::io::Error::last_os_error();
            bail!(
                "{name} was not found among the driver's headers: it answered {answered}, {error} ({})",
                errno(error.raw_os_error())
            );
        }
        ensure!(asked.hdl != 0, "{name} was answered with no handle at all");
        Ok(asked.hdl)
    }

    /// Give back a header's lookup count.
    pub fn put_hdr(&self, hdl: u32) -> Result<()> {
        // SAFETY: the request takes the handle itself as its argument.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_PUT_HDR as _, hdl as libc::c_ulong) };
        if answered < 0 {
            let error = std::io::Error::last_os_error();
            bail!(
                "the header {hdl} was not given back: the driver answered {answered}, {error} ({})",
                errno(error.raw_os_error())
            );
        }
        Ok(())
    }

    /// The pipe the driver gave `client`, or a negative number where the
    /// driver gives it none. It is what says, on the phone itself, which of
    /// the candidate clients are there to install on at all.
    pub fn pipe_of(&self, client: u32) -> Result<i32> {
        // SAFETY: the request takes the client number itself as its argument.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_QUERY_EP_MAPPING as _, client as libc::c_ulong) };
        if answered < 0 {
            let error = std::io::Error::last_os_error();
            bail!("client {client} was refused a pipe: {error} ({})", errno(error.raw_os_error()));
        }
        Ok(answered as i32)
    }

    /// The handle of the routing table named `name` for the family `ip`.
    ///
    /// The driver counts the lookup, and the caller has to give the count
    /// back with [`Ipa::put_rt_tbl`]. A table that is not there is answered
    /// with `EFAULT` and no handle at all, which is the whole of what a run
    /// that never made its tables looks like.
    pub fn rt_tbl(&self, ip: u32, name: &str) -> Result<u32> {
        let mut asked = GetRtTbl::new(ip, name, 0)?;
        // SAFETY: the request is a struct the kernel reads and writes back in place.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_GET_RT_TBL as _, &mut asked as *mut GetRtTbl) };
        if answered < 0 {
            let error = std::io::Error::last_os_error();
            bail!(
                "{name} was not found for {}: the driver answered {answered}, {error} ({}), with handle {}",
                family(ip),
                errno(error.raw_os_error()),
                asked.hdl
            );
        }
        ensure!(
            asked.hdl != 0,
            "{name} was answered for {} with no handle at all",
            family(ip)
        );
        Ok(asked.hdl)
    }

    /// Give back a routing table's lookup count.
    ///
    /// The request carries the table's family, name and handle, the same
    /// message a lookup is sent as: the driver finds the table by name, so a
    /// message holding only the handle makes it read whatever follows it in
    /// memory as the name and answer `EINVAL` with a lookup that failed.
    pub fn put_rt_tbl(&self, ip: u32, name: &str, hdl: u32) -> Result<()> {
        if NOT_RELEASABLE.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut asked = GetRtTbl::new(ip, name, hdl)?;
        // SAFETY: the request is a struct the kernel reads in place.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_PUT_RT_TBL as _, &mut asked as *mut GetRtTbl) };
        if answered < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINVAL) {
                NOT_RELEASABLE.store(true, Ordering::Relaxed);
                log(&format!(
                    "{name} for {} is not one this kernel releases (the driver answered {answered}, {}), so its count stays where it is and this is not asked again",
                    family(ip),
                    errno(error.raw_os_error())
                ));
                return Ok(());
            }
            bail!("handle {hdl} was not given back: {error} ({})", errno(error.raw_os_error()));
        }
        Ok(())
    }

    /// Add one catch-all rule of the family `ip` on the pipe of `ep`, handing
    /// every packet it matches to `rt_tbl_hdl`, and commit it to the hardware.
    ///
    /// The answer is the handle the rule was given. The driver's return value
    /// is not what says the rule was added: it reports the commit, and a rule
    /// the driver refused is left in the message with its own status set and
    /// a return value of zero behind it. So the status is read, and a rule
    /// with no handle is a rule that is not there.
    pub fn add_flt(&self, ip: u32, ep: u32, rt_tbl_hdl: u32) -> Result<u32> {
        self.try_add_flt(ip, ep, IPA_PASS_TO_ROUTING, rt_tbl_hdl)
            .map_err(|refused| anyhow!("the {} rule for pipe {ep} {}", family(ip), refused.said))
    }

    /// The same add with the action chosen rather than fixed to routing: the
    /// exception path needs no table and hands the packet to the endpoint's
    /// own output pipe.
    pub fn add_flt_action(&self, ip: u32, ep: u32, action: u32, rt_tbl_hdl: u32) -> Result<u32> {
        self.try_add_flt(ip, ep, action, rt_tbl_hdl)
            .map_err(|refused| anyhow!("the {} rule for pipe {ep} {}", family(ip), refused.said))
    }

    /// The same add, answered with what the driver said rather than with a
    /// message built around it: the errno where the refusal came with one,
    /// and the words of the refusal either way.
    ///
    /// The probe needs the errno as the number itself, since a line of its
    /// table says `errno=22` rather than only the name the kernel gives it,
    /// and a refusal the driver read and answered about carries no errno at
    /// all — which is said as it is rather than as a zero.
    fn try_add_flt(&self, ip: u32, ep: u32, action: u32, rt_tbl_hdl: u32) -> std::result::Result<u32, Refused> {
        let mut asked = AddFltRule {
            commit: 1,
            ip,
            ep,
            global: 0,
            num_rules: 1,
            rules: [FltRuleAdd {
                rule: FltRule::catch_all_with(action, rt_tbl_hdl),
                at_rear: 1,
                flt_rule_hdl: 0,
                status: 0,
            }],
        };
        // SAFETY: the request is a struct the kernel reads and writes back in
        // place, holding the one rule its own `num_rules` counts.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_ADD_FLT_RULE as _, &mut asked as *mut AddFltRule) };
        let rule = asked.rules[0];
        let error = std::io::Error::last_os_error();
        if answered < 0 {
            return Err(Refused {
                errno: error.raw_os_error(),
                said: format!(
                    "was refused: the driver answered {answered}, {error} ({})",
                    errno(error.raw_os_error())
                ),
            });
        }
        if asked.num_rules != 1 {
            return Err(Refused {
                errno: None,
                said: format!("was answered with {} rules in place of the one sent", asked.num_rules),
            });
        }
        if rule.status != 0 {
            return Err(Refused {
                errno: (rule.status < 0).then_some(-rule.status),
                said: format!("was not added: its own status is {}", rule.status),
            });
        }
        if rule.flt_rule_hdl == 0 {
            return Err(Refused {
                errno: None,
                said: String::from("was answered as added but was given no handle"),
            });
        }
        Ok(rule.flt_rule_hdl)
    }

    /// Hand every packet of `ip`'s family in `name`'s table to `dst`, ahead of
    /// whatever the table already holds: the driver refuses a rear addition to a
    /// default table, and the rule this run wants is one the table's own do not
    /// already cover.
    ///
    /// `hdr` is the handle of the header the hardware puts in front of every
    /// packet the rule routes, or 0 for a rule that inserts none. The downlink
    /// is only readable on this side with the QMAP header in place, so a rule
    /// that routes it carries [`QMAP_HDR`]'s handle and not zero.
    pub fn add_rt(&self, ip: u32, name: &str, dst: u32, hdr: u32) -> Result<u32> {
        ensure!(
            name.len() < IPA_RESOURCE_NAME_MAX,
            "{name} is too long a name for a routing table"
        );
        let mut asked = AddRtRule {
            commit: 1,
            ip,
            name: [0; IPA_RESOURCE_NAME_MAX],
            num_rules: 1,
            rules: [RtRuleAdd {
                rule: RtRule {
                    dst,
                    hdr_hdl: hdr,
                    hdr_proc_ctx_hdl: 0,
                    attrib: Attrib { words: [0; 38] },
                    max_prio: 0,
                    hashable: 0,
                    retain_hdr: 0,
                    coalesce: 0,
                },
                at_rear: 0,
                rt_rule_hdl: 0,
                status: 0,
            }],
        };
        asked.name[..name.len()].copy_from_slice(name.as_bytes());
        // SAFETY: the request is a struct the kernel reads and writes back in
        // place, holding the one rule its own `num_rules` counts.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_ADD_RT_RULE as _, &mut asked as *mut AddRtRule) };
        let rule = asked.rules[0];
        let error = std::io::Error::last_os_error();
        if answered < 0 {
            bail!(
                "the {} rule handing everything to client {dst} ({}) in {name} was refused: the driver answered {answered}, {error} ({})",
                family(ip),
                client(dst),
                errno(error.raw_os_error())
            );
        }
        ensure!(
            asked.num_rules == 1,
            "the {} rule for {name} was answered with {} rules in place of the one sent",
            family(ip),
            asked.num_rules
        );
        ensure!(
            rule.status == 0,
            "the {} rule for {name} was not added: its own status is {}",
            family(ip),
            rule.status
        );
        ensure!(
            rule.rt_rule_hdl != 0,
            "the {} rule for {name} was answered as added but was given no handle",
            family(ip)
        );
        Ok(rule.rt_rule_hdl)
    }

    /// Take a rule back out, which is how a run that stopped half way leaves
    /// nothing behind.
    pub fn del_flt(&self, ip: u32, hdl: u32) -> Result<()> {
        let mut asked = DelFltRule {
            commit: 1,
            ip,
            num_hdls: 1,
            hdl: [FltRuleDel { hdl, status: 0 }],
        };
        // SAFETY: the request is a struct the kernel reads and writes back in place.
        let answered = unsafe { libc::ioctl(self.fd.as_raw_fd(), IPA_IOC_DEL_FLT_RULE as _, &mut asked as *mut DelFltRule) };
        let error = std::io::Error::last_os_error();
        if answered < 0 {
            bail!(
                "the {} rule {hdl} was not taken out: the driver answered {answered}, {error} ({})",
                family(ip),
                errno(error.raw_os_error())
            );
        }
        ensure!(
            asked.hdl[0].status == 0,
            "the {} rule {hdl} was not taken out: its own status is {}",
            family(ip),
            asked.hdl[0].status
        );
        Ok(())
    }
}

/// The filter table, which is the one this module writes a rule into: what it
/// holds is what says whether the rules are in the hardware at all.
const FILTER_TABLE: &str = "/sys/kernel/debug/ipa/ip4_flt";

/// The file that dumps the table as the driver holds it.
///
/// Reading it writes the whole table to the kernel's log and returns nothing
/// at all, which is not a failure: a run's log is where the table before the
/// rules were added is read from afterwards, and the empty answer is what
/// that looks like from here.
///
/// The v4 routing table is not dumped with it: reading `ip4_rt` restarts this
/// kernel on the phone's own system, and the rules a run has to know about are
/// the ones in the filter table.
const TABLES: [(&str, &str); 1] = [(FILTER_TABLE, "the v4 filter table")];

/// Write the tables as they are now to the kernel's log, saying so.
///
/// This is what a run reads back when it has to know what the rules were
/// added to: the dump is taken before they are added and again after, and the
/// two are what says whether anything else moved.
pub fn snapshot(when: &str) -> String {
    let mark = match kernel_log() {
        Ok(log) => log.len(),
        Err(e) => {
            let line = format!("{when}: nothing was dumped, since the kernel's log cannot be read ({e:#})");
            log(&line);
            return line;
        }
    };
    let mut said = Vec::new();
    for (path, named) in TABLES {
        said.push(match std::fs::read(path) {
            Ok(_) => format!("{named} is in the kernel log"),
            Err(e) => format!("{named} was not dumped ({path}: {e})"),
        });
    }
    said.push(match kernel_log() {
        Ok(log) => match after(mark, &log) {
            Ok(dumped) => format!("{} lines came of them", dumped.len()),
            Err(e) => format!("{e:#}"),
        },
        Err(e) => format!("the kernel's log could not be read back ({e:#})"),
    });
    let line = format!("{when}: {}", said.join("; "));
    log(&line);
    line
}

/// What one dump of the hardware's v4 filter table holds: how many rules there
/// are, how many of them name each routing table, and how many sit on each
/// endpoint.
///
/// The three are counted rather than derived from each other because the
/// numbers in play are not one space. A rule names its table by `rt_tbl_idx`,
/// a routing table is looked up by a handle, and the software view under
/// debugfs prints a `tbl_idx` of its own; which of them equals which is not
/// assumed here. The total is what is compared across an install, and the
/// histogram says where a new rule pointed without naming a handle at all.
///
/// This is the reading that tells the two shapes of a missing downlink apart:
/// rules that are in the hardware but carry nothing say the modem sends
/// nothing, and a total that does not rise when a rule is added says this side
/// never got it in.
#[derive(Debug, Default, PartialEq, Eq)]
struct FltReading {
    total: usize,
    by_tbl: BTreeMap<u64, usize>,
    by_ep: BTreeMap<u32, usize>,
}

impl FltReading {
    /// `{3:2}`, or `-` for a table that holds no rule at all.
    fn histogram(&self) -> String {
        if self.by_tbl.is_empty() {
            return String::from("-");
        }
        let entries: Vec<String> = self.by_tbl.iter().map(|(tbl, count)| format!("{tbl}:{count}")).collect();
        format!("{{{}}}", entries.join(", "))
    }

    /// `{2:14, 10:1}`, with every endpoint in `also` listed even where no rule
    /// names it: a table that is empty is the reading that matters, and a
    /// count that leaves it out would say nothing about it.
    fn per_ep(&self, also: &[u32]) -> String {
        let mut entries = self.by_ep.clone();
        for ep in also {
            entries.entry(*ep).or_insert(0);
        }
        if entries.is_empty() {
            return String::from("-");
        }
        let said: Vec<String> = entries.iter().map(|(ep, count)| format!("{ep}:{count}")).collect();
        format!("{{{}}}", said.join(", "))
    }
}

/// Read the hardware's v4 filter table as it stands now.
///
/// A dump that cannot be told apart from an earlier one is refused rather than
/// counted: a count of nothing reads as a table without rules, which is a
/// different answer from a table that could not be read.
fn filter_reading() -> Result<FltReading> {
    let mark = kernel_log().context("read the kernel's log before the filter table is dumped")?.len();
    if let Err(e) = std::fs::read(FILTER_TABLE) {
        bail!("{FILTER_TABLE} was not dumped: {e}");
    }
    let log = kernel_log().context("read the kernel's log after the filter table was dumped")?;
    Ok(read_filter_table(after(mark, &log)?))
}

/// The lines the kernel's log holds after the first `mark` of them.
///
/// A log that holds fewer lines than it did before the dump has wrapped, and
/// then the table just dumped cannot be told from the one an earlier dump
/// left. That is refused rather than counted: a count of nothing reads as
/// rules that are not in the hardware, which is a different answer.
fn after(mark: usize, log: &[String]) -> Result<&[String]> {
    log.get(mark..).ok_or_else(|| {
        anyhow!("the kernel's log wrapped while the table was dumped, so the table cannot be told from what was in it before")
    })
}

/// Count the rules a dumped filter table holds and sort them by the routing
/// table and the endpoint each one names.
///
/// A rule is counted where its `rule_idx` is written, and its table and its
/// endpoint are taken from wherever those fields appear, because the dump
/// spreads one rule over several lines and none of them need be the same one.
/// A dump that names no table — an empty table, a header, the modem's own
/// system table — is a total of nothing and no entry in either count, not a
/// failure.
fn read_filter_table(dumped: &[String]) -> FltReading {
    const RULE: &str = "rule_idx:";
    const TABLE: &str = "rt_tbl_idx:";
    const EP: &str = "ep_idx:";
    const HEADER: &str = "filtering table ep:";
    let mut reading = FltReading::default();
    // A rule belongs to the endpoint last named above it: the dump writes
    // `ep_idx` and `rule_idx` on one line here, but the fields of a rule are
    // spread over several lines, so the two are not read from the same one.
    let mut ep: Option<u32> = None;
    for line in dumped {
        let lower = line.to_ascii_lowercase();
        if let Some(at) = lower.find(HEADER) {
            ep = number_after(&lower[at + HEADER.len()..]).and_then(|value| u32::try_from(value).ok()).or(ep);
        }
        if let Some(value) = lower
            .find(EP)
            .and_then(|at| number_after(&lower[at + EP.len()..]))
            .and_then(|value| u32::try_from(value).ok())
        {
            ep = Some(value);
        }
        let rules = lower.matches(RULE).count();
        reading.total += rules;
        if let Some(ep) = ep.filter(|_| rules > 0) {
            *reading.by_ep.entry(ep).or_default() += rules;
        }
        let mut at = 0;
        while let Some(found) = lower[at..].find(TABLE) {
            at += found + TABLE.len();
            if let Some(value) = number_after(&line[at..]) {
                *reading.by_tbl.entry(value).or_default() += 1;
            }
        }
    }
    reading
}

/// The first number in `text`, after whatever separates it from the name of
/// the field it belongs to, written in decimal or as `0x`-hex.
fn number_after(text: &str) -> Option<u64> {
    let rest = text.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '=');
    match rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        Some(hex) => {
            let end = hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len());
            u64::from_str_radix(&hex[..end], 16).ok()
        }
        None => {
            let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            rest[..end].parse().ok()
        }
    }
}

/// The kernel's log as `dmesg` prints it, a line at a time.
///
/// The request is the one that reads the log without clearing it: a cleared
/// log is this boot's only record of everything else that went wrong gone,
/// and the request that clears one is never sent from here.
fn kernel_log() -> Result<Vec<String>> {
    const READ_ALL: libc::c_int = 3;
    const SIZE_BUFFER: libc::c_int = 10;
    // SAFETY: the first request asks for a size and takes no buffer at all.
    let size = unsafe { libc::klogctl(SIZE_BUFFER, std::ptr::null_mut(), 0) };
    if size < 0 {
        let error = std::io::Error::last_os_error();
        bail!("the kernel's log could not be asked its size: {error} ({})", errno(error.raw_os_error()));
    }
    let mut held = vec![0u8; size as usize];
    // SAFETY: the buffer is `size` bytes long, which is what is offered.
    let read = unsafe { libc::klogctl(READ_ALL, held.as_mut_ptr().cast(), size) };
    if read < 0 {
        let error = std::io::Error::last_os_error();
        bail!("the kernel's log could not be read: {error} ({})", errno(error.raw_os_error()));
    }
    held.truncate(read as usize);
    Ok(held.split(|byte| *byte == b'\n').map(|line| String::from_utf8_lossy(line).into_owned()).collect())
}

/// What a run says it found and did, one line at a time, in the kernel's log
/// and on the console.
fn log(line: &str) {
    use std::io::Write;
    if let Ok(mut kmsg) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = kmsg.write_all(format!("<6>skyward: cellular: ipa-flt: {line}\n").as_bytes());
    }
}

/// Say one line of a probe in both places a run is read from: the console,
/// where the output of a run that is still going is grepped, and the kernel's
/// log, where the output of a run that reset is read afterwards.
fn say(line: &str) {
    println!("{line}");
    log(line);
}

/// Install the two rules the downlink needs, on the pipe of `ep`, and say
/// what the driver answered.
///
/// The routing table is looked up first, and a lookup that finds nothing ends
/// this without a rule being sent: the table is the kernel's, made when the
/// data path was programmed, and a rule pointing at a table that is not there
/// would be either refused or, worse, point at whatever the handle became.
///
/// What the hardware holds is counted before anything is added and again after
/// each rule is, and the rise between the two counts is what says whether the
/// rules are missing or merely carrying nothing. The count is of every rule
/// the table holds and not of rules naming one handle: this kernel's dump
/// prints `rt_tbl_idx` and no handle at all, so a count taken by handle can
/// only ever read zero.
///
/// Whether a rule of this run's own is already in the hardware is decided by
/// that same rise, because the dump cannot be asked which rule is whose. A
/// rule whose add leaves the count where it was did not reach the hardware,
/// and that is said rather than counted as installed.
///
/// A rule added before one that cannot be added is taken back out again, so
/// that a run that stopped half way leaves nothing behind.
pub fn install(named: Option<u32>) -> Result<String> {
    let ipa = Ipa::open().context("open the IPA's control device")?;
    let (ep, pipe) = resolve_client(&ipa, named);
    // The endpoint the dump counts rules by, where the client has one: it is
    // what the per-endpoint count is asked to show even while it is empty.
    let endpoint: Vec<u32> = u32::try_from(pipe).ok().into_iter().collect();
    log(&format!(
        "install: asked to install on pipe of client {ep} ({}), for {WAN_RT_TABLE}",
        client(ep)
    ));
    let before = snapshot("before the rules");
    let v4 = ipa
        .rt_tbl(V4, WAN_RT_TABLE)
        .context("look up the v4 default WAN routing table")?;
    log(&format!("{WAN_RT_TABLE} for v4 is handle {v4}"));
    let v6 = ipa
        .rt_tbl(V6, WAN_RT_TABLE)
        .context("look up the v6 default WAN routing table")?;
    log(&format!("{WAN_RT_TABLE} for v6 is handle {v6}"));

    match route_to(&ipa) {
        Ok(said) => log(&said),
        Err(e) => log(&format!("no routing rule of this run's own: {e:#}")),
    }

    let mut reading = filter_reading();
    log(&format!(
        "before the rules, {FILTER_TABLE} for {WAN_RT_TABLE} on the pipe of client {ep} ({}) holds {}; rt_tbl_idx: {}; per-ep: {}",
        client(ep),
        match &reading {
            Ok(found) => format!("{} rules", found.total),
            Err(e) => format!("a count that was not read ({e:#})"),
        },
        match &reading {
            Ok(found) => found.histogram(),
            Err(_) => String::from("-"),
        },
        match &reading {
            Ok(found) => found.per_ep(&endpoint),
            Err(_) => String::from("-"),
        },
    ));
    let before_total = reading.as_ref().ok().map(|found| found.total);

    let mut placed = [String::new(), String::new()];
    let mut added: Vec<(u32, u32)> = Vec::new();
    for (at, (ip, hdl)) in [(V4, v4), (V6, v6)].into_iter().enumerate() {
        match ipa.add_flt(ip, ep, hdl) {
            Ok(handle) => {
                log(&format!("the {} rule is handle {handle}, on pipe of client {ep} ({}), handing everything to {hdl}", family(ip), client(ep)));
                added.push((ip, handle));
                let was = reading.as_ref().ok().map(|found| found.total);
                reading = filter_reading();
                let rose = match (&reading, was) {
                    (Ok(found), Some(was)) => found.total > was,
                    _ => true,
                };
                if rose {
                    placed[at] = handle.to_string();
                } else {
                    log(&format!("the {} rule {handle} was taken by the driver but the table's count did not rise, so it is not in the hardware", family(ip)));
                    placed[at] = format!("{handle}, which did not raise the table's count");
                }
            }
            Err(e) => {
                let mut back = Vec::new();
                for (taken, handle) in &added {
                    back.push(match ipa.del_flt(*taken, *handle) {
                        Ok(()) => format!("the {} rule {handle} was taken back out", family(*taken)),
                        Err(e) => format!("the {} rule {handle} could not be taken back out: {e:#}", family(*taken)),
                    });
                }
                for line in &back {
                    log(line);
                }
                for (family_ip, hdl) in [(V4, v4), (V6, v6)] {
                    let _ = ipa.put_rt_tbl(family_ip, WAN_RT_TABLE, hdl);
                }
                snapshot("after the rules");
                let back = if back.is_empty() {
                    String::from("nothing of this run's own was added")
                } else {
                    back.join("; ")
                };
                return Err(e).context(format!("add the {} catch-all rule, with {back}", family(ip)));
            }
        }
    }
    // The rules hold a count of their own on the table they name, so the
    // count this lookup took is given back here rather than held to the end
    // of the process.
    for (ip, hdl) in [(V4, v4), (V6, v6)] {
        if let Err(e) = ipa.put_rt_tbl(ip, WAN_RT_TABLE, hdl) {
            log(&format!("the {} lookup of {hdl} was not given back: {e:#}", family(ip)));
        }
    }
    // The uplink's table is the other one nothing fills on a recovery: the
    // modem's own rules are installed only from the egress request, and that
    // request does not reach the code that installs them here. So the
    // catch-all that sends the uplink on to the modem is this run's own, the
    // same way the downlink's is.
    let uplink = if std::env::var("SKYWARD_IPA_NO_UL").is_ok() {
        log("uplink: the run asked for no rules of its own, so the table is left as the driver left it");
        String::from("skipped, as the run asked")
    } else {
        match add_uplink_catch_all(&ipa) {
            Ok(said) => {
                log(&format!("uplink: {said}"));
                said
            }
            Err(e) => {
                log(&format!("uplink: no catch-all of this run's own ({e:#})"));
                format!("no uplink catch-all ({e:#})")
            }
        }
    };
    // The same dump again, so that the two in the log are what says whether
    // anything but this run's own rules moved.
    snapshot("after the rules");
    let in_hw = match (&reading, before_total) {
        (Ok(after), Some(before)) => format!(
            "rules in HW = {} (before {before}, after {}; rt_tbl_idx: {}; per-ep: {})",
            after.total,
            after.total,
            after.histogram(),
            after.per_ep(&endpoint)
        ),
        (Ok(after), None) => format!(
            "rules in HW = {} (before not read, after {}; rt_tbl_idx: {}; per-ep: {})",
            after.total,
            after.total,
            after.histogram(),
            after.per_ep(&endpoint)
        ),
        (Err(e), _) => format!("rules in HW = not read ({e:#})"),
    };
    log(&format!(
        "{in_hw}, in {FILTER_TABLE} for {WAN_RT_TABLE} on the pipe of client {ep} ({})",
        client(ep)
    ));
    Ok(format!(
        "{WAN_RT_TABLE} is {v4} for v4 and {v6} for v6; {in_hw}; on the pipe of client {ep} ({}) the v4 rule is {} and the v6 rule is {}; uplink: {uplink}; {before}",
        client(ep),
        placed[0],
        placed[1]
    ))
}

/// One line of a probe's table, in the form a run's output is grepped by:
/// the client, the pipe it holds, and what the driver answered for it.
fn probe_row(client: u32, pipe: i32, answer: String) -> String {
    format!("probe: client {client} pipe {pipe} {answer}")
}

/// What a reading of the filter table says on one line of a probe: how many
/// rules it holds, which tables they name, and where they sit — or that it
/// could not be read, which is a different answer from a table with none.
fn reading_said(reading: &Result<FltReading>, pipes: &[u32]) -> String {
    match reading {
        Ok(found) => format!(
            "{} rules, rt_tbl_idx: {}, per-ep: {}",
            found.total,
            found.histogram(),
            found.per_ep(pipes)
        ),
        Err(e) => format!("a count that was not read ({e:#})"),
    }
}

/// Try a v4 catch-all rule on the pipe of every client that holds one, say
/// what the driver answered for each on a line of its own, and take back
/// every rule that went in.
///
/// This guesses nothing about which pipe the downlink arrives on: it asks
/// about every client [`probe_clients`] found and lets the driver answer each
/// one in turn, because only the driver knows which of them are connected to
/// hardware — and one dial has to try all of them, where a run that installs
/// one rule can only ever be told about one.
///
/// Every rule that does go in is taken straight back out again. A catch-all
/// left on a pipe would send everything arriving on it into the default WAN
/// routing table, and on a pipe the apps send by that is the apps' own
/// packets coming back at them; so a run ends with the table it found, and
/// whatever cannot be taken out is said with the pipe it sits on rather than
/// left unreported.
///
/// The count is read before the first rule and again after each one the
/// driver took, since the rise between the two is what says the rule reached
/// the hardware at all: an accepted ioctl with no rise in the count is a rule
/// the driver said yes to and did not place. A count that cannot be read is
/// said as unread rather than as a table that held nothing.
pub fn probe_rules() -> Result<String> {
    let ipa = Ipa::open().context("open the IPA's control device")?;
    let found = probe_clients(&ipa);
    if found.is_empty() {
        let said = String::from("no client holds a pipe, so no rule was tried on any");
        say(&said);
        return Ok(said);
    }
    let pipes: Vec<u32> = found.iter().filter_map(|(_, pipe)| u32::try_from(*pipe).ok()).collect();
    let v4 = ipa
        .rt_tbl(V4, WAN_RT_TABLE)
        .context("look up the v4 default WAN routing table")?;
    say(&format!(
        "probe: {WAN_RT_TABLE} for v4 is handle {v4}, and one rule is tried on each of the {} clients holding a pipe",
        found.len()
    ));
    let baseline = filter_reading();
    // What the next add is counted against. It moves only where a rule this
    // probe put in could not be taken back out, so a later add is not counted
    // against a table that already holds an earlier one's rule.
    let mut expected = baseline.as_ref().ok().map(|reading| reading.total);
    say(&format!("probe: before any rule: {}", reading_said(&baseline, &pipes)));

    let mut took = 0usize;
    let mut turned = 0usize;
    let mut taken_back = 0usize;
    let mut left: Vec<(u32, i32, u32, String)> = Vec::new();
    for (client, pipe) in &found {
        let answer = match ipa.try_add_flt(V4, *client, IPA_PASS_TO_ROUTING, v4) {
            Ok(handle) => {
                took += 1;
                let after = filter_reading();
                let delta = match (&after, &expected) {
                    (Ok(now), Some(was)) => Some(now.total as i64 - *was as i64),
                    _ => None,
                };
                let word = match ipa.del_flt(V4, handle) {
                    Ok(()) => {
                        taken_back += 1;
                        String::from("removed")
                    }
                    Err(e) => {
                        // The rule stayed, so the table now holds it: what
                        // this reading showed is what the next add is counted
                        // against, rather than a count from before it went in.
                        expected = after.as_ref().ok().map(|now| now.total);
                        left.push((*client, *pipe, handle, format!("{e:#}")));
                        String::from("NOT REMOVED")
                    }
                };
                format!(
                    "accepted handle={handle} delta={} {word}",
                    delta.map_or_else(|| String::from("unread"), |value| value.to_string())
                )
            }
            Err(refused) => {
                turned += 1;
                refused.probe_said()
            }
        };
        say(&probe_row(*client, *pipe, answer));
    }
    if let Err(e) = ipa.put_rt_tbl(V4, WAN_RT_TABLE, v4) {
        say(&format!("probe: the {WAN_RT_TABLE} lookup of {v4} was not given back: {e:#}"));
    }

    for (client, pipe, handle, why) in &left {
        say(&format!(
            "probe: residual: pipe {pipe} of client {client} still holds the rule {handle} ({why}); that pipe is one the driver took a rule for, and it is left there rather than pretended away"
        ));
    }
    if left.is_empty() {
        say("probe: residual: none, every rule this probe put in was taken back out");
    }
    let after_all = filter_reading();
    say(&format!(
        "probe: after every rule was tried: {}",
        reading_said(&after_all, &pipes)
    ));
    Ok(format!(
        "tried the {} clients holding a pipe: {took} took a v4 rule, {turned} were refused; {taken_back} rules taken back out and {} left in; before {}, now {}",
        found.len(),
        left.len(),
        reading_said(&baseline, &pipes),
        reading_said(&after_all, &pipes),
    ))
}

/// Take the two rules back out, by the handles a run that installed them
/// said they were given.
pub fn rollback(ep: u32, v4: u32, v6: u32) -> Result<String> {
    let ipa = Ipa::open().context("open the IPA's control device")?;
    ipa.del_flt(V4, v4).context("take the v4 catch-all rule out")?;
    log(&format!("the v4 rule {v4} was taken out"));
    ipa.del_flt(V6, v6).context("take the v6 catch-all rule out")?;
    log(&format!("the v6 rule {v6} was taken out"));
    Ok(format!("the rules {v4} and {v6} are out of the pipe of client {ep} ({})", client(ep)))
}

/// The address family as the driver's names for it read, for a line of log.
fn family(ip: u32) -> &'static str {
    match ip {
        V4 => "v4",
        V6 => "v6",
        _ => "another family",
    }
}

/// A client's name, for the ones a rule here is installed for. Any other is
/// said by its number alone, since a name for it would be a guess.
fn client(value: u32) -> &'static str {
    match value {
        APPS_WAN_PROD => "APPS_WAN_PROD",
        APPS_WAN_CONS => "APPS_WAN_CONS",
        APPS_WAN_COAL_CONS => "APPS_WAN_COAL_CONS",
        Q6_WAN_PROD => "Q6_WAN_PROD",
        _ => "an unnamed client",
    }
}

/// An errno by the name the kernel gives it, which is what a run's log is
/// read by: the number alone says less than the name.
fn errno(value: Option<i32>) -> &'static str {
    match value {
        Some(libc::EPERM) => "EPERM",
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::EINVAL) => "EINVAL",
        Some(libc::EFAULT) => "EFAULT, which is how the driver answers a table it does not have",
        Some(libc::ENODEV) => "ENODEV",
        Some(libc::EBUSY) => "EBUSY",
        Some(libc::EEXIST) => "EEXIST",
        Some(libc::ENOMEM) => "ENOMEM",
        Some(libc::EOPNOTSUPP) => "EOPNOTSUPP",
        _ => "an errno this does not name",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes and offsets below are the ones a C compiler printed from the
    /// kernel's own `include/uapi/linux/msm_ipa.h`. They are what makes a
    /// request mean what the kernel reads it as: a struct one field out of
    /// place is a rule written over the wrong part of a message.
    #[test]
    fn a_rule_is_the_size_and_shape_the_kernel_reads() {
        assert_eq!(std::mem::size_of::<Attrib>(), 152);
        assert_eq!(std::mem::size_of::<EqAttrib>(), 184);
        assert_eq!(std::mem::size_of::<FltRule>(), 360);
        assert_eq!(std::mem::size_of::<FltRuleAdd>(), 372);
        assert_eq!(std::mem::size_of::<AddFltRule>(), 16 + 372);
        assert_eq!(std::mem::size_of::<DelFltRule>(), 12 + 8);
        assert_eq!(std::mem::size_of::<GetRtTbl>(), 40);
    }

    #[test]
    fn a_rule_puts_its_fields_where_the_kernel_reads_them() {
        let rule = std::mem::offset_of!(FltRule, rule_id);
        assert_eq!(std::mem::offset_of!(FltRule, retain_hdr), 0);
        assert_eq!(std::mem::offset_of!(FltRule, to_uc), 1);
        assert_eq!(std::mem::offset_of!(FltRule, action), 4);
        assert_eq!(std::mem::offset_of!(FltRule, rt_tbl_hdl), 8);
        assert_eq!(std::mem::offset_of!(FltRule, attrib), 12);
        assert_eq!(std::mem::offset_of!(FltRule, eq_attrib), 164);
        assert_eq!(std::mem::offset_of!(FltRule, rt_tbl_idx), 348);
        assert_eq!(std::mem::offset_of!(FltRule, eq_attrib_type), 352);
        assert_eq!(std::mem::offset_of!(FltRule, max_prio), 353);
        assert_eq!(std::mem::offset_of!(FltRule, hashable), 354);
        assert_eq!(rule, 356);
        assert_eq!(std::mem::offset_of!(FltRule, set_metadata), 358);
        assert_eq!(std::mem::offset_of!(FltRule, pdn_idx), 359);
    }

    #[test]
    fn a_message_puts_its_header_where_the_kernel_reads_it() {
        assert_eq!(std::mem::offset_of!(AddFltRule, commit), 0);
        assert_eq!(std::mem::offset_of!(AddFltRule, ip), 4);
        assert_eq!(std::mem::offset_of!(AddFltRule, ep), 8);
        assert_eq!(std::mem::offset_of!(AddFltRule, global), 12);
        assert_eq!(std::mem::offset_of!(AddFltRule, num_rules), 13);
        assert_eq!(std::mem::offset_of!(AddFltRule, rules), 16);
        assert_eq!(std::mem::offset_of!(FltRuleAdd, at_rear), 360);
        assert_eq!(std::mem::offset_of!(FltRuleAdd, flt_rule_hdl), 364);
        assert_eq!(std::mem::offset_of!(FltRuleAdd, status), 368);
        assert_eq!(std::mem::offset_of!(DelFltRule, commit), 0);
        assert_eq!(std::mem::offset_of!(DelFltRule, ip), 4);
        assert_eq!(std::mem::offset_of!(DelFltRule, num_hdls), 8);
        assert_eq!(std::mem::offset_of!(DelFltRule, hdl), 12);
        assert_eq!(std::mem::offset_of!(GetRtTbl, ip), 0);
        assert_eq!(std::mem::offset_of!(GetRtTbl, name), 4);
        assert_eq!(std::mem::offset_of!(GetRtTbl, hdl), 36);
    }

    /// The request numbers are folded from the header's own, and a kernel
    /// that moved one would take a rule as a request for something else.
    #[test]
    fn a_request_number_is_the_one_the_header_folds() {
        // _IOWR(0xcf, 4, struct ipa_ioc_add_flt_rule *): write|read, a pointer's size, magic, number.
        let folded = (3u64 << 30) | (8 << 16) | (0xcf << 8) | 4;
        assert_eq!(IPA_IOC_ADD_FLT_RULE, folded);
        let folded = (3u64 << 30) | (8 << 16) | (0xcf << 8) | 5;
        assert_eq!(IPA_IOC_DEL_FLT_RULE, folded);
        let folded = (3u64 << 30) | (8 << 16) | (0xcf << 8) | 2;
        assert_eq!(IPA_IOC_ADD_RT_RULE, folded);
        let folded = (3u64 << 30) | (8 << 16) | (0xcf << 8) | 13;
        assert_eq!(IPA_IOC_GET_RT_TBL, folded);
        let folded = (1u64 << 30) | (4 << 16) | (0xcf << 8) | 14;
        assert_eq!(IPA_IOC_PUT_RT_TBL, folded);
        let folded = (2u64 << 30) | (4 << 16) | (0xcf << 8) | 33;
        assert_eq!(IPA_IOC_QUERY_EP_MAPPING, folded);
        let folded = (3u64 << 30) | (8 << 16) | (0xcf << 8) | 19;
        assert_eq!(IPA_IOC_GET_HDR, folded);
        let folded = (1u64 << 30) | (4 << 16) | (0xcf << 8) | 20;
        assert_eq!(IPA_IOC_PUT_HDR, folded);
    }

    /// The lookup names a header in the same message the release does, and the
    /// kernel reads the name out of it: a message whose name is not the one the
    /// driver registered is a lookup that finds nothing.
    #[test]
    fn a_header_is_looked_up_by_a_name_the_kernel_keeps() {
        let asked = GetHdr::new(QMAP_HDR).expect("the name fits");
        assert_eq!(std::mem::size_of::<GetHdr>(), 36);
        assert_eq!(std::mem::offset_of!(GetHdr, name), 0);
        assert_eq!(std::mem::offset_of!(GetHdr, hdl), 32);
        assert_eq!(&asked.name[..QMAP_HDR.len()], QMAP_HDR.as_bytes());
        assert_eq!(asked.name[QMAP_HDR.len()], 0, "the name is ended by a NUL");
    }

    /// A name that does not fit is refused here rather than being cut short by
    /// the kernel, which would name a different header.
    #[test]
    fn a_name_that_does_not_fit_is_refused() {
        let long = "a".repeat(IPA_RESOURCE_NAME_MAX);
        assert!(GetHdr::new(&long).is_err());
    }

    /// The driver's client list names the ingress pipe it built, and the two
    /// names it could use are told apart even though one holds the other's
    /// opening: coalescing off names the plain client, and coalescing on names
    /// the coalescing one.
    #[test]
    fn the_ingress_client_is_the_one_the_driver_list_names() {
        let plain = "Client[8]: IPA_CLIENT_APPS_WAN_CONS State:IPA_PM_DEACTIVATED\nGroup: IPA_PM_GROUP_APPS Throughput: 700 Pipes: 24,";
        assert_eq!(ingress_named(plain), Some(APPS_WAN_CONS));
        let coal = "Client[8]: IPA_CLIENT_APPS_WAN_COAL_CONS State:IPA_PM_DEACTIVATED\nGroup: IPA_PM_GROUP_APPS Throughput: 700 Pipes: 23,";
        assert_eq!(ingress_named(coal), Some(APPS_WAN_COAL_CONS));
        let both = format!("{coal}\n{plain}");
        assert_eq!(
            ingress_named(&both),
            Some(APPS_WAN_COAL_CONS),
            "a list naming both is read as the coalescing client, which is the one hardware coalescing builds"
        );
        assert_eq!(ingress_named("Client[1]: ODL State:IPA_PM_DEACTIVATED"), None);
    }

    #[test]
    fn a_catch_all_rule_asks_nothing_of_the_packet() {
        let rule = FltRule::catch_all(7);
        assert_eq!(rule.action, IPA_PASS_TO_ROUTING);
        assert_eq!(rule.rt_tbl_hdl, 7);
        assert!(rule.attrib.words.iter().all(|word| *word == 0));
        assert!(rule.eq_attrib.words.iter().all(|word| *word == 0));
        assert_eq!(rule.eq_attrib_type, 0);
        assert_eq!(rule.hashable, 0);
    }

    /// A table is named by its family, its name and its handle in one message,
    /// and that message is what a lookup and a release are both sent as: the
    /// driver finds the table by name, so a release carrying less than a
    /// lookup does reads the rest of the message out of whatever follows it.
    #[test]
    fn a_table_is_named_the_same_way_where_it_is_asked_for_and_given_back() {
        let asked = GetRtTbl::new(V4, WAN_RT_TABLE, 9).expect("the table's name is not too long");
        assert_eq!(std::mem::size_of_val(&asked), 40);
        assert_eq!(asked.ip, V4);
        assert_eq!(asked.hdl, 9);
        assert_eq!(&asked.name[..WAN_RT_TABLE.len()], WAN_RT_TABLE.as_bytes());
        assert!(asked.name[WAN_RT_TABLE.len()..].iter().all(|byte| *byte == 0), "the name is padded to the field's own length");
        assert!(GetRtTbl::new(V4, &"n".repeat(IPA_RESOURCE_NAME_MAX), 0).is_err(), "a name that does not fit is refused rather than cut");
    }

    /// One rule as this kernel prints it: the fields are spread over several
    /// lines, and `rt_tbl_idx` is the field that names the table.
    fn as_log(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| format!("[  229.191873] {line}")).collect()
    }

    #[test]
    fn a_dumped_table_is_counted_by_the_rules_it_holds() {
        let dumped = as_log(&[
            "=== Filtering Table ep:2 = Hashable Rules ===",
            "ep_idx:2 rule_idx:0 act:0 rt_tbl_idx:3 ",
            "attrib_mask:00000022 retain_hdr:0 ",
            "rule_id:512 cnt_id:0 prio:0",
            "close_aggr_irq_mod 0",
            "pdn: 0, set_metadata: 0 ",
            "protocol:1 ",
            "(ofst_meq32: ofst:12 mask:0xffffffe0 val:0xc0000000) ",
            "ep_idx:2 rule_idx:1 act:0 rt_tbl_idx:3 ",
            "rule_id:513 cnt_id:0 prio:1",
            "=== Filtering Table ep:2 = Non-Hashable Rules ===",
            "-->No rules. Empty tbl or modem sys table",
        ]);
        let reading = read_filter_table(&dumped);
        assert_eq!(reading.total, 2, "a rule is counted once, however many lines its fields take");
        assert_eq!(reading.histogram(), "{3:2}", "both rules name the same table");
    }

    #[test]
    fn a_rule_names_its_table_on_a_line_of_its_own() {
        let dumped = as_log(&[
            "ep_idx:2 rule_idx:0 act:0 ",
            "rt_tbl_idx:3 ",
            "rule_id:512 cnt_id:0 prio:0",
        ]);
        let reading = read_filter_table(&dumped);
        assert_eq!(reading.total, 1);
        assert_eq!(reading.by_tbl.get(&3), Some(&1), "the table is taken wherever it is written, not from the line the rule is counted on");
    }

    #[test]
    fn an_empty_table_is_no_rules_and_not_a_failure() {
        let dumped = as_log(&[
            "=== Filtering Table ep:2 = Hashable Rules ===",
            "=== Filtering Table ep:2 = Non-Hashable Rules ===",
            "-->No rules. Empty tbl or modem sys table",
        ]);
        let reading = read_filter_table(&dumped);
        assert_eq!(reading.total, 0);
        assert_eq!(reading.histogram(), "-", "a table holding no rule names no table at all");
    }

    #[test]
    fn a_histogram_says_which_table_each_rule_points_at() {
        let dumped = as_log(&[
            "ep_idx:2 rule_idx:0 act:0 rt_tbl_idx:3 ",
            "ep_idx:2 rule_idx:1 act:0 rt_tbl_idx:4 ",
            "ep_idx:2 rule_idx:2 act:0 rt_tbl_idx:3 ",
        ]);
        let reading = read_filter_table(&dumped);
        assert_eq!(reading.total, 3);
        assert_eq!(reading.histogram(), "{3:2, 4:1}", "one entry per table, in the table's own order");
    }

    /// A rule belongs to the endpoint named above it, which is not always on
    /// the line the rule is counted on: the dump spreads a rule over several
    /// lines and the section header names the table's endpoint of its own.
    #[test]
    fn a_dumped_table_is_counted_by_the_endpoint_each_rule_sits_on() {
        let dumped = as_log(&[
            "=== Filtering Table ep:2 = Hashable Rules ===",
            "-->No rules. Empty tbl or modem sys table",
            "=== Filtering Table ep:2 = Non-Hashable Rules ===",
            "ep_idx:2 rule_idx:0 act:0 rt_tbl_idx:3 ",
            "rule_id:512 cnt_id:0 prio:0",
            "ep_idx:2 rule_idx:1 act:0 rt_tbl_idx:3 ",
            "rule_id:513 cnt_id:0 prio:1",
            "=== Filtering Table ep:10 = Hashable Rules ===",
            "-->No rules. Empty tbl or modem sys table",
            "=== Filtering Table ep:10 = Non-Hashable Rules ===",
            "ep_idx:10 rule_idx:0 act:0 rt_tbl_idx:3 ",
            "rule_id:514 cnt_id:0 prio:0",
        ]);
        let reading = read_filter_table(&dumped);
        assert_eq!(reading.total, 3);
        assert_eq!(reading.per_ep(&[]), "{2:2, 10:1}");
    }

    /// A table with no rule on it is said to have none, and not left out: the
    /// endpoint the rules are about to go on is what a run reads to see
    /// whether they arrived.
    #[test]
    fn an_endpoint_with_no_rule_of_its_own_is_counted_as_none() {
        let dumped = as_log(&[
            "=== Filtering Table ep:2 = Non-Hashable Rules ===",
            "ep_idx:2 rule_idx:0 act:0 rt_tbl_idx:3 ",
            "rule_id:512 cnt_id:0 prio:0",
        ]);
        let reading = read_filter_table(&dumped);
        assert_eq!(reading.per_ep(&[DOWNLINK_PIPE as u32]), "{2:1, 10:0}", "the downlink's own endpoint is shown while it is still empty");
        assert_eq!(FltReading::default().per_ep(&[]), "-", "a table with no rule at all names no endpoint");
    }

    /// The client is looked for by the pipe it holds, since the downlink's
    /// number is the driver's own and is not one the header names.
    #[test]
    fn the_downlink_s_client_is_the_one_holding_its_pipe() {
        let found = [(0u32, 2i32), (52, 12), (44, DOWNLINK_PIPE), (35, 24)];
        assert_eq!(downlink_client(&found), Some(44), "the client is found by its pipe and not by its number");
        assert_eq!(downlink_client(&[(0, 2), (52, 12), (35, 24)]), None, "no client holding the pipe is nothing found, and not the nearest one");
        assert_eq!(downlink_client(&[]), None, "a driver that answered nothing found nothing");
        assert_eq!(FLT_EP_DEFAULT, Q6_WAN_PROD, "the fallback is the client the rules went on before the pipe was looked for");
    }

    #[test]
    fn the_value_of_a_field_is_the_first_number_after_its_name() {
        assert_eq!(number_after(" 0x3\n"), Some(3));
        assert_eq!(number_after("\t0X1f "), Some(31));
        assert_eq!(number_after(": 12"), Some(12));
        assert_eq!(number_after("=0"), Some(0));
        assert_eq!(number_after(" the rest of the line"), None, "a field with no number after it names no table");
    }

    /// A probe's row is the line a run's output is grepped by: the client,
    /// the pipe it holds, and what the driver answered — with the errno as
    /// the number itself where there is one, and as none where the driver
    /// answered about the rule rather than refusing the request.
    #[test]
    fn a_probe_row_says_the_client_the_pipe_and_the_errno() {
        let refused = Refused {
            errno: Some(22),
            said: String::from("was refused: the driver answered -1, Invalid argument (os error 22) (EINVAL)"),
        };
        assert_eq!(probe_row(53, 22, refused.probe_said()), "probe: client 53 pipe 22 refused errno=22 EINVAL");
        let answered = Refused {
            errno: None,
            said: String::from("was not added: its own status is 5"),
        };
        assert_eq!(
            probe_row(52, 12, answered.probe_said()),
            "probe: client 52 pipe 12 refused errno=none, was not added: its own status is 5"
        );
        assert_eq!(
            probe_row(52, 12, String::from("accepted handle=9 delta=1 removed")),
            "probe: client 52 pipe 12 accepted handle=9 delta=1 removed"
        );
    }
}
