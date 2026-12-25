//! QMI over QRTR: the transport and framing a cellular dial needs.
//!
//! The modem's QMI services live on a QRTR node (found by probing); this
//! module opens an `AF_QIPCRTR` socket, frames QMI requests, and waits for
//! the matching reply. It is interface-agnostic: the caller decides which
//! service and message to use, and nothing here names a phone's own paths,
//! partitions or endpoints.

use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use libc::{c_int, sockaddr, sockaddr_storage, socket, SOCK_DGRAM};

/// `AF_QIPCRTR` is not in every libc crate version. Android's bionic
/// header (`sys/socket.h`) carries it as 42 — 43 is `AF_SMC` — and that
/// is the number the kernel here wants.
const AF_QIPCRTR: c_int = 42;

/// QMI service ids the dial path uses.
///
/// These name the service, not the port: the modem assigns a port per
/// service instance, and the port changes with every subsystem restart, so
/// the caller must look the port up (via [`discover`]) rather than assume
/// the service sits on the port its id names.
pub mod service {
    pub const CTL: u16 = 0x00;
    pub const WDS: u16 = 0x01;
    pub const DMS: u16 = 0x02;
    pub const NAS: u16 = 0x03;
    pub const UIM: u16 = 0x0b;
    /// The service that programs the data path's hardware port, once.
    pub const WDA: u16 = 0x1a;
    /// The service that opens the data port the call is carried on.
    pub const DPM: u16 = 0x2f;
}

/// The QRTR nameserver listens here, not on port 0.
const QRTR_PORT_CTRL: u32 = 0xffff_fffe;
/// Ask the nameserver which node and port host a service.
const QRTR_TYPE_NEW_LOOKUP: u32 = 10;
/// The nameserver's answer to a lookup: a new-server record.
const QRTR_TYPE_NEW_SERVER: u32 = 4;
/// One nameserver build numbers the same record differently.
const QRTR_NS_CMD_NEW_SERVER: u32 = 3;

/// The first octet of a QMI packet: what kind of packet it is. Only a
/// response answers a request — a service's indications carry the same
/// message id as the request that reads the same thing, so the kind has to
/// be read as well as the ids.
const KIND_REQUEST: u8 = 0x00;
const KIND_RESPONSE: u8 = 0x02;
const KIND_INDICATION: u8 = 0x04;

/// A QRTR endpoint: one node id plus one port (a QMI service).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub node: u32,
    pub port: u32,
}

/// A resolved QMI service: which node and port host it.
#[derive(Debug, Clone, Copy)]
pub struct Service {
    pub service: u16,
    pub ep: Endpoint,
}

/// Ask the QRTR nameserver which node and port host each of `services`.
///
/// The modem does not put its services on the ports their ids name: the
/// nameserver assigns one port per instance, and it changes across
/// subsystem restarts. This sends a lookup per service and collects the
/// server records the nameserver answers with, so a modem reboot does not
/// leave us talking to ports the old modem held.
pub fn discover(sock: &Socket, services: &[u16], timeout: Duration) -> Vec<Service> {
    // The nameserver is node-local; the records it answers with name the
    // node and port the service actually lives on.
    let ctl = Endpoint { node: sock.local_node(), port: QRTR_PORT_CTRL };
    for &svc in services {
        let mut pkt = [0u8; 20];
        pkt[0..4].copy_from_slice(&QRTR_TYPE_NEW_LOOKUP.to_le_bytes());
        // The record's service-id field is a u32, not the 16-bit id we looked up by.
        pkt[4..8].copy_from_slice(&u32::from(svc).to_le_bytes());
        let _ = sock.send_to(ctl, &pkt);
    }

    let mut out = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut rbuf = [0u8; 256];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let (_, n) = match sock.recv_from(&mut rbuf, left) {
            Ok(v) => v,
            Err(_) => break,
        };
        if n < 20 {
            continue;
        }
        let cmd = u32::from_le_bytes(rbuf[0..4].try_into().expect("4 bytes"));
        if cmd != QRTR_TYPE_NEW_SERVER && cmd != QRTR_NS_CMD_NEW_SERVER {
            continue;
        }
        let svc = u16::from_le_bytes(rbuf[4..6].try_into().expect("2 bytes"));
        if !services.contains(&svc) {
            continue;
        }
        let node = u32::from_le_bytes(rbuf[12..16].try_into().expect("4 bytes"));
        let port = u32::from_le_bytes(rbuf[16..20].try_into().expect("4 bytes"));
        out.push(Service { service: svc, ep: Endpoint { node, port } });
    }
    out
}

