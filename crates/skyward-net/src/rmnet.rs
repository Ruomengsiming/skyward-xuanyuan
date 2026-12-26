//! The data path a modem's data call rides on: the IPA channel behind it,
//! the rmnet link, its address, and the default route through it.
//!
//! A recovery has no program that speaks for any of these. There is no
//! `/sbin`, and the toybox a recovery carries ships no `ip` applet, so the
//! link is made and configured the way `ip` makes it — over rtnetlink — and
//! the IPA driver is programmed through the ioctl its own channel setup
//! needs. Both are what the phone's own system does, sent from here.

use std::ffi::CStr;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use anyhow::{Context, Result, bail, ensure};

/// The links the IPA driver's data path hangs under, by the names it gives
/// them: the number after `rmnet_ipa` is the boot's, not a phone's, so every
/// one is looked for rather than the first.
const IPA_LINKS: [&str; 4] = ["rmnet_ipa0", "rmnet_ipa1", "rmnet_ipa2", "rmnet_ipa3"];

/// The driver's own control device, where the kernel gives it one.
const IPA_DEVICE: &str = "/dev/ipa";
/// Where the driver keeps its own counters: one reading a line, under the name
/// the driver gives it. It is what says whether each pipe of the data path was
/// set up and whether it carried anything.
pub const IPA_STATS: &str = "/sys/kernel/debug/ipa/stats";
/// The ioctl a data-path request is sent through, and the six words it
/// carries: the request in the first, its arguments after it.
const IPA_IOCTL: u64 = 0x89fd;
/// What the driver holds for the data path: the endpoint and pipe ids the
/// channel is programmed with.
pub const IPA_REPORT: u32 = 3;
/// The pipes alone, for a kernel whose report leaves them out.
pub const IPA_PIPES: u32 = 0x10;
/// The aggregation the call's channel is programmed with, and its formats.
pub const IPA_AGGREGATION: u32 = 6;
pub const IPA_FORMATS: u32 = 7;
/// The request that registers a link as the one a mux rides on. Unlike the
/// two above, this one is what the downlink needs: without it the kernel
/// hands the call's packets to no link at all.
pub const IPA_REGISTER: u32 = 5;

/// The rtnetlink families of message this module sends, and the flags and
/// attribute numbers they carry. They are the kernel's own numbers, which a
/// recovery has no header for.
const NLMSG_ERROR: u16 = 2;
/// The parts of an acknowledgement that say what it was about: the message
/// the kernel put behind a refusal, and where in the message it looked.
const NLMSGERR_ATTR_MSG: u16 = 1;
const NLMSGERR_ATTR_OFFS: u16 = 2;
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_ACK: u16 = 0x4;
const NLM_F_REPLACE: u16 = 0x100;
const NLM_F_EXCL: u16 = 0x200;
const NLM_F_CREATE: u16 = 0x400;
const RTM_NEWLINK: u16 = 16;
const RTM_DELLINK: u16 = 17;
const RTM_NEWADDR: u16 = 20;
const RTM_NEWROUTE: u16 = 24;
const IFLA_IFNAME: u16 = 3;
const IFLA_LINK: u16 = 5;
const IFLA_MTU: u16 = 4;
const IFLA_LINKINFO: u16 = 18;
const IFLA_INFO_KIND: u16 = 1;
const IFLA_INFO_DATA: u16 = 2;
const IFLA_RMNET_MUX_ID: u16 = 1;
const IFLA_RMNET_FLAGS: u16 = 2;

/// The two bits of `ifla_rmnet_flags` this link asks for.
///
/// `INGRESS_DEAGGREGATION` (1 << 0) makes rmnet take the aggregated buffer
/// apart instead of leaving it to the IPA. `INGRESS_MAP_CKSUMV5` (1 << 4)
/// is the one that says the 4 bytes after the MAP header are the version 5
/// checksum header: the IPA is told to offload the downlink checksum, so every
/// frame it hands up is MAP header + 4-byte checksum header + payload. Without
/// this bit rmnet pulls only the MAP header and passes the checksum header on
/// as if it were the IP header — the first nibble is not 4, no protocol
/// handler matches, and the core drops the frame (`rx_dropped` rises, the
/// interface's own `rx_packets` already has it).
const RMNET_INGRESS_DEAGGREGATION: u32 = 1 << 0;
const RMNET_INGRESS_MAP_CKSUMV5: u32 = 1 << 4;
const RMNET_FLAGS: u32 = RMNET_INGRESS_DEAGGREGATION | RMNET_INGRESS_MAP_CKSUMV5;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;
/// Said of a route's router: it is on the link even where no route to it says
/// so, which is how a router that is in no subnet route of the link's is
/// taken.
const RTNH_F_ONLINK: u32 = 4;
const NLA_F_NESTED: u16 = 0x8000;
const RT_TABLE_MAIN: u8 = 254;
const RTPROT_BOOT: u8 = 3;
const RT_SCOPE_UNIVERSE: u8 = 0;
const RTN_UNICAST: u8 = 1;
/// The one flag a link is brought up with, in the kernel's own numbering.
const IFF_UP: u32 = 0x1;

/// The ioctl a link's settings are read and set through, and the requests this
/// module sends through it: the names of the link's features, and those
/// features as the kernel offers them, holds them and was asked for them.
const SIOCETHTOOL: u64 = 0x8946;
const ETHTOOL_GSTRINGS: u32 = 0x0000_001b;
/// The two feature requests sit next to each other in the kernel's numbering, and
/// here they were written one place apart from it, so every read of the features
/// went out as the write and was measured as one: the kernel wants a write's size
/// field to be exactly the block count it counts, found it short, and answered
/// EINVAL. The names were asked for with the right number all along, which is why
/// the feature could be found and still never read.
const ETHTOOL_GFEATURES: u32 = 0x0000_003a;
const ETHTOOL_SFEATURES: u32 = 0x0000_003b;
/// The set of names `ETHTOOL_GSTRINGS` is asked for: the link's features, one
/// name a string, in the order the feature bits are numbered.
const ETH_SS_FEATURES: u32 = 4;
const ETH_GSTRING_LEN: usize = 32;
/// The feature the IPA driver reads to decide whether the channel it sets up
/// coalesces what the modem sends, by the name the kernel gives it.
const GRO_HW: &str = "rx-gro-hw";
/// The feature hardware coalescing is dropped without: every packet the hardware
/// merges has to have had its checksum verified there too, so the kernel takes a
/// request that names only the coalescing and then leaves the link without it.
///
/// The name is the kernel's own, from `netdev_features_strings[]`, and not the
/// one `ethtool` prints: the userspace tool calls this bit `rx-checksumming`,
/// while the table the kernel answers `ETHTOOL_GSTRINGS` with calls it
/// `rx-checksum`.
const RX_CHECKSUM: &str = "rx-checksum";
/// How many blocks of 32 feature bits this has room for. The kernel counts a
/// link's features in blocks of its own and says how many it counts when the
/// features are asked for, so this is the room that count is read into rather
/// than the count itself, which is what the requests are given.
const FEATURE_BLOCKS_CAPACITY: usize = 3;
/// How many feature names are read at most. The kernel writes its table of
/// names whole, whatever length is asked for, so this is room for any of them
/// rather than room for the bits above.
const FEATURE_NAMES: usize = 192;

/// How long the kernel gets to answer a netlink message.
const ANSWER: std::time::Duration = std::time::Duration::from_secs(3);

/// The IPA link the modem's data path hangs under, if the kernel made one.
pub fn ipa_link() -> Option<&'static str> {
    IPA_LINKS.into_iter().find(|name| std::path::Path::new(&format!("/sys/class/net/{name}")).exists())
}