/// A QRTR socket bound to a local port, able to send to any endpoint.
pub struct Socket {
    fd: c_int,
    local_node: u32,
    local_port: u32,
}

// The fd is owned here; closing it on drop is the whole cleanup.
unsafe impl Send for Socket {}

impl Socket {
    /// Open an `AF_QIPCRTR` datagram socket and learn the local node/port.
    pub fn open() -> io::Result<Self> {
        // SAFETY: a fresh socket fd, checked for failure below.
        let fd = unsafe { socket(AF_QIPCRTR, SOCK_DGRAM, 0) };
        if fd < 0 {
            let e = io::Error::last_os_error();
            return Err(io::Error::new(
                e.kind(),
                format!("socket(AF_QIPCRTR={AF_QIPCRTR}, SOCK_DGRAM={SOCK_DGRAM}): {e}"),
            ));
        }
        let mut ss: sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<sockaddr_storage>() as u32;
        // SAFETY: ss is a valid buffer of the size we pass.
        let r = unsafe {
            libc::getsockname(
                fd,
                &mut ss as *mut sockaddr_storage as *mut sockaddr,
                &mut len,
            )
        };
        if r < 0 {
            let e = io::Error::last_os_error();
            // SAFETY: fd was opened above and is ours to close.
            unsafe { libc::close(fd) };
            return Err(io::Error::new(e.kind(), format!("getsockname: {e}")));
        }
        // The QRTR address layout with natural alignment: family(u16) at 0,
        // two bytes of padding, node(u32) at 4, port(u32) at 8.
        // SAFETY: ss is filled by getsockname and large enough for 12 bytes.
        let raw = unsafe { std::slice::from_raw_parts(&ss as *const _ as *const u8, 12) };
        let node = u32::from_ne_bytes(raw[4..8].try_into().expect("4 bytes"));
        let port = u32::from_ne_bytes(raw[8..12].try_into().expect("4 bytes"));
        Ok(Self { fd, local_node: node, local_port: port })
    }

    pub fn local_node(&self) -> u32 {
        self.local_node
    }

    pub fn local_port(&self) -> u32 {
        self.local_port
    }