/// What the IPA driver answered a data-path request with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The six words as the driver left them, which is the request with
    /// whatever it filled in.
    pub words: [u32; 6],
    /// Whether the driver refused the request as one it already holds. Only
    /// the two channel requests can be answered that way; everything else
    /// that fails is a failure.
    pub already: bool,
    /// What the kernel showed when the answer was read as the programming
    /// being held already. That reading rests on it, so it is carried out of
    /// here for the step to say: a run whose downlink carries nothing is read
    /// against what the counters said before the call, not after it.
    pub evidence: Option<Evidence>,
}

/// What the kernel shows of the data path, which is the whole of what tells
/// one `EINVAL` from another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// The link the request was sent for, and whether the kernel still has it.
    pub link: String,
    pub present: bool,
    /// Whether the driver's own counters name the pipe that reads what the
    /// modem sends, which is the pipe the channel's ingress side is set up on.
    /// `None` where the counters could not be read at all, so that nothing is
    /// concluded from readings that were never seen.
    pub cons: Option<bool>,
}

impl std::fmt::Display for Evidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let link = if self.present {
            format!("{} is there", self.link)
        } else {
            format!("{} is gone", self.link)
        };
        let cons = match self.cons {
            Some(true) => String::from("the driver's counters name the CONS pipe"),
            Some(false) => format!("no reading in {IPA_STATS} names a CONS pipe, so the ingress side was never set up"),
            None => format!("{IPA_STATS} could not be read, so whether the CONS pipe is there is unknown"),
        };
        write!(f, "{link}; {cons}")
    }
}

/// What the kernel shows of the data path right now: the link, and what the
/// driver's own counters name.
pub fn evidence(link: &str) -> Evidence {
    let counters = stats();
    Evidence {
        link: link.to_string(),
        present: exists(link),
        cons: counters.as_deref().map(cons_named),
    }
}

/// The driver's own counters as the kernel writes them, where they can be
/// read and hold anything: a file that is there and empty is one that says
/// nothing of any pipe.
pub fn stats() -> Option<String> {
    std::fs::read_to_string(IPA_STATS).ok().filter(|held| !held.trim().is_empty())
}

/// The readings in that file, by the name each is written under: the driver
/// writes one a line, as `name: number`.
pub fn counters(stats: &str) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    for line in stats.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.split_whitespace().next().unwrap_or_default().replace(',', "");
        let Ok(value) = value.parse::<u64>() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        found.push((name.to_string(), value));
    }
    found
}

/// Whether the counters name the pipe that reads what the modem sends: the
/// driver calls it `CONS`, and a channel whose ingress side was never set up
/// has no reading of it at all.
pub fn cons_named(counters: &str) -> bool {
    counters.lines().any(|line| line.to_ascii_lowercase().contains("cons"))
}

/// Programme the data path of `link`, or ask the driver what it holds.
///
/// `words` is the request and its arguments. The driver answers on its own
/// control device where the kernel has one, and through the link's ioctl
/// where the driver is the older one that answered there; the first that
/// answers is the one this boot has.
pub fn ipa(link: &str, words: [u32; 6]) -> Result<Answer> {
    let mut refused = Vec::new();
    for via in [Via::Device, Via::Socket] {
        let fd = match via.open() {
            Ok(fd) => fd,
            Err(e) => {
                refused.push(format!("{} ({e})", via.named()));
                continue;
            }
        };
        let mut data = words;
        let mut request = ifreq(link)?;
        request.ifr_ifru.ifru_data = data.as_mut_ptr().cast();
        // SAFETY: the request names a link the kernel knows, its data is the
        // six words the driver reads, and both live until the call returns.
        let answered = unsafe { libc::ioctl(fd.as_raw_fd(), IPA_IOCTL as _, &mut request as *mut libc::ifreq) };
        if answered == 0 {
            return Ok(Answer { words: data, already: false, evidence: None });
        }
        let error = std::io::Error::last_os_error();
        // EINVAL is what the driver answers for the two channel requests when
        // it holds that programming already, which is the state a second dial
        // in the same boot starts from — and also what it answers when the
        // channel those requests would programme was never set up, which is
        // what a driver probed before the modem was up looks like. The errno
        // does not tell the two apart, so the kernel is asked what it shows:
        // the CONS pipe the ingress side is set up on is in the driver's own
        // counters, or it is not. The mux registration and every other errno
        // stay fatal.
        if error.raw_os_error() == Some(libc::EINVAL) && matches!(words[0], IPA_AGGREGATION | IPA_FORMATS) {
            let evidence = evidence(link);
            log(&format!(
                "rmnet: request {} returned {answered}, {}, on {}; {evidence}",
                words[0],
                errno(libc::EINVAL),
                via.named()
            ));
            // A channel whose ingress side was never set up reads no packet at
            // all, and reading that EINVAL as the programming being held would
            // carry the run on into a call that carries nothing — which is the
            // whole of what a dial ending with no packet read looks like. So
            // that one state is a failure, and the others are not.
            if evidence.cons == Some(false) {
                bail!(
                    "the IPA driver answered request {} with {answered} ({}) on {}; {evidence}",
                    words[0],
                    errno(libc::EINVAL),
                    via.named()
                );
            }
            return Ok(Answer { words: data, already: true, evidence: Some(evidence) });
        }
        refused.push(format!("{} ({error})", via.named()));
    }
    bail!(
        "the IPA driver took no data-path request {} on any of {}",
        words[0],
        refused.join("; ")
    )
}

/// The ioctl a V2 data-path request is sent through, and the type that asks for
/// the egress pipes to be set up.
const IPA_IOCTL_V2: u64 = 0x89fe;
const EGRESS_FORMAT_V2: u32 = 0x0000;

/// One egress pipe's parameters, `struct rmnet_egress_param` field for field.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EgressParam {
    pub egress_ep_type: u32,
    pub pipe_setup_status: u32,
    pub cs_offload_en: u32,
    pub aggr_en: u32,
    pub ulso_en: u32,
    pub ipid_min_max_idx: u32,
    pub int_modt: u32,
    pub int_modc: u32,
}

/// `struct egress_format_v2`: where the pipe parameters are and how many.
#[repr(C)]
struct EgressFormatV2 {
    egress_param_ptr: u64,
    egress_param_size: u32,
    number_of_eps: u32,
}

/// `struct rmnet_ioctl_extended_s_v2`: what the ioctl itself carries.
#[repr(C)]
struct ExtendedV2 {
    ioctl_ptr: u64,
    ioctl_data_size: u32,
    extended_v2_ioctl_type: u32,
}

/// What the driver answers about a pipe it was asked to set up.
pub const PIPE_SUCCESS: u32 = 0;
pub const PIPE_FAILURE: u32 = 1;
pub const PIPE_EXISTS: u32 = 2;