    /// Send raw bytes to a QRTR endpoint.
    pub fn send_to(&self, ep: Endpoint, bytes: &[u8]) -> io::Result<usize> {
        // sockaddr_qipcrtr with natural alignment: family(u16) at 0, two
        // bytes of padding, node(u32) at 4, port(u32) at 8.
        let mut ss: sockaddr_storage = unsafe { std::mem::zeroed() };
        // SAFETY: ss is zeroed and large enough; we fill only the first 12 bytes.
        let raw = unsafe { std::slice::from_raw_parts_mut(&mut ss as *mut _ as *mut u8, 12) };
        raw[0] = AF_QIPCRTR as u8;
        raw[1] = 0;
        raw[2] = 0;
        raw[3] = 0;
        raw[4..8].copy_from_slice(&ep.node.to_ne_bytes());
        raw[8..12].copy_from_slice(&ep.port.to_ne_bytes());
        // SAFETY: ss holds a complete sockaddr_qipcrtr for sendto.
        let n = unsafe {
            libc::sendto(
                self.fd,
                bytes.as_ptr() as *const libc::c_void,
                bytes.len(),
                0,
                &ss as *const sockaddr_storage as *const sockaddr,
                std::mem::size_of::<sockaddr_storage>() as u32,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            return Err(io::Error::new(
                e.kind(),
                format!("sendto node={} port={}: {e}", ep.node, ep.port),
            ));
        }
        Ok(n as usize)
    }

    /// Receive raw bytes, with a deadline. Returns the sender and payload.
    pub fn recv_from(&self, buf: &mut [u8], timeout: Duration) -> io::Result<(Endpoint, usize)> {
        // Set the receive timeout for this call.
        let tv = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        // SAFETY: tv is a valid timeval for the option we pass.
        unsafe {
            libc::setsockopt(
                self.fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                &tv as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as u32,
            );
        }
        let mut ss: sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<sockaddr_storage>() as u32;
        // SAFETY: buf is valid for its length; ss is a valid address buffer.
        let n = unsafe {
            libc::recvfrom(
                self.fd,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                0,
                &mut ss as *mut sockaddr_storage as *mut sockaddr,
                &mut len,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let ep = unsafe {
            let p = &ss as *const sockaddr_storage as *const u8;
            // family(2) + pad(2) puts node at 4 and port at 8.
            let node = u32::from_ne_bytes(*p.add(4).cast::<[u8; 4]>());
            let port = u32::from_ne_bytes(*p.add(8).cast::<[u8; 4]>());
            Endpoint { node, port }
        };
        Ok((ep, n as usize))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: fd was opened in open() and is not closed elsewhere.
        unsafe { libc::close(self.fd) };
    }
}

/// One QMI request/response exchange over a socket.
pub struct Client<'a> {
    sock: &'a Socket,
    tx: u16,
}

impl<'a> Client<'a> {
    pub fn new(sock: &'a Socket) -> Self {
        Self { sock, tx: 0 }
    }

    /// Send a QMI request and wait for the reply that answers it.
    ///
    /// The socket carries more than one request's traffic: a service sends
    /// indications it was not asked for, and a reply to an earlier request
    /// can arrive after its own wait gave up. So each packet is matched
    /// against this request's transaction id and message id, and one that
    /// answers neither is passed over and counted, until the reply that
    /// answers arrives or the caller's timeout runs out — which is what
    /// keeps one unrelated packet from failing the whole request.
    fn request_raw(
        &mut self,
        ep: Endpoint,
        msg_id: u16,
        content: &[u8],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        self.tx = self.tx.wrapping_add(1);
        let tx = self.tx;
        // The standard QMI header (kernel qmi.h `struct qmi_header`) is
        // seven octets: type(1) | txn_id_le(2) | msg_id_le(2) | len_le(2).
        // It is little-endian, and carries no service id.
        let mut buf = Vec::with_capacity(7 + content.len());
        buf.push(KIND_REQUEST);
        buf.extend_from_slice(&tx.to_le_bytes());
        buf.extend_from_slice(&msg_id.to_le_bytes());
        buf.extend_from_slice(&(content.len() as u16).to_le_bytes());
        buf.extend_from_slice(content);

        self.sock.send_to(ep, &buf)?;

        let deadline = Instant::now() + timeout;
        let mut rbuf = [0u8; 2048];
        let mut passed = Passed::default();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(unanswered(msg_id, tx, timeout, &passed));
            }
            let (from, n) = match self.sock.recv_from(&mut rbuf, left) {
                Ok(received) => received,
                // The socket was given the time left as its own timeout, so
                // running out is the wait ending, not the socket failing.
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    return Err(unanswered(msg_id, tx, timeout, &passed));
                }
                Err(e) => return Err(e),
            };
            if from.node != ep.node || from.port != ep.port {
                continue; // another endpoint's packet, not ours to read
            }
            if n < 7 {
                continue;
            }
            let seen_kind = rbuf[0];
            let seen_tx = u16::from_le_bytes([rbuf[1], rbuf[2]]);
            let seen_msg = u16::from_le_bytes([rbuf[3], rbuf[4]]);
            // The kind first, then both ids: a service sends indications of
            // its own, and NAS numbers the serving system's indication and
            // the request that reads the serving system with the same message
            // id, so an indication can carry this request's ids and still not
            // be its answer. Only a response can answer a request. Both ids
            // are matched as well, since each step of a bring-up opens its
            // own client and numbers its requests from one again, so a late
            // reply to an earlier step's request can carry the same id as
            // this one's.
            if answers(seen_kind, seen_tx, seen_msg, tx, msg_id) {
                return Ok(rbuf[..n].to_vec());
            }
            // An indication, a request the modem sent of its own, or a packet
            // of a kind this header does not name: none of them answers this
            // request, so the wait goes on for the one that does.
            passed.note(seen_kind, seen_tx, seen_msg, n);
        }
    }

    /// Send a QMI request and return the raw reply packet, header included.
    ///
    /// A diagnostic for the "the reply does not parse" case: the caller gets
    /// every byte the modem sent, so a malformed or unexpected reply can be
    /// decoded by hand instead of being swallowed by [`Client::request`]. The
    /// packet is still the one that answers this request, matched as
    /// [`Client::request`] matches it.
    pub fn raw(&mut self, ep: Endpoint, msg_id: u16, content: &[u8], timeout: Duration) -> io::Result<Vec<u8>> {
        self.request_raw(ep, msg_id, content, timeout)
    }

    /// Send a QMI request and wait for the reply that answers it.
    ///
    /// `msg_id` is the service's message number; `content` is the TLV body
    /// (empty for requests with no parameters). The reply's QMI body is
    /// returned (service, message id and TLVs already stripped of the
    /// framing header).
    pub fn request(
        &mut self,
        ep: Endpoint,
        msg_id: u16,
        content: &[u8],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let raw = self.request_raw(ep, msg_id, content, timeout)?;
        Ok(body(&raw).to_vec())
    }
}

/// The packets that came back while a request's own reply was still to come,
/// and the count of them: what a timeout has to say, since a reply that never
/// arrived reads the same whether the modem answered something else or said
/// nothing at all.
#[derive(Debug, Default)]
struct Passed {
    /// The first few, named in the error.
    seen: Vec<Seen>,
    /// Every one of them, kept and dropped alike.
    count: usize,
}

/// The most passed-over packets an error names: enough to tell an indication
/// from a late reply, and short enough for the line it is said in.
const PASSED_NAMED: usize = 8;

/// One packet that did not answer the request that was waiting.
#[derive(Debug, Clone, Copy)]
struct Seen {
    /// The header's first octet: 0 request, 2 response, 4 indication.
    kind: u8,
    tx: u16,
    msg_id: u16,
    len: usize,
}

impl Passed {
    fn note(&mut self, kind: u8, tx: u16, msg_id: u16, len: usize) {
        self.count += 1;
        if self.seen.len() < PASSED_NAMED {
            self.seen.push(Seen { kind, tx, msg_id, len });
        }
    }
}

impl Seen {
    /// What the header's first octet says this packet is.
    fn named(&self) -> &'static str {
        kind_name(self.kind)
    }
}

/// What the header's first octet says a packet is.
pub fn kind_name(kind: u8) -> &'static str {
    match kind {
        KIND_REQUEST => "a request",
        KIND_RESPONSE => "a response",
        KIND_INDICATION => "an indication",
        _ => "a packet of another kind",
    }
}

/// A raw packet's framing header, and the body that follows it.
struct Frame<'a> {
    /// The first octet: request, response, indication.
    kind: u8,
    tx: u16,
    msg_id: u16,
    /// The length the header declares for the body, which a malformed packet
    /// need not agree with what is actually there.
    declared: usize,
    body: &'a [u8],
}

/// The header a raw packet opens with, if it has one.
fn frame(raw: &[u8]) -> Option<Frame<'_>> {
    if raw.len() < 7 {
        return None;
    }
    Some(Frame {
        kind: raw[0],
        tx: u16::from_le_bytes([raw[1], raw[2]]),
        msg_id: u16::from_le_bytes([raw[3], raw[4]]),
        declared: u16::from_le_bytes([raw[5], raw[6]]) as usize,
        body: &raw[7..],
    })
}

/// The TLVs of a raw packet, with the framing header taken off.
pub fn body(raw: &[u8]) -> &[u8] {
    raw.get(7..).unwrap_or(&[])
}

/// A packet as one line a log can carry: what kind of packet it is, which
/// transaction and message it names, and each TLV it holds with its length.
///
/// This is what a reply that cannot be read says of itself, so that the next
/// run's reader knows what the modem sent without having the phone in hand.
pub fn described(raw: &[u8]) -> String {
    let Some(packet) = frame(raw) else {
        return format!("{} bytes, too short to be a packet: {}", raw.len(), hex::encode(raw));
    };
    let held: Vec<String> = tlvs(packet.body).iter().map(|(t, v)| format!("{t:#04x}:{}B", v.len())).collect();
    format!(
        "{} tx={} msg={:#06x} len={}B tlvs [{}]",
        kind_name(packet.kind),
        packet.tx,
        packet.msg_id,
        packet.declared,
        if held.is_empty() { String::from("none") } else { held.join(" ") },
    )
}