/// Set the uplink's pipe up through the V2 request, and answer what the driver
/// says of it.
///
/// The older request is the one this module used to send, and the driver has a
/// path where it answers without setting anything up: on a platform it reports
/// as APQ, `handle3_egress_format` returns before the pipe is made
/// (`rmnet_ipa.c:1881-1888`). Nothing says so in the answer — it is a plain
/// success — and what it leaves behind is a link that hands packets to an
/// endpoint that was never configured, which the driver logs as `pipe 2 not
/// valid`. The V2 request has no such branch: it goes straight to
/// `ipa3_setup_apps_wan_prod_pipes`, and it answers with the pipe's own status,
/// which is the reading this returns.
pub fn ipa_egress_v2(link: &str) -> Result<u32> {
    let mut params = [EgressParam {
        egress_ep_type: 0,
        pipe_setup_status: PIPE_FAILURE,
        cs_offload_en: 1,
        aggr_en: 1,
        // The V2 request is the one that decides the event ring's interrupt
        // moderation for this pipe: `ipa_dp.c:6905-6915` takes both numbers
        // straight out of this struct when the request came in that way, and
        // skips the driver's own defaults. A count of zero is a ring that
        // never raises the completion interrupt, which is a link that submits
        // packets and never hears that any of them went. These are the
        // driver's own defaults (`ipa_dp.c:83-84`).
        int_modt: 16,
        int_modc: 20,
        ..EgressParam::default()
    }];
    let mut format = EgressFormatV2 {
        egress_param_ptr: params.as_mut_ptr() as usize as u64,
        egress_param_size: std::mem::size_of::<EgressParam>() as u32,
        number_of_eps: params.len() as u32,
    };
    let mut asked = ExtendedV2 {
        ioctl_ptr: std::ptr::addr_of_mut!(format) as usize as u64,
        ioctl_data_size: std::mem::size_of::<EgressFormatV2>() as u32,
        extended_v2_ioctl_type: EGRESS_FORMAT_V2,
    };
    let mut refused = Vec::new();
    for via in [Via::Device, Via::Socket] {
        let fd = match via.open() {
            Ok(fd) => fd,
            Err(e) => {
                refused.push(format!("{} ({e})", via.named()));
                continue;
            }
        };
        let mut request = ifreq(link)?;
        request.ifr_ifru.ifru_data = std::ptr::addr_of_mut!(asked).cast();
        // SAFETY: the request names a link the kernel knows, its data is the
        // V2 message, and both live until the call returns.
        let answered = unsafe { libc::ioctl(fd.as_raw_fd(), IPA_IOCTL_V2 as _, &mut request as *mut libc::ifreq) };
        if answered == 0 {
            return Ok(params[0].pipe_setup_status);
        }
        let error = std::io::Error::last_os_error();
        refused.push(format!("{} ({error})", via.named()));
    }
    bail!("the IPA driver took no egress V2 request on any of {}", refused.join("; "))
}

/// Where a data-path request can be sent on this kernel.
#[derive(Debug, Clone, Copy)]
enum Via {
    /// The driver's own control device.
    Device,
    /// A socket named for the link, which the older driver answered on.
    Socket,
}

impl Via {
    fn open(self) -> std::io::Result<OwnedFd> {
        let fd = match self {
            Via::Device => {
                let path = std::ffi::CString::new(IPA_DEVICE).expect("the device path holds no NUL");
                // SAFETY: the path is a valid C string and the flags are ones open takes.
                unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) }
            }
            // SAFETY: AF_INET and SOCK_DGRAM are a socket() takes, and the fd is checked below.
            Via::Socket => unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) },
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the fd was just made and nothing else holds it.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn named(self) -> &'static str {
        match self {
            Via::Device => IPA_DEVICE,
            Via::Socket => "the link's own socket",
        }
    }
}

/// An `ifreq` naming `interface`, which is how both ways of asking the IPA
/// driver say which link the request is about.
fn ifreq(interface: &str) -> Result<libc::ifreq> {
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    ensure!(
        interface.len() < request.ifr_name.len(),
        "{interface} is too long a name for an interface"
    );
    for (to, from) in request.ifr_name.iter_mut().zip(interface.bytes()) {
        *to = from as libc::c_char;
    }
    Ok(request)
}

/// The kernel's number for `interface`, which rtnetlink asks for by.
pub fn ifindex(interface: &str) -> Result<u32> {
    let name = std::ffi::CString::new(interface).with_context(|| format!("{interface} holds a NUL"))?;
    // SAFETY: the name is a valid C string and is only read.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    ensure!(index != 0, "no interface named {interface}");
    Ok(index)
}

/// Whether the kernel has an interface by that name.
pub fn exists(interface: &str) -> bool {
    std::path::Path::new(&format!("/sys/class/net/{interface}")).exists()
}

/// Make an `rmnet` link named `name` under the link `parent`, riding `mux`.
///
/// The driver flags are left out of the message on purpose. The kernel starts
/// the link at `RMNET_FLAGS_INGRESS_DEAGGREGATION` by itself, which is the
/// whole of what is asked for — the downlink arrives aggregated, and a link
/// not told to take it apart reads no packet at all — and the attribute is the
/// one part of the message whose size the kernel measures against its own
/// `struct ifla_rmnet_flags`: an eight-byte pair was refused with `ERANGE`
/// where this phone's kernel keeps a wider one, while the flags themselves
/// cannot ask for anything the default does not already give.
pub fn create_link(name: &str, parent: &str, mux: u16) -> Result<()> {
    let under = ifindex(parent)?;
    rtnetlink(RTM_NEWLINK, NLM_F_CREATE | NLM_F_EXCL, &new_link(name, under, mux))
        .with_context(|| format!("make the rmnet link {name} under {parent}"))
}

/// Take an interface away.
pub fn delete_link(interface: &str) -> Result<()> {
    let index = ifindex(interface)?;
    let mut body = vec![0u8; 16];
    body[0] = libc::AF_UNSPEC as u8;
    body[4..8].copy_from_slice(&index.to_ne_bytes());
    rtnetlink(RTM_DELLINK, 0, &body).with_context(|| format!("take {interface} away"))
}

/// Bring an interface up, and give it `mtu` where one is named.
pub fn link_up(interface: &str, mtu: Option<u32>) -> Result<()> {
    let index = ifindex(interface)?;
    let mut body = vec![0u8; 16];
    body[0] = libc::AF_UNSPEC as u8;
    body[4..8].copy_from_slice(&index.to_ne_bytes());
    body[8..12].copy_from_slice(&IFF_UP.to_ne_bytes());
    body[12..16].copy_from_slice(&IFF_UP.to_ne_bytes());
    if let Some(mtu) = mtu {
        body.extend_from_slice(&attribute(IFLA_MTU, &mtu.to_ne_bytes()));
    }
    rtnetlink(RTM_NEWLINK, 0, &body).with_context(|| match mtu {
        Some(mtu) => format!("bring {interface} up with an mtu of {mtu}"),
        None => format!("bring {interface} up"),
    })
}

/// The names `ETHTOOL_GSTRINGS` answers with, as the kernel copies them back:
/// the header, then the strings themselves, each `ETH_GSTRING_LEN` bytes and
/// ended by a NUL.
#[repr(C)]
struct GStrings {
    cmd: u32,
    string_set: u32,
    len: u32,
    data: [u8; ETH_GSTRING_LEN * FEATURE_NAMES],
}

/// One block of 32 feature bits as `ETHTOOL_GFEATURES` reads it: the ones the
/// link offers, the ones it was asked for, the ones it holds, and the ones
/// that were never anyone's to change.
#[repr(C)]
#[derive(Clone, Copy)]
struct FeatureBlockRead {
    avail: u32,
    requested: u32,
    active: u32,
    never_changed: u32,
}

#[repr(C)]
struct GFeatures {
    cmd: u32,
    size: u32,
    features: [FeatureBlockRead; FEATURE_BLOCKS_CAPACITY],
}

/// One block of 32 feature bits as `ETHTOOL_SFEATURES` writes it: the bits
/// being written, then what they are set to.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FeatureBlockWrite {
    available: u32,
    requested: u32,
}

#[repr(C)]
struct SFeatures {
    cmd: u32,
    size: u32,
    features: [FeatureBlockWrite; FEATURE_BLOCKS_CAPACITY],
}

/// What `ETHTOOL_GFEATURES` shows of a link: the blocks of 32 feature bits, and
/// how many of them the kernel counts its features in, which is the count both
/// requests are sized by.
struct Features {
    blocks: u32,
    held: [FeatureBlockRead; FEATURE_BLOCKS_CAPACITY],
}

/// Turn `NETIF_F_GRO_HW` on for `link`, and say which bit it is and whether the
/// link ended up carrying it.
///
/// The IPA driver only gives the channel a coalescing ingress endpoint where the
/// link carries that feature, and the link this module makes is made without it,
/// so a call whose downlink reads nothing is what the channel looks like. A
/// recovery carries no `ethtool` and this kernel keeps no `features` file under
/// sysfs, so the bit is found by the name the kernel gives it and set through the
/// ioctl `ethtool` itself sends.
///
/// The checksum is asked for with it: hardware coalescing is dropped again unless
/// the link verifies the checksum in hardware, and the kernel does that by taking
/// the request and leaving the link without the feature. A run that asked for the
/// coalescing alone therefore read back as asked for and never as held.
pub fn enable_rx_gro_hw(link: &str) -> Result<String> {
    let names = feature_names(link)?;
    let find = |wanted: &str| {
        names
            .iter()
            .position(|name| name.as_slice() == wanted.as_bytes())
            .ok_or_else(|| anyhow::anyhow!("the kernel names no {wanted} among the {} features of {link}", names.len()))
    };
    let gro = find(GRO_HW)?;
    let checksum = find(RX_CHECKSUM)?;
    let shown = features(link)?;
    let at = |bit: usize, name: &str| -> Result<(usize, u32)> {
        let (block, mask) = (bit / 32, 1u32 << (bit % 32));
        ensure!(
            block < shown.blocks as usize,
            "{name} is bit {bit}, past the {} blocks of features {link} counts",
            shown.blocks
        );
        Ok((block, mask))
    };
    let (gro_block, gro_mask) = at(gro, GRO_HW)?;
    let (checksum_block, checksum_mask) = at(checksum, RX_CHECKSUM)?;
    ensure!(
        shown.held[gro_block].avail & gro_mask != 0,
        "{link} does not offer {GRO_HW}: bit {gro} is not one it can be asked for"
    );
    ensure!(
        shown.held[checksum_block].avail & checksum_mask != 0,
        "{link} does not offer {RX_CHECKSUM}, which {GRO_HW} is dropped without"
    );
    if shown.held[gro_block].active & gro_mask != 0 {
        return Ok(format!("{GRO_HW} is bit {gro}; it was already held"));
    }
    let mut set = SFeatures {
        cmd: ETHTOOL_SFEATURES,
        size: shown.blocks,
        features: [FeatureBlockWrite::default(); FEATURE_BLOCKS_CAPACITY],
    };
    set.features[checksum_block].available |= checksum_mask;
    set.features[checksum_block].requested |= checksum_mask;
    set.features[gro_block].available |= gro_mask;
    set.features[gro_block].requested |= gro_mask;
    ethtool(link, &mut set, &format!("turn {GRO_HW} on"))?;
    let after = features(link)?;
    let held = after.held[gro_block];
    // Asked for is not the same as held, and the driver's gate reads only the
    // second, so a run is told which of the two it ended up with rather than that
    // the request was taken.
    Ok(format!(
        "{GRO_HW} is bit {gro} and {RX_CHECKSUM} bit {checksum}; asked for {:#x}, held {:#x} of {:#x} offered",
        held.requested & gro_mask,
        held.active & gro_mask,
        held.avail & gro_mask
    ))
}

/// The names `ETHTOOL_GSTRINGS` answers with, each cut at its own end.
///
/// The names are in the order the bits are numbered, so a name's place among them
/// is its bit. Asked with no length, the kernel answers how many names it has; the
/// names themselves are read on a second ask of that length.
fn feature_names(link: &str) -> Result<Vec<Vec<u8>>> {
    let mut names = GStrings {
        cmd: ETHTOOL_GSTRINGS,
        string_set: ETH_SS_FEATURES,
        len: 0,
        data: [0; ETH_GSTRING_LEN * FEATURE_NAMES],
    };
    ethtool(link, &mut names, "ask how many features it has")?;
    let count = names.len as usize;
    ensure!(
        count <= FEATURE_NAMES,
        "{link} has {count} features, more than the {FEATURE_NAMES} this reads"
    );
    names.len = count as u32;
    ethtool(link, &mut names, "read the names of its features")?;
    Ok(names
        .data
        .as_chunks::<ETH_GSTRING_LEN>()
        .0
        .iter()
        .take(count)
        .map(|name| name.split(|byte| *byte == 0).next().unwrap_or_default().to_vec())
        .collect())
}

/// What the kernel shows of `link`'s features, a block at a time, and how many
/// blocks of them it counts.
///
/// The old `ethtool` path measures the `size` it is given against the block
/// count its own `NETDEV_FEATURE_COUNT` makes, and turns away every other with
/// `EINVAL` — but it writes that count back into `size` before it does, so the
/// count is read from a first ask of one block whose refusal is not the answer,
/// and the features are then read with it on a second ask.
fn features(link: &str) -> Result<Features> {
    let mut read = GFeatures {
        cmd: ETHTOOL_GFEATURES,
        size: 1,
        features: [FeatureBlockRead { avail: 0, requested: 0, active: 0, never_changed: 0 }; FEATURE_BLOCKS_CAPACITY],
    };
    let _ = ethtool(link, &mut read, "ask how many blocks of features it has");
    let blocks = read.size;
    ensure!(
        blocks as usize <= FEATURE_BLOCKS_CAPACITY,
        "{link} counts {blocks} blocks of features, more than the {FEATURE_BLOCKS_CAPACITY} this has room for"
    );
    read.size = blocks;
    ethtool(link, &mut read, "read its features")?;
    Ok(Features { blocks, held: read.features })
}

/// Send one `SIOCETHTOOL` request for `link`, naming `request` as its data.
fn ethtool<T>(link: &str, request: &mut T, what: &str) -> Result<()> {
    let fd = Via::Socket.open().with_context(|| format!("could not {what} {link}"))?;
    let mut named = ifreq(link)?;
    named.ifr_ifru.ifru_data = (request as *mut T).cast();
    // SAFETY: the request names a link the kernel knows, its data is `request`,
    // which outlives the call, and this is one of the ioctls taken on a socket.
    let answered = unsafe { libc::ioctl(fd.as_raw_fd(), SIOCETHTOOL as _, &mut named as *mut libc::ifreq) };
    // A write of the features answers with the bits it could not honour rather
    // than with zero, so a non-negative answer is one the kernel took.
    ensure!(answered >= 0, "could not {what} {link}: {}", std::io::Error::last_os_error());
    Ok(())
}

/// Give `interface` the address `address`, of which `prefix` bits are the
/// network's.
pub fn add_address(interface: &str, address: Ipv4Addr, prefix: u8) -> Result<()> {
    let index = ifindex(interface)?;
    let mut body = Vec::with_capacity(32);
    body.push(libc::AF_INET as u8);
    body.push(prefix);
    body.push(0); // ifa_flags
    body.push(RT_SCOPE_UNIVERSE);
    body.extend_from_slice(&index.to_ne_bytes());
    // The kernel reads the local address by its own name; the link is not a
    // point-to-point one, so both names carry the same address, as `ip` sends.
    for tag in [IFA_LOCAL, IFA_ADDRESS] {
        body.extend_from_slice(&attribute(tag, &address.octets()));
    }
    rtnetlink(RTM_NEWADDR, NLM_F_CREATE | NLM_F_EXCL, &body)
        .with_context(|| format!("give {interface} the address {address}/{prefix}"))
}