/// What a reply's result TLV says of the request it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The modem did the request.
    Done,
    /// The modem refused it, with the code it gave where it gave one.
    Refused(Option<u16>),
    /// The reply holds no result TLV at all. That is the framing failing, not
    /// the modem refusing: it says nothing of the request, and reading it as
    /// a refusal with code zero is what sent an earlier run looking for a
    /// refusal that was never given.
    NoResult,
}

/// What a reply's TLVs say of the request: done, refused, or nothing at all.
pub fn outcome(body: &[u8]) -> Outcome {
    for (t, v) in tlvs(body) {
        if t != 0x02 || v.len() < 2 {
            continue;
        }
        if u16::from_le_bytes([v[0], v[1]]) == 0 {
            return Outcome::Done;
        }
        // The code follows the result, and a packet that ends before it has
        // one names no code rather than code zero.
        return Outcome::Refused((v.len() >= 4).then(|| u16::from_le_bytes([v[2], v[3]])));
    }
    Outcome::NoResult
}

/// A refusal named for a note: the code the modem gave, or that the reply
/// carried no result TLV at all, which is not a refusal with code zero.
pub fn verdict(body: &[u8]) -> String {
    match outcome(body) {
        Outcome::Done => String::from("QMI_ERR_0"),
        Outcome::Refused(Some(code)) => format!("QMI_ERR_{code}"),
        Outcome::Refused(None) => String::from("QMI_ERR_(no code)"),
        Outcome::NoResult => String::from("no result TLV, which is a protocol error and not a refusal"),
    }
}

/// Whether a packet answers the request that is waiting for one: only a
/// response, and only one that names this request's transaction and message.
///
/// The kind is half the answer, not a formality: NAS numbers the serving
/// system's indication and the request that reads the serving system with
/// the same message id, so an indication can carry this request's ids and
/// still say nothing of what the modem made of the request.
fn answers(kind: u8, seen_tx: u16, seen_msg: u16, tx: u16, msg_id: u16) -> bool {
    kind == KIND_RESPONSE && seen_tx == tx && seen_msg == msg_id
}

/// Why a request's own reply never came: how long it waited, and what came
/// in its place. The framing carries no service id, so a passed-over packet
/// is named by its message id, which is the service's own number for it.
fn unanswered(msg_id: u16, tx: u16, timeout: Duration, passed: &Passed) -> io::Error {
    let came = if passed.count == 0 {
        String::from("nothing came back at all")
    } else {
        let mut named: Vec<String> = passed
            .seen
            .iter()
            .map(|seen| {
                let (what, tx, msg_id, len) = (seen.named(), seen.tx, seen.msg_id, seen.len);
                format!("{what} tx={tx} msg={msg_id:#06x} {len} bytes")
            })
            .collect();
        if passed.count > named.len() {
            named.push(format!("and {} more", passed.count - named.len()));
        }
        format!("{} packet(s) came back and none answered it: {}", passed.count, named.join(", "))
    };
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("qmi reply timeout: {msg_id:#06x} tx={tx} went unanswered for {} s; {came}", timeout.as_secs_f32()),
    )
}

/// Parse a QMI TLV list into (type, value) pairs.
///
/// A TLV is type(1) then its little-endian length(2) then the value.
pub fn tlvs(body: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 <= body.len() {
        let t = body[i];
        let len = u16::from_le_bytes([body[i + 1], body[i + 2]]) as usize;
        i += 3;
        if i + len > body.len() {
            break;
        }
        out.push((t, body[i..i + len].to_vec()));
        i += len;
    }
    out
}

/// The QMI result TLV (type 0x02): result(2) then error code(2) if failure.
pub fn result_ok(body: &[u8]) -> bool {
    outcome(body) == Outcome::Done
}