/// Send everything through `gateway` on `interface`, losing to a link that
/// holds a route of its own, and say which form of the route the kernel took.
///
/// The call's mask is `/32` and its router is the very address the link holds,
/// so the router is in no subnet route of the link's: it is only there as the
/// link's own address. The kernel takes a router as reachable where it finds a
/// route to it, so the plain form is tried first; `onlink` is the form that
/// says the router is on the link whether a route says so or not; and a
/// point-to-point link needs no router at all, so the link alone is the last
/// form tried.
///
/// `metric` is how the kernel ranks the route against the others: the bigger
/// the number, the later it is taken, which is what keeps a Wi-Fi link's own
/// default route ahead of this one while both are up.
pub fn add_default_route(interface: &str, gateway: Ipv4Addr, metric: u32) -> Result<String> {
    let index = ifindex(interface)?;
    let forms = [
        (Some(gateway), 0, format!("through {gateway}")),
        (Some(gateway), RTNH_F_ONLINK, format!("through {gateway}, on the link by hand")),
        (None, 0, format!("out of {interface}, which needs no router")),
    ];
    let mut refusal = None;
    for (via, route_flags, said) in forms {
        let body = default_route(index, via, route_flags, metric);
        match rtnetlink(RTM_NEWROUTE, NLM_F_CREATE | NLM_F_REPLACE, &body) {
            Ok(()) => return Ok(said),
            Err(e) => {
                refusal.get_or_insert(e);
            }
        }
    }
    let last = refusal.expect("three forms of the route were tried");
    Err(last).with_context(|| format!("route everything on {interface} at metric {metric}"))
}

/// The body of the message that adds a default route on `index`, through
/// `via` where one is named, under the flags the route itself is made with.
fn default_route(index: u32, via: Option<Ipv4Addr>, route_flags: u32, metric: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(48);
    body.push(libc::AF_INET as u8);
    body.push(0); // rtm_dst_len: a default route
    body.push(0); // rtm_src_len
    body.push(0); // rtm_tos
    body.push(RT_TABLE_MAIN);
    body.push(RTPROT_BOOT);
    body.push(RT_SCOPE_UNIVERSE);
    body.push(RTN_UNICAST);
    body.extend_from_slice(&route_flags.to_ne_bytes()); // rtm_flags
    body.extend_from_slice(&attribute(RTA_DST, &[0, 0, 0, 0]));
    if let Some(via) = via {
        body.extend_from_slice(&attribute(RTA_GATEWAY, &via.octets()));
    }
    body.extend_from_slice(&attribute(RTA_OIF, &index.to_ne_bytes()));
    body.extend_from_slice(&attribute(RTA_PRIORITY, &metric.to_ne_bytes()));
    body
}

/// The mtu an interface holds, as the kernel says it does.
pub fn mtu(interface: &str) -> Option<u32> {
    std::fs::read_to_string(format!("/sys/class/net/{interface}/mtu")).ok()?.trim().parse().ok()
}

/// How many leading bits of `mask` are set, which is how a mask is written
/// after an address: `None` where the set bits are not all at its front,
/// which is not a mask at all.
pub fn prefix(mask: Ipv4Addr) -> Option<u8> {
    let bits = u32::from_be_bytes(mask.octets());
    let ones = bits.leading_ones();
    (bits.count_ones() == ones).then_some(ones as u8)
}

/// One interface the kernel has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub name: String,
    pub up: bool,
}

/// The interfaces the kernel has, by the prefix their names carry.
pub fn links(prefix: &str) -> Vec<Link> {
    let mut found: Vec<Link> = std::fs::read_dir("/sys/class/net")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                .filter(|name| name.starts_with(prefix))
                .map(|name| {
                    let flags = std::fs::read_to_string(format!("/sys/class/net/{name}/flags")).unwrap_or_default();
                    Link { up: is_up(&flags), name }
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// Whether a link's own flags, as sysfs writes them, have it up.
fn is_up(flags: &str) -> bool {
    u32::from_str_radix(flags.trim(), 16).map(|flags| flags & IFF_UP != 0).unwrap_or(false)
}

/// The IPv4 addresses an interface holds, each with the bits of it that are
/// the network's.
pub fn addresses(interface: &str) -> Vec<(Ipv4Addr, u8)> {
    let mut held = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills in a list this function frees below, and the
    // list is only walked, never written.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return held;
    }
    let mut at = list;
    while !at.is_null() {
        // SAFETY: at walks the list getifaddrs made, and every node of it is
        // a valid ifaddrs until the list is freed below.
        let node = unsafe { &*at };
        let named = unsafe { CStr::from_ptr(node.ifa_name) }.to_string_lossy().into_owned();
        let (address, mask) = (node.ifa_addr, node.ifa_netmask);
        if named == interface && !address.is_null() && !mask.is_null() {
            // SAFETY: the family says what each sockaddr is, and only an
            // AF_INET one is read as a sockaddr_in.
            let family = unsafe { (*address).sa_family };
            if family == libc::AF_INET as libc::sa_family_t {
                // SAFETY: both are AF_INET sockaddrs, which is a sockaddr_in.
                let (address, mask) = unsafe {
                    (
                        &*(address as *const libc::sockaddr_in),
                        &*(mask as *const libc::sockaddr_in),
                    )
                };
                let address = Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr));
                if let Some(prefix) = prefix(Ipv4Addr::from(u32::from_be(mask.sin_addr.s_addr))) {
                    held.push((address, prefix));
                }
            }
        }
        at = node.ifa_next;
    }
    // SAFETY: the list came from getifaddrs above and is freed once.
    unsafe { libc::freeifaddrs(list) };
    held
}

/// One route the kernel's own table holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub interface: String,
    pub destination: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub metric: u32,
}

/// The routes the kernel's own table holds, as `/proc/net/route` writes them.
pub fn routes() -> Vec<Route> {
    let table = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    table.lines().skip(1).filter_map(route).collect()
}

/// One line of that table: the interface, then the destination, the gateway
/// and the mask as hexadecimal numbers in the order the octets lie in
/// memory, then the metric after two counts and two widths nothing here
/// reads.
fn route(line: &str) -> Option<Route> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 7 {
        return None;
    }
    let at = |field: usize| -> Option<Ipv4Addr> {
        let held = u32::from_str_radix(fields[field], 16).ok()?;
        Some(Ipv4Addr::from(held.to_le_bytes()))
    };
    Some(Route {
        interface: fields[0].to_string(),
        destination: at(1)?,
        gateway: at(2)?,
        mask: at(7)?,
        metric: fields[6].parse().ok()?,
    })
}

/// One netlink attribute: its type, its length, its value, padded out to the
/// four-byte boundary the next one starts on.
fn attribute(tag: u16, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + value.len() + 3);
    out.extend_from_slice(&((4 + value.len()) as u16).to_ne_bytes());
    out.extend_from_slice(&tag.to_ne_bytes());
    out.extend_from_slice(value);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

/// The body of the message that makes an `rmnet` link: the link's own record
/// as the kernel keeps it, then what it is made of.
fn new_link(name: &str, under: u32, mux: u16) -> Vec<u8> {
    // struct ifinfomsg: family(1) pad(1) type(2) index(4) flags(4) change(4).
    let mut body = vec![0u8; 16];
    body[0] = libc::AF_UNSPEC as u8;
    body.extend_from_slice(&attribute(IFLA_LINK, &under.to_ne_bytes()));
    body.extend_from_slice(&attribute(IFLA_IFNAME, &named(name)));
    // The link's own data: the mux the modem's data-path bind names, which is
    // a two-byte number in the header the kernel reads it by, and the two
    // format bits the link is to run with. The flags go as `struct
    // ifla_rmnet_flags`, a word of bits and a word of mask: the mask says which
    // bits this request decides, and the kernel keeps its default for the rest.
    let mut data = attribute(IFLA_RMNET_MUX_ID, &mux.to_ne_bytes());
    let mut bits = [0u8; 8];
    bits[..4].copy_from_slice(&RMNET_FLAGS.to_ne_bytes());
    bits[4..].copy_from_slice(&RMNET_FLAGS.to_ne_bytes());
    data.extend_from_slice(&attribute(IFLA_RMNET_FLAGS, &bits));
    // The kind of link it is, and that data under it.
    let mut info = attribute(IFLA_INFO_KIND, &named("rmnet"));
    info.extend_from_slice(&attribute(IFLA_INFO_DATA | NLA_F_NESTED, &data));
    body.extend_from_slice(&attribute(IFLA_LINKINFO | NLA_F_NESTED, &info));
    body
}

/// A name as the wire carries it: with the NUL that ends it.
fn named(name: &str) -> Vec<u8> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// Put one rtnetlink message before the kernel and read what it answered: an
/// error when it refused, nothing at all when it took the message.
fn rtnetlink(kind: u16, flags: u16, body: &[u8]) -> Result<()> {
    // SAFETY: AF_NETLINK with NETLINK_ROUTE is a socket() takes; the fd is
    // checked below and closed by the OwnedFd on every path out.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    ensure!(fd >= 0, "open rtnetlink: {}", std::io::Error::last_os_error());
    // SAFETY: the fd was just made and nothing else holds it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let wait = libc::timeval { tv_sec: ANSWER.as_secs() as libc::time_t, tv_usec: 0 };
    // SAFETY: the option and the timeval are the sizes the kernel reads.
    unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &wait as *const libc::timeval as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    // The message header: its length, its kind, its flags, its sequence and
    // the port it comes from, which the kernel fills in for a sender of zero.
    let mut message = Vec::with_capacity(16 + body.len());
    message.extend_from_slice(&((16 + body.len()) as u32).to_ne_bytes());
    message.extend_from_slice(&kind.to_ne_bytes());
    message.extend_from_slice(&(NLM_F_REQUEST | NLM_F_ACK | flags).to_ne_bytes());
    message.extend_from_slice(&1u32.to_ne_bytes());
    message.extend_from_slice(&0u32.to_ne_bytes());
    message.extend_from_slice(body);
    // SAFETY: the fd is a netlink socket and the message is the whole one.
    let sent = unsafe { libc::send(fd.as_raw_fd(), message.as_ptr().cast(), message.len(), 0) };
    ensure!(
        sent == message.len() as isize,
        "send rtnetlink {kind}: {}",
        std::io::Error::last_os_error()
    );
    let mut answer = [0u8; 4096];
    // SAFETY: the answer buffer is valid for the length it is given.
    let got = unsafe { libc::recv(fd.as_raw_fd(), answer.as_mut_ptr().cast(), answer.len(), 0) };
    ensure!(got >= 20, "read the answer to rtnetlink {kind}: {}", std::io::Error::last_os_error());
    // The kernel answers with NLMSG_ERROR whether it took the message or not:
    // the code in it is zero when it did, and the negated errno when it did
    // not.
    let said = u16::from_ne_bytes([answer[4], answer[5]]);
    ensure!(said == NLMSG_ERROR, "rtnetlink {kind} was answered with message {said}, not an error");
    let code = i32::from_ne_bytes([answer[16], answer[17], answer[18], answer[19]]);
    if code != 0 {
        // What the kernel looked at is the whole of what it says here, and a
        // refusal is read back long after the run that sent it: the message,
        // the attribute it blamed and what it said of it go in the kernel log
        // where the next run can be read without guessing.
        let refused = std::io::Error::from_raw_os_error(-code);
        let blamed = blamed(kind, &message, &answer[..got as usize]);
        log(&format!(
            "rmnet: the kernel refused rtnetlink {kind} with {code} ({}) {blamed}; the message sent was {}",
            errno(-code),
            hex::encode(&message)
        ));
        bail!("the kernel refused rtnetlink {kind}: {refused}, {blamed}");
    }
    Ok(())
}

/// Which attribute of `message` the kernel blamed and what it said of it, read
/// from the acknowledgement a refusal carries: the string it named, and the
/// offset of the attribute it named it of.
fn blamed(kind: u16, message: &[u8], answer: &[u8]) -> String {
    let (mut said, mut at) = (None, None);
    // struct nlmsgerr is the errno, then the header of the message echoed
    // back; the acknowledgement's own attributes follow the two.
    let mut offset = 4 + 16;
    while offset + 4 <= answer.len() {
        let len = u16::from_ne_bytes([answer[offset], answer[offset + 1]]) as usize;
        let tag = u16::from_ne_bytes([answer[offset + 2], answer[offset + 3]]) & !NLA_F_NESTED;
        if len < 4 || offset + len > answer.len() {
            break;
        }
        let value = &answer[offset + 4..offset + len];
        match tag {
            NLMSGERR_ATTR_MSG => said = Some(String::from_utf8_lossy(value).trim_end_matches('\0').to_string()),
            NLMSGERR_ATTR_OFFS => at = value.get(..4).map(|held| u32::from_ne_bytes(held.try_into().expect("four bytes"))),
            _ => {}
        }
        offset += (len + 3) & !3;
    }
    match (at.and_then(|at| attribute_at(kind, message, at as usize)), said) {
        (Some(at), Some(said)) => format!("at {at}, of which it said \"{said}\""),
        (Some(at), None) => format!("at {at}"),
        (None, Some(said)) => format!("of which it said \"{said}\""),
        (None, None) => "without naming an attribute".to_string(),
    }
}

/// The path of the attribute that starts at `at` in a message of `kind`, by
/// the names the headers give them, nesting and all: `IFLA_LINKINFO`,
/// `IFLA_INFO_DATA`, `IFLA_RMNET_MUX_ID`. The offset the kernel reports is
/// counted from the message header, so the attributes are walked from the
/// record that header is followed by.
fn attribute_at(kind: u16, message: &[u8], at: usize) -> Option<String> {
    fn walk(kind: u16, attributes: &[u8], base: usize, at: usize, level: usize) -> Option<Vec<&'static str>> {
        let mut offset = 0;
        while offset + 4 <= attributes.len() {
            let len = u16::from_ne_bytes([attributes[offset], attributes[offset + 1]]) as usize;
            let tag = u16::from_ne_bytes([attributes[offset + 2], attributes[offset + 3]]) & !NLA_F_NESTED;
            if len < 4 || offset + len > attributes.len() {
                return None;
            }
            let start = base + offset;
            if at >= start && at < start + len {
                let mut path = vec![name_at(kind, level, tag)?];
                if let Some(deeper) = match (level, tag) {
                    (0, IFLA_LINKINFO) | (1, IFLA_INFO_DATA) => walk(kind, &attributes[offset + 4..offset + len], start + 4, at, level + 1),
                    _ => None,
                } {
                    path.extend(deeper);
                }
                return Some(path);
            }
            offset += (len + 3) & !3;
        }
        None
    }
    let record = record(kind);
    walk(kind, message.get(16 + record..)?, 16 + record, at, 0).map(|path| path.join("/"))
}

/// How long the record is that a message of `kind` carries before its
/// attributes: `struct ifinfomsg`, `struct ifaddrmsg`, or `struct rtmsg`.
fn record(kind: u16) -> usize {
    match kind {
        RTM_NEWADDR => 8,
        RTM_NEWROUTE => 12,
        _ => 16,
    }
}

/// The name an attribute goes by, at the level of nesting it is at: the
/// record's own, the link's kind, and the kind's data.
fn name_at(kind: u16, level: usize, tag: u16) -> Option<&'static str> {
    Some(match (kind, level, tag) {
        (RTM_NEWLINK | RTM_DELLINK, 0, IFLA_LINK) => "IFLA_LINK",
        (RTM_NEWLINK | RTM_DELLINK, 0, IFLA_IFNAME) => "IFLA_IFNAME",
        (RTM_NEWLINK | RTM_DELLINK, 0, IFLA_LINKINFO) => "IFLA_LINKINFO",
        (RTM_NEWLINK | RTM_DELLINK, 0, IFLA_MTU) => "IFLA_MTU",
        (RTM_NEWLINK | RTM_DELLINK, 1, IFLA_INFO_KIND) => "IFLA_INFO_KIND",
        (RTM_NEWLINK | RTM_DELLINK, 1, IFLA_INFO_DATA) => "IFLA_INFO_DATA",
        (RTM_NEWLINK | RTM_DELLINK, 2, IFLA_RMNET_MUX_ID) => "IFLA_RMNET_MUX_ID",
        (RTM_NEWADDR, 0, IFA_ADDRESS) => "IFA_ADDRESS",
        (RTM_NEWADDR, 0, IFA_LOCAL) => "IFA_LOCAL",
        (RTM_NEWROUTE, 0, RTA_DST) => "RTA_DST",
        (RTM_NEWROUTE, 0, RTA_OIF) => "RTA_OIF",
        (RTM_NEWROUTE, 0, RTA_GATEWAY) => "RTA_GATEWAY",
        (RTM_NEWROUTE, 0, RTA_PRIORITY) => "RTA_PRIORITY",
        _ => return None,
    })
}