/// Name the QMI error the modem gave in a refusal, if it gave one.
///
/// The result TLV (0x02) is result(2) then the error code(2); naming it
/// says which refusal this was instead of only that the modem refused. A
/// reply with no result TLV at all reads as zero here, so it is not a refusal
/// to compare codes against: [`outcome`] tells the two apart, and
/// [`verdict`] is what a refusal is said with.
pub fn error_code(body: &[u8]) -> u16 {
    tlvs(body)
        .iter()
        .find(|(t, v)| *t == 0x02 && v.len() >= 4)
        .map(|(_, v)| u16::from_le_bytes([v[2], v[3]]))
        .unwrap_or(0)
}

/// What a WDS Get Runtime Settings reply says of the call's IPv4 settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    pub address: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub mask: Ipv4Addr,
    /// The name servers the modem gave, in the order it gave them, with the
    /// all-zeroes placeholder a modem writes for one it has none of left out.
    pub dns: Vec<Ipv4Addr>,
    pub mtu: u32,
}

/// The tags a WDS Get Runtime Settings (0x002D) reply holds those in, as the
/// service's own description numbers them: the address, the gateway, the
/// mask, the two name servers and the MTU.
const IPV4_ADDRESS: u8 = 0x1e;
const IPV4_GATEWAY: u8 = 0x20;
const IPV4_MASK: u8 = 0x21;
const DNS_PRIMARY: u8 = 0x15;
const DNS_SECONDARY: u8 = 0x16;
const MTU: u8 = 0x29;
/// The MTU a call is given where the modem names none, and the range one may
/// hold: below it IPv4 does not fit its own minimum packet, above it the
/// data path's own aggregation would not carry the frames whole.
const DEFAULT_MTU: u32 = 1500;
const MTU_RANGE: std::ops::RangeInclusive<u32> = 576..=9000;

/// Read the IPv4 settings out of a WDS Get Runtime Settings reply.
///
/// `None` where the reply names no address or no gateway: a call whose
/// settings are half there carries no packet, and an address with no router
/// to send its answers back through is that.
pub fn runtime(body: &[u8]) -> Option<Runtime> {
    let held = tlvs(body);
    let at = |tag: u8| held.iter().find(|(t, _)| *t == tag).map(|(_, v)| v.clone());
    let address = at(IPV4_ADDRESS).and_then(|v| octets(&v)).map(Ipv4Addr::from)?;
    let gateway = at(IPV4_GATEWAY).and_then(|v| octets(&v)).map(Ipv4Addr::from)?;
    let mask = at(IPV4_MASK).and_then(|v| octets(&v)).map(Ipv4Addr::from)?;
    let dns = [DNS_PRIMARY, DNS_SECONDARY]
        .into_iter()
        .filter_map(&at)
        .filter_map(|v| octets(&v))
        .map(Ipv4Addr::from)
        .filter(|server| !server.is_unspecified())
        .collect();
    let mtu = at(MTU)
        .and_then(|v| <[u8; 4]>::try_from(v.get(..4)?).ok())
        .map(u32::from_le_bytes)
        .filter(|mtu| MTU_RANGE.contains(mtu))
        .unwrap_or(DEFAULT_MTU);
    Some(Runtime { address, gateway, mask, dns, mtu })
}

/// The four octets of an IPv4 field, turned to the order `Ipv4Addr` takes.
///
/// The modem writes them little-endian — the order its MTU is read in — so a
/// reader that took them as they came would name a different address than the
/// call was given, and the address it named would be the real one with its
/// first octet moved to the end.
fn octets(value: &[u8]) -> Option<[u8; 4]> {
    let held = <[u8; 4]>::try_from(value.get(..4)?).ok()?;
    Some([held[3], held[2], held[1], held[0]])
}