/// The errno a refusal carries by the name it goes by, which is what says
/// whether the kernel turned away the size of something or the value of it:
/// `ERANGE` is a length the kernel measured, `EINVAL` a value it read.
fn errno(errno: i32) -> &'static str {
    match errno {
        libc::EPERM => "EPERM",
        libc::ENOENT => "ENOENT",
        libc::EBUSY => "EBUSY",
        libc::EEXIST => "EEXIST",
        libc::ENODEV => "ENODEV",
        libc::EINVAL => "EINVAL",
        libc::ERANGE => "ERANGE",
        libc::ENETDOWN => "ENETDOWN",
        libc::ENETUNREACH => "ENETUNREACH",
        libc::EOPNOTSUPP => "EOPNOTSUPP",
        libc::EADDRNOTAVAIL => "EADDRNOTAVAIL",
        _ => "an errno not named here",
    }
}

/// How much the kernel log holds now, so that what is written after this point
/// can be told apart from everything the kernel said before it.
///
/// The log is the one place the driver says whether it has the modem's uplink
/// filter rules, and a run that reads it whole would be answered by a line the
/// run before had written. The mark is what makes the reading this run's own.
pub fn log_mark() -> usize {
    // The mark is how much the log holds now, which is the length of what a
    // whole-log read answers. It is not SYSLOG_ACTION_SIZE_BUFFER: that one is
    // the size of the buffer, several times what is in it, and a mark taken
    // from it sits past the end of every read, so everything asked afterwards
    // was answered "not there" whether it was there or not.
    read_log().len()
}

/// Whether the kernel log has written `needle` since `mark`.
///
/// The log is read and not consumed, so a caller that asks twice gets the same
/// answer and nothing is taken away from anything else reading it afterwards.
/// Only what was written after the mark is looked at: a line from before it is
/// one the question is not about.
pub fn log_says_since(mark: usize, needle: &str) -> bool {
    let held = read_log();
    let fresh = held.get(mark.min(held.len())..).unwrap_or_default();
    String::from_utf8_lossy(fresh).contains(needle)
}

/// The whole kernel log, as the kernel writes it.
///
/// The length is measured first and read into a fresh allocation of that
/// length, so the buffer is big enough for what the kernel said when it was
/// asked. A log that grew in between is read short by the difference and that
/// is no loss here: the lines this is read for are written before the reading
/// and not during it.
fn read_log() -> Vec<u8> {
    // SAFETY: the first call names no buffer and only measures one.
    let len = unsafe { libc::klogctl(10, std::ptr::null_mut(), 0) };
    if len <= 0 {
        return Vec::new();
    }
    let mut held = vec![0u8; len as usize];
    // SAFETY: the buffer holds `len` bytes, which is what it was measured to be.
    let read = unsafe { libc::klogctl(3, held.as_mut_ptr() as *mut libc::c_char, len) };
    if read <= 0 {
        return Vec::new();
    }
    held.truncate(read as usize);
    held
}

/// The words the driver prints when a link is registered and the modem's uplink
/// filter rules are already there, and never prints where they are not.
///
/// It is `IPAWANERR_RL`, which the kernel prints without any debug switch being
/// turned on, so it is there to be read on a phone as it ships.
pub const UPLINK_RULES_SAID: &str = "register to IPA";