impl std::fmt::Display for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match crate::rmnet::prefix(self.mask) {
            Some(prefix) => write!(f, "{} /{prefix}", self.address)?,
            None => write!(f, "{} with the mask {}", self.address, self.mask)?,
        }
        write!(f, " through {}", self.gateway)?;
        let servers: Vec<String> = self.dns.iter().map(|server| server.to_string()).collect();
        if servers.is_empty() {
            write!(f, ", no name server")?;
        } else {
            write!(f, ", name servers {}", servers.join(" "))?;
        }
        write!(f, ", an mtu of {}", self.mtu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_names_the_packets_that_came_instead_of_the_reply() {
        let mut passed = Passed::default();
        passed.note(0x04, 0, 0x0040, 30);
        passed.note(0x02, 2, 0x0024, 12);
        let said = unanswered(0x0024, 1, Duration::from_secs(5), &passed).to_string();
        assert!(said.contains("0x0024 tx=1"), "{said}");
        assert!(said.contains("2 packet(s)"), "{said}");
        assert!(said.contains("an indication tx=0 msg=0x0040 30 bytes"), "{said}");
        assert!(said.contains("a response tx=2 msg=0x0024 12 bytes"), "{said}");
    }

    #[test]
    fn a_timeout_with_nothing_back_says_that() {
        let said = unanswered(0x0020, 7, Duration::from_secs(45), &Passed::default()).to_string();
        assert!(said.contains("nothing came back at all"), "{said}");
    }

    #[test]
    fn only_the_first_packets_passed_over_are_named_and_the_rest_counted() {
        let mut passed = Passed::default();
        for msg_id in 0..PASSED_NAMED as u16 + 4 {
            passed.note(0x04, 0, msg_id, 8);
        }
        let said = unanswered(0x0024, 1, Duration::from_secs(5), &passed).to_string();
        assert!(said.contains("12 packet(s)"), "{said}");
        assert!(said.contains("and 4 more"), "{said}");
    }

    /// The body of the reply the last run could not read: the modem's answer
    /// to NAS GetServingSystem as it came, whose 0x01 TLV is a serving system
    /// saying searching and detached, and which carries no result TLV at all.
    const SERVING_SEARCHING: [u8; 21] = [
        0x01, 0x06, 0x00, 0x02, 0x02, 0x02, 0x00, 0x01, 0x00, 0x11, 0x01, 0x00, 0x00, 0x22, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ];

    #[test]
    fn only_a_response_that_names_the_request_answers_it() {
        assert!(answers(KIND_RESPONSE, 3, 0x0024, 3, 0x0024));
        // NAS numbers the serving system's indication and the request that
        // reads the serving system with the same message id, so an indication
        // can carry the ids this request sent and still not answer it.
        assert!(!answers(KIND_INDICATION, 3, 0x0024, 3, 0x0024), "an indication is not the answer");
        assert!(!answers(KIND_REQUEST, 3, 0x0024, 3, 0x0024), "a request of the modem's own answers nothing");
        assert!(!answers(0x07, 3, 0x0024, 3, 0x0024), "a kind this header does not name answers nothing");
        assert!(!answers(KIND_RESPONSE, 4, 0x0024, 3, 0x0024), "another transaction's reply is not this one's");
        assert!(!answers(KIND_RESPONSE, 3, 0x0025, 3, 0x0024), "another message's reply is not this one's");
    }

    #[test]
    fn a_reply_with_no_result_tlv_is_a_protocol_error_and_not_a_refusal_with_code_zero() {
        assert_eq!(outcome(&SERVING_SEARCHING), Outcome::NoResult);
        assert!(!result_ok(&SERVING_SEARCHING));
        let said = verdict(&SERVING_SEARCHING);
        assert!(said.contains("protocol error"), "{said}");
        assert!(!said.contains("QMI_ERR_0"), "{said}");
    }

    #[test]
    fn a_result_tlv_says_whether_the_request_was_done_or_what_it_was_refused_with() {
        // A TLV is its tag, then its length as two little-endian bytes, then
        // the value.
        assert_eq!(outcome(&[0x02, 0x02, 0x00, 0x00, 0x00]), Outcome::Done);
        assert_eq!(outcome(&[0x02, 0x04, 0x00, 0x01, 0x00, 0x4a, 0x00]), Outcome::Refused(Some(74)));
        assert_eq!(
            outcome(&[0x02, 0x02, 0x00, 0x01, 0x00]),
            Outcome::Refused(None),
            "a refusal cut off before its code names none"
        );
        assert_eq!(outcome(&[]), Outcome::NoResult);
        assert_eq!(verdict(&[0x02, 0x04, 0x00, 0x01, 0x00, 0x4a, 0x00]), "QMI_ERR_74");
    }

    #[test]
    fn a_reply_that_cannot_be_read_is_described_by_its_kind_its_ids_and_each_tlv() {
        // A response to NAS GetServingSystem, tx 3, with the body above.
        let mut raw = vec![KIND_RESPONSE, 0x03, 0x00, 0x24, 0x00, SERVING_SEARCHING.len() as u8, 0];
        raw.extend_from_slice(&SERVING_SEARCHING);
        let said = described(&raw);
        assert!(said.contains("a response"), "{said}");
        assert!(said.contains("tx=3"), "{said}");
        assert!(said.contains("msg=0x0024"), "{said}");
        assert!(said.contains("0x01:6B"), "{said}");
        assert!(said.contains("0x11:1B"), "{said}");
        assert!(said.contains("0x22:5B"), "{said}");
        assert_eq!(body(&raw), SERVING_SEARCHING);
        assert!(described(&[0x02]).contains("too short"), "a packet with no header says how short it is");
    }

    /// One TLV as a reply carries it: its tag, its length in two little-endian
    /// bytes, then its value.
    fn one(tag: u8, value: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        out.extend_from_slice(value);
        out
    }

    /// The settings a call is given on the phone's own network, as the modem
    /// describes them: the two name servers, the address, the gateway, the
    /// mask and the MTU.
    fn settings() -> Vec<u8> {
        let mut body = Vec::new();
        // The addresses are written the way the modem writes them: little-endian,
        // so `10.123.45.6` is the four bytes 6, 45, 123, 10.
        body.extend_from_slice(&one(0x15, &[86, 128, 96, 202]));
        body.extend_from_slice(&one(0x16, &[166, 128, 96, 202]));
        body.extend_from_slice(&one(0x1e, &[6, 45, 123, 10]));
        body.extend_from_slice(&one(0x20, &[1, 45, 123, 10]));
        body.extend_from_slice(&one(0x21, &[252, 255, 255, 255]));
        body.extend_from_slice(&one(0x29, &1500u32.to_le_bytes()));
        body
    }

    #[test]
    fn the_settings_a_call_is_given_are_read_from_the_reply_that_names_them() {
        let held = runtime(&settings()).expect("the settings");
        assert_eq!(held.address, Ipv4Addr::new(10, 123, 45, 6));
        assert_eq!(held.gateway, Ipv4Addr::new(10, 123, 45, 1));
        assert_eq!(held.mask, Ipv4Addr::new(255, 255, 255, 252));
        assert_eq!(held.dns, [Ipv4Addr::new(202, 96, 128, 86), Ipv4Addr::new(202, 96, 128, 166)]);
        assert_eq!(held.mtu, 1500);
    }

    #[test]
    fn a_call_without_an_address_or_a_router_is_not_a_call_that_carries_packets() {
        // Each field is seven bytes: its tag, its length, its value.
        let mut no_address = settings();
        no_address.drain(14..21);
        assert_eq!(runtime(&no_address), None, "a router with no address in front of it");
        let mut no_gateway = settings();
        no_gateway.drain(21..28);
        assert_eq!(runtime(&no_gateway), None, "an address with no router to answer through");
        assert_eq!(runtime(&[]), None);
    }

    #[test]
    fn a_placeholder_name_server_is_left_out_and_an_impossible_mtu_is_not_taken() {
        // The modem writes an all-zeroes address for a name server it has
        // none of, and the MTU it writes is only taken inside the range one
        // may hold.
        let mut body = Vec::new();
        body.extend_from_slice(&one(0x15, &[86, 128, 96, 202]));
        body.extend_from_slice(&one(0x16, &[0, 0, 0, 0]));
        body.extend_from_slice(&one(0x1e, &[6, 45, 123, 10]));
        body.extend_from_slice(&one(0x20, &[1, 45, 123, 10]));
        body.extend_from_slice(&one(0x21, &[252, 255, 255, 255]));
        body.extend_from_slice(&one(0x29, &9001u32.to_le_bytes()));
        let held = runtime(&body).expect("the settings");
        assert_eq!(held.dns, [Ipv4Addr::new(202, 96, 128, 86)], "an all-zeroes name server is no name server");
        assert_eq!(held.mtu, DEFAULT_MTU, "an MTU outside the range a call may hold is not taken");
        let mut body = settings();
        body.drain(35..42);
        assert_eq!(runtime(&body).map(|runtime| runtime.mtu), Some(DEFAULT_MTU), "a reply that names no MTU");
    }
}