/// Say one line in the kernel log, where it outlives the run that said it.
/// The log is the only reader of this: a line that cannot be written is
/// dropped, since what it says of a refusal is not the refusal itself.
fn log(line: &str) {
    use std::io::Write;
    if let Ok(mut kmsg) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = kmsg.write_all(format!("<6>skyward: cellular: {line}\n").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attribute_is_its_length_its_type_and_its_value_padded_to_four() {
        assert_eq!(attribute(3, b"ab"), [0x06, 0x00, 0x03, 0x00, b'a', b'b', 0, 0]);
        assert_eq!(attribute(1, &[0, 0]), [0x06, 0x00, 0x01, 0x00, 0, 0, 0, 0]);
        assert_eq!(attribute(2, &[1, 0, 0, 0]), [0x08, 0x00, 0x02, 0x00, 1, 0, 0, 0]);
    }

    #[test]
    fn a_mask_is_a_prefix_only_where_its_bits_are_all_at_the_front() {
        assert_eq!(prefix(Ipv4Addr::new(255, 255, 255, 0)), Some(24));
        assert_eq!(prefix(Ipv4Addr::new(255, 255, 255, 252)), Some(30));
        assert_eq!(prefix(Ipv4Addr::new(255, 255, 255, 255)), Some(32));
        assert_eq!(prefix(Ipv4Addr::UNSPECIFIED), Some(0));
        assert_eq!(prefix(Ipv4Addr::new(255, 0, 255, 0)), None, "a mask with a hole is not one");
    }

    /// The message is checked against the bytes `linux/if_link.h` numbers the
    /// attributes by, written out rather than built from the constants: a
    /// message made of the wrong ones is a message the kernel refuses, and a
    /// test that makes its expectation the same way agrees with it.
    #[test]
    fn a_rmnet_link_carries_its_parent_its_name_and_the_mux_the_call_bound() {
        assert_eq!(
            new_link("rmnet_skyward", 7, 1),
            [
                // struct ifinfomsg: family(1) pad(1) type(2) index(4) flags(4) change(4).
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                // IFLA_LINK is 5: the index of the link it hangs under.
                0x08, 0x00, 0x05, 0x00, 0x07, 0x00, 0x00, 0x00,
                // IFLA_IFNAME is 3: the name it is made under, with its NUL.
                0x12, 0x00, 0x03, 0x00, b'r', b'm', b'n', b'e', b't', b'_', b's', b'k', b'y', b'w', b'a', b'r', b'd', 0x00, 0x00, 0x00,
                // IFLA_LINKINFO is 18, nested: the kind and the kind's data.
                0x28, 0x00, 0x12, 0x80,
                // IFLA_INFO_KIND is 1.
                0x0a, 0x00, 0x01, 0x00, b'r', b'm', b'n', b'e', b't', 0x00, 0x00, 0x00,
                // IFLA_INFO_DATA is 2, nested: the mux, and the two format bits
                // this link asks for as `struct ifla_rmnet_flags`.
                0x18, 0x00, 0x02, 0x80,
                // IFLA_RMNET_MUX_ID is 1.
                0x06, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00,
                // IFLA_RMNET_FLAGS is 2: a word of bits and a word of mask,
                // `INGRESS_DEAGGREGATION` (1) and `INGRESS_MAP_CKSUMV5` (0x10).
                0x0c, 0x00, 0x02, 0x00, 0x11, 0x00, 0x00, 0x00, 0x11, 0x00, 0x00, 0x00,
            ]
            .as_slice(),
            "the message the kernel is sent for the link"
        );
        // The numbers themselves, so a constant that drifts is said where it
        // is written and not only as a message the kernel would turn away.
        assert_eq!((IFLA_IFNAME, IFLA_MTU, IFLA_LINK, IFLA_LINKINFO), (3, 4, 5, 18), "the kernel's own numbers");
        assert_eq!((IFLA_INFO_KIND, IFLA_INFO_DATA, IFLA_RMNET_MUX_ID), (1, 2, 1));
    }

    #[test]
    fn the_link_info_of_a_rmnet_link_is_the_attribute_the_kernel_looks_for() {
        // What a `RTM_NEWLINK` for an `rmnet` link has to say: the kind and its
        // data under `IFLA_LINKINFO`, and the mux under `IFLA_INFO_DATA`, each
        // nested header as the wire carries it.
        let body = new_link("rmnet_skyward", 7, 1);
        assert_eq!(&body[44..48], [0x28, 0x00, 0x12, 0x80], "IFLA_LINKINFO is 18, nested");
        assert_eq!(&body[60..64], [0x18, 0x00, 0x02, 0x80], "IFLA_INFO_DATA is 2, nested");
        // The record's own attributes, by the number the wire carries: the
        // kind is nowhere at this level, so nothing of the message lands on
        // the attribute 2 names there.
        let mut tags = Vec::new();
        let mut offset = 16;
        while offset + 4 <= body.len() {
            let len = u16::from_ne_bytes([body[offset], body[offset + 1]]) as usize;
            tags.push(u16::from_ne_bytes([body[offset + 2], body[offset + 3]]));
            offset += (len + 3) & !3;
        }
        assert_eq!(tags, [0x0005, 0x0003, 0x8012], "IFLA_LINK, IFLA_IFNAME, IFLA_LINKINFO | NLA_F_NESTED");
    }

    #[test]
    fn the_attribute_the_kernel_blames_is_named_by_the_path_it_sits_at() {
        let mut message = vec![0u8; 16];
        message.extend_from_slice(&new_link("rmnet_skyward", 7, 1));
        let held = |tag: u16, value: &[u8]| attribute(tag, value);
        let at = |wanted: &[u8]| message.windows(wanted.len()).position(|window| window == wanted).expect("the attribute is in the message");
        let mux = at(&held(IFLA_RMNET_MUX_ID, &1u16.to_ne_bytes()));
        assert_eq!(attribute_at(RTM_NEWLINK, &message, mux), Some("IFLA_LINKINFO/IFLA_INFO_DATA/IFLA_RMNET_MUX_ID".to_string()));
        let name = at(&held(IFLA_IFNAME, &named("rmnet_skyward")));
        assert_eq!(attribute_at(RTM_NEWLINK, &message, name), Some("IFLA_IFNAME".to_string()));
        assert_eq!(attribute_at(RTM_NEWLINK, &message, 16), None, "the record is not an attribute");
        assert_eq!(attribute_at(RTM_NEWLINK, &message, message.len()), None, "past the end");
    }

    #[test]
    fn a_refusal_is_read_back_as_the_attributes_it_was_said_of() {
        // What the kernel sends back for a message it turned away: the errno,
        // the header it echoes, then the attribute it blamed and its word.
        let mut message = vec![0u8; 16];
        message.extend_from_slice(&new_link("rmnet_skyward", 7, 1));
        let mux = message.windows(8).position(|window| window == attribute(IFLA_RMNET_MUX_ID, &1u16.to_ne_bytes())).expect("the mux");
        let mut answer = vec![0u8; 20];
        answer[16..20].copy_from_slice(&(-34i32).to_ne_bytes());
        answer.extend_from_slice(&attribute(NLMSGERR_ATTR_MSG, b"invalid MUX ID\0"));
        answer.extend_from_slice(&attribute(NLMSGERR_ATTR_OFFS, &(mux as u32).to_ne_bytes()));
        assert_eq!(
            blamed(RTM_NEWLINK, &message, &answer),
            "at IFLA_LINKINFO/IFLA_INFO_DATA/IFLA_RMNET_MUX_ID, of which it said \"invalid MUX ID\""
        );
        assert_eq!(errno(34), "ERANGE", "a length the kernel measured");
        assert_eq!(errno(22), "EINVAL", "a value it read");
        assert_eq!(blamed(RTM_NEWLINK, &message, &[0u8; 20]), "without naming an attribute");
    }

    #[test]
    fn the_route_is_sent_in_the_form_the_link_that_needs_it_takes() {
        let gateway = Ipv4Addr::new(13, 222, 78, 100);
        let through = default_route(9, Some(gateway), 0, 30000);
        let held = attribute(RTA_GATEWAY, &gateway.octets());
        assert!(through.windows(held.len()).any(|window| window == held.as_slice()), "the router the modem named");
        assert_eq!(&through[8..12], &0u32.to_ne_bytes(), "a route the kernel takes as it is");
        let onlink = default_route(9, Some(gateway), RTNH_F_ONLINK, 30000);
        assert_eq!(&onlink[8..12], &RTNH_F_ONLINK.to_ne_bytes(), "a router said to be on the link");
        let alone = default_route(9, None, 0, 30000);
        assert!(!alone.windows(held.len()).any(|window| window == held.as_slice()), "no router at all");
        for held in [attribute(RTA_OIF, &9u32.to_ne_bytes()), attribute(RTA_PRIORITY, &30000u32.to_ne_bytes())] {
            assert!(alone.windows(held.len()).any(|window| window == held.as_slice()), "the link and the metric it loses by");
        }
    }

    #[test]
    fn a_route_line_is_read_as_the_octets_it_holds() {
        // The kernel writes the addresses as the hexadecimal of the number
        // the octets make in memory, so a default route through 192.168.0.1
        // is 0100A8C0.
        let held = route("wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0").expect("a route");
        assert_eq!(held.interface, "wlan0");
        assert_eq!(held.destination, Ipv4Addr::UNSPECIFIED);
        assert_eq!(held.gateway, Ipv4Addr::new(192, 168, 0, 1));
        assert_eq!(held.mask, Ipv4Addr::UNSPECIFIED);
        assert_eq!(held.metric, 600);
        assert_eq!(route("rmnet_skyward\t000A0A0A\t0100A8C0\t0001\t0\t0\t30000\t00FFFFFF\t0\t0\t0").map(|r| r.mask), Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(route("too\tshort"), None);
        assert_eq!(route("x\tzz\t0100A8C0\t0\t0\t0\t0\t00000000\t0\t0\t0"), None, "a field that is not a number");
    }

    #[test]
    fn the_drivers_counters_are_read_by_the_name_each_is_written_under() {
        // What the driver writes: one reading a line, by its own name, with
        // the lines that are not readings between them.
        let stats = "GSI IPA\n  hw_tx: 12\n  tx_compl: 1,204\n  a line with no reading\n  ipa3_cons_rx: 0\n";
        assert_eq!(
            counters(stats),
            [("hw_tx".to_string(), 12), ("tx_compl".to_string(), 1204), ("ipa3_cons_rx".to_string(), 0)]
        );
        assert!(cons_named(stats), "the pipe that reads what the modem sends is named");
        assert!(!cons_named("  hw_tx: 12\n"), "no reading of it is not one");
    }

    #[test]
    fn what_a_held_answer_rests_on_is_said_as_the_kernel_shows_it() {
        let held = Evidence { link: String::from("rmnet_ipa0"), present: true, cons: Some(false) };
        assert_eq!(
            held.to_string(),
            "rmnet_ipa0 is there; no reading in /sys/kernel/debug/ipa/stats names a CONS pipe, so the ingress side was never set up"
        );
        let unread = Evidence { link: String::from("rmnet_ipa0"), present: true, cons: None };
        assert!(unread.to_string().contains("could not be read"), "{unread}");
        let gone = Evidence { link: String::from("rmnet_ipa0"), present: false, cons: Some(true) };
        assert!(gone.to_string().starts_with("rmnet_ipa0 is gone;"), "{gone}");
    }

    #[test]
    fn a_link_is_up_only_where_the_kernel_says_so() {
        assert!(is_up("1003\n"));
        assert!(!is_up("1002\n"));
        assert!(!is_up(""), "a link that says nothing of its flags is not up");
        assert!(!is_up("not a number"));
    }
}
