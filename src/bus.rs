//! One CAN bus handle: a driver, a reader thread and any number of frame subscribers.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Bitrates the slcan / pcan drivers support, in bit/s.
pub const BITRATES: [u32; 9] = [
    10_000, 20_000, 50_000, 100_000, 125_000, 250_000, 500_000, 800_000, 1_000_000,
];

/// Every interface `CanBus::open` knows, in menu order: (name, usual channel, bitrate set by the app).
/// Virtual buses have no bitrate; socketcan's is set with `ip link`. Socketcan is Linux only.
const INTERFACES: [(&str, &str, bool); 5] = [
    ("virtual", "local", false),
    ("socketcan", "can0", false),
    ("udp_multicast", "239.74.163.2", false),
    ("pcan", "PCAN_USBBUS1", true),
    (
        "slcan",
        if cfg!(windows) {
            "COM3"
        } else if cfg!(target_os = "macos") {
            "/dev/tty.usbmodem1"
        } else {
            "/dev/ttyACM0"
        },
        true,
    ),
];

/// Interface names `CanBus::open` accepts on this OS.
pub fn interfaces() -> Vec<&'static str> {
    (INTERFACES.iter())
        .filter(|i| i.0 != "socketcan" || cfg!(target_os = "linux"))
        .map(|i| i.0)
        .collect()
}

/// Usual channel name for an interface, "" if unknown.
pub fn default_channel(iface: &str) -> &'static str {
    INTERFACES.iter().find(|i| i.0 == iface).map_or("", |i| i.1)
}

/// Interfaces where the bitrate is set by the app.
pub fn has_bitrate(iface: &str) -> bool {
    INTERFACES.iter().any(|i| i.0 == iface && i.2)
}

/// A standard 11-bit CAN frame, received or sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Seconds since the Unix epoch.
    pub ts: f64,
    pub cob_id: u16,
    /// Empty for remote frames.
    pub data: Vec<u8>,
    /// False = sent by us.
    pub rx: bool,
    /// Remote transmission request.
    pub rtr: bool,
}

/// Seconds since the Unix epoch, the timestamp of `Frame`.
pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// (cob_id, data, rtr) of a standard 11-bit frame.
type Raw = (u16, Vec<u8>, bool);

trait Driver: Send + Sync {
    fn send(&self, raw: &Raw) -> io::Result<()>;
    /// Waits up to about `timeout` for the next standard data or remote frame.
    fn recv(&self, timeout: Duration) -> io::Result<Option<Raw>>;
}

/// An open bus. Dropping it stops the reader thread and closes the driver.
pub struct CanBus {
    driver: Arc<dyn Driver>,
    subscribers: Arc<Mutex<Vec<Sender<Frame>>>>,
    errors: Arc<ErrorLatch>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

fn dispatch(subscribers: &Mutex<Vec<Sender<Frame>>>, frame: Frame) {
    subscribers.lock().unwrap().retain(|tx| tx.send(frame.clone()).is_ok());
}

/// A failing adapter errors every 100 ms: report it again only after this long without errors.
const ERROR_QUIET: Duration = Duration::from_secs(5);

/// Background errors (reader thread, emulated node), reported once per burst.
#[derive(Default)]
struct ErrorLatch(Mutex<(Option<String>, Option<Instant>)>); // (to report, last error)

impl ErrorLatch {
    fn record(&self, msg: String, now: Instant) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.1.is_none_or(|last| now.duration_since(last) >= ERROR_QUIET) {
            s.0 = Some(msg);
        }
        s.1 = Some(now);
    }

    fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0.take()
    }
}

impl CanBus {
    /// Opens `iface` ("virtual", "udp_multicast", "slcan", "pcan", "socketcan") and starts reading.
    pub fn open(iface: &str, channel: &str, bitrate: u32) -> Result<Arc<Self>, String> {
        let driver: Arc<dyn Driver> = match iface {
            "virtual" => Arc::new(Virtual::open(channel)),
            "udp_multicast" => Arc::new(Udp::open(channel).map_err(|e| e.to_string())?),
            "slcan" => Arc::new(Slcan::open(channel, bitrate).map_err(|e| e.to_string())?),
            "pcan" => Arc::new(Pcan::open(channel, bitrate)?),
            #[cfg(target_os = "linux")]
            "socketcan" => Arc::new(SocketCan::open(channel).map_err(|e| e.to_string())?),
            _ => return Err(format!("Unsupported interface {iface:?}")),
        };
        Ok(Self::start(driver))
    }

    fn start(driver: Arc<dyn Driver>) -> Arc<Self> {
        let subscribers: Arc<Mutex<Vec<Sender<Frame>>>> = Arc::default();
        let errors: Arc<ErrorLatch> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let (driver, subscribers, stop) = (driver.clone(), subscribers.clone(), stop.clone());
            let errors = errors.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match driver.recv(Duration::from_millis(50)) {
                        Ok(Some((cob_id, data, rtr))) => dispatch(
                            &subscribers,
                            Frame {
                                ts: now(),
                                cob_id,
                                data,
                                rx: true,
                                rtr,
                            },
                        ),
                        Ok(None) => {}
                        // e.g. adapter unplugged: keep the thread alive without spinning
                        Err(e) => {
                            errors.record(e.to_string(), Instant::now());
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })
        };
        Arc::new(Self {
            driver,
            subscribers,
            errors,
            stop,
            reader: Some(reader),
        })
    }

    /// First background error after a quiet period (5 s), once; None otherwise.
    pub fn take_error(&self) -> Option<String> {
        self.errors.take()
    }

    /// Records an error of a background user of the bus (the emulated node) for `take_error`.
    pub(crate) fn report_error(&self, msg: String) {
        self.errors.record(msg, Instant::now());
    }

    /// Every frame received or sent from now on. Dropping the receiver unsubscribes.
    pub fn subscribe(&self) -> Receiver<Frame> {
        let (tx, rx) = channel();
        self.subscribers.lock().unwrap().push(tx);
        rx
    }

    /// Sends a frame and dispatches it to subscribers with `rx: false`.
    pub fn send(&self, cob_id: u16, data: &[u8], rtr: bool) -> Result<(), String> {
        if cob_id > 0x7FF {
            return Err("COB-ID must be in range 0x000..0x7FF".into());
        }
        if data.len() > 8 {
            return Err("Classic CAN frames carry at most 8 data bytes".into());
        }
        self.driver
            .send(&(cob_id, data.to_vec(), rtr))
            .map_err(|e| e.to_string())?;
        dispatch(
            &self.subscribers,
            Frame {
                ts: now(),
                cob_id,
                data: data.to_vec(),
                rx: false,
                rtr,
            },
        );
        Ok(())
    }
}

impl Drop for CanBus {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn unique_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    (u64::from(std::process::id()) << 32) ^ (nanos << 8) ^ NEXT.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------- virtual (in-process)

/// Buses opened in this process: (channel, bus id, inbox).
static VIRTUAL: Mutex<Vec<(String, u64, Sender<Raw>)>> = Mutex::new(Vec::new());

struct Virtual {
    id: u64,
    channel: String,
    inbox: Mutex<Receiver<Raw>>,
}

impl Virtual {
    fn open(name: &str) -> Self {
        let (tx, rx) = channel();
        let id = unique_id();
        VIRTUAL.lock().unwrap().push((name.to_string(), id, tx));
        Self {
            id,
            channel: name.to_string(),
            inbox: Mutex::new(rx),
        }
    }
}

impl Driver for Virtual {
    fn send(&self, raw: &Raw) -> io::Result<()> {
        for (ch, id, tx) in VIRTUAL.lock().unwrap().iter() {
            if *ch == self.channel && *id != self.id {
                let _ = tx.send(raw.clone());
            }
        }
        Ok(())
    }

    fn recv(&self, timeout: Duration) -> io::Result<Option<Raw>> {
        Ok(self.inbox.lock().unwrap().recv_timeout(timeout).ok())
    }
}

impl Drop for Virtual {
    fn drop(&mut self) {
        VIRTUAL.lock().unwrap().retain(|(_, id, _)| *id != self.id);
    }
}

// ---------------------------------------------------------------- UDP multicast (between processes)

const UDP_PORT: u16 = 43113;

/// Datagram: sender id (8 bytes) | COB-ID (2, LE) | rtr (1) | data.
struct Udp {
    socket: UdpSocket,
    group: SocketAddrV4,
    id: u64,
}

impl Udp {
    fn open(channel: &str) -> io::Result<Self> {
        use socket2::{Domain, Protocol, Socket, Type};
        let group: Ipv4Addr = channel
            .trim()
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Channel must be an IPv4 multicast address"))?;
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // the emulator in another process binds the same port; BSD/macOS also need SO_REUSEPORT
        socket.set_reuse_address(true)?;
        #[cfg(unix)]
        socket.set_reuse_port(true)?;
        socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, UDP_PORT).into())?;
        socket.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)?;
        socket.set_multicast_loop_v4(true)?;
        let socket: UdpSocket = socket.into();
        Ok(Self {
            socket,
            group: SocketAddrV4::new(group, UDP_PORT),
            id: unique_id(),
        })
    }
}

impl Driver for Udp {
    fn send(&self, (cob, data, rtr): &Raw) -> io::Result<()> {
        let mut packet = self.id.to_le_bytes().to_vec();
        packet.extend(cob.to_le_bytes());
        packet.push(*rtr as u8);
        packet.extend(data);
        self.socket.send_to(&packet, self.group).map(drop)
    }

    fn recv(&self, timeout: Duration) -> io::Result<Option<Raw>> {
        self.socket.set_read_timeout(Some(timeout))?;
        let mut buf = [0u8; 64];
        match self.socket.recv_from(&mut buf) {
            Ok((n, _)) if (11..=19).contains(&n) && buf[..8] != self.id.to_le_bytes() => {
                let cob = u16::from_le_bytes([buf[8], buf[9]]);
                Ok((cob <= 0x7FF).then(|| (cob, buf[11..n].to_vec(), buf[10] != 0)))
            }
            Ok(_) => Ok(None),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

// ---------------------------------------------------------------- slcan (CANable, USBtin, ...)

struct Slcan {
    tx: Mutex<Box<dyn serialport::SerialPort>>,
    rx: Mutex<(Box<dyn serialport::SerialPort>, Vec<u8>)>,
}

impl Slcan {
    fn open(channel: &str, bitrate: u32) -> io::Result<Self> {
        let code = BITRATES
            .iter()
            .position(|&b| b == bitrate)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Unsupported bitrate"))?;
        let mut port = serialport::new(channel, 115_200)
            .timeout(Duration::from_millis(50))
            .open()?;
        port.write_all(format!("C\rS{code}\rO\r").as_bytes())?;
        let rx = port.try_clone()?;
        Ok(Self {
            tx: Mutex::new(port),
            rx: Mutex::new((rx, Vec::new())),
        })
    }
}

/// Parses one slcan line ("t1232AABB" / "r1230"); None for anything else.
fn slcan_parse(line: &[u8]) -> Option<Raw> {
    let s = std::str::from_utf8(line).ok()?;
    let rtr = match s.get(..1)? {
        "t" => false,
        "r" => true,
        _ => return None, // extended frames, acks, bells
    };
    let id = u16::from_str_radix(s.get(1..4)?, 16).ok()?;
    let len = s.get(4..5)?.parse::<usize>().ok()?.min(8);
    let data = if rtr {
        vec![0; len]
    } else {
        crate::protocol::parse_hex_bytes(s.get(5..5 + 2 * len)?).ok()?
    };
    Some((id, if rtr { Vec::new() } else { data }, rtr))
}

impl Driver for Slcan {
    fn send(&self, (cob, data, rtr): &Raw) -> io::Result<()> {
        let line = if *rtr {
            format!("r{cob:03X}{}\r", data.len())
        } else {
            let hex: String = data.iter().map(|b| format!("{b:02X}")).collect();
            format!("t{cob:03X}{}{hex}\r", data.len())
        };
        self.tx.lock().unwrap().write_all(line.as_bytes())
    }

    fn recv(&self, timeout: Duration) -> io::Result<Option<Raw>> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.rx.lock().unwrap();
        let (port, buf) = &mut *guard;
        loop {
            while let Some(end) = buf.iter().position(|&b| b == b'\r' || b == 7) {
                let line: Vec<u8> = buf.drain(..=end).collect();
                if let Some(raw) = slcan_parse(&line[..line.len() - 1]) {
                    return Ok(Some(raw));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            let mut chunk = [0u8; 256];
            match port.read(&mut chunk) {
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Slcan {
    fn drop(&mut self) {
        let _ = self.tx.lock().unwrap().write_all(b"C\r");
    }
}

// ---------------------------------------------------------------- PEAK PCAN (PCANBasic / PCBUSB on macOS)

#[repr(C)]
#[derive(Default)]
struct PcanMsg {
    id: u32,
    msgtype: u8,
    len: u8,
    data: [u8; 8],
}

#[repr(C)]
#[derive(Default)]
struct PcanTimestamp {
    millis: u32,
    overflow: u16,
    micros: u16,
}

type PcanInit = unsafe extern "system" fn(u16, u16, u8, u32, u16) -> u32;
type PcanUninit = unsafe extern "system" fn(u16) -> u32;
type PcanRead = unsafe extern "system" fn(u16, *mut PcanMsg, *mut PcanTimestamp) -> u32;
type PcanWrite = unsafe extern "system" fn(u16, *mut PcanMsg) -> u32;

struct Pcan {
    channel: u16,
    read: PcanRead,
    write: PcanWrite,
    uninit: PcanUninit,
    _lib: libloading::Library, // keeps the function pointers valid
}

/// "PCAN_USBBUS1" -> 0x51 and so on; a plain number is taken as the raw handle.
fn pcan_channel(name: &str) -> Option<u16> {
    let name = name.trim().to_ascii_uppercase();
    for (prefix, low, high) in [
        ("PCAN_USBBUS", 0x50, 0x500),
        ("PCAN_PCIBUS", 0x40, 0x400),
        ("PCAN_LANBUS", 0x800, 0x800),
    ] {
        if let Some(n) = name.strip_prefix(prefix).and_then(|n| n.parse::<u16>().ok()) {
            return match n {
                1..=8 => Some(low + n),
                9..=16 => Some(high + n),
                _ => None,
            };
        }
    }
    crate::protocol::parse_int(&name)
        .ok()
        .and_then(|n| u16::try_from(n).ok())
}

impl Pcan {
    fn open(channel: &str, bitrate: u32) -> Result<Self, String> {
        let handle = pcan_channel(channel).ok_or_else(|| format!("Unknown PCAN channel {channel:?}"))?;
        // BTR0/BTR1 values for an 8 MHz SJA1000 clock, as in PCANBasic's PCAN_BAUD_* constants
        let btr = match bitrate {
            1_000_000 => 0x0014,
            800_000 => 0x0016,
            500_000 => 0x001C,
            250_000 => 0x011C,
            125_000 => 0x031C,
            100_000 => 0x432F,
            50_000 => 0x472F,
            20_000 => 0x532F,
            10_000 => 0x672F,
            _ => return Err("Unsupported bitrate".into()),
        };
        let name = if cfg!(windows) {
            "PCANBasic.dll"
        } else if cfg!(target_os = "macos") {
            "libPCBUSB.dylib"
        } else {
            "libpcanbasic.so"
        };
        // SAFETY: loading the vendor library and resolving its documented C API.
        unsafe {
            let lib = libloading::Library::new(name)
                .map_err(|e| format!("{name} not found, install the PEAK driver ({e})"))?;
            let sym = |e: libloading::Error| e.to_string();
            let init = *lib.get::<PcanInit>(b"CAN_Initialize").map_err(sym)?;
            let pcan = Self {
                channel: handle,
                read: *lib.get::<PcanRead>(b"CAN_Read").map_err(sym)?,
                write: *lib.get::<PcanWrite>(b"CAN_Write").map_err(sym)?,
                uninit: *lib.get::<PcanUninit>(b"CAN_Uninitialize").map_err(sym)?,
                _lib: lib,
            };
            match init(handle, btr, 0, 0, 0) {
                0 => Ok(pcan),
                status => Err(format!("CAN_Initialize failed (PCAN status 0x{status:X})")),
            }
        }
    }
}

impl Driver for Pcan {
    fn send(&self, (cob, data, rtr): &Raw) -> io::Result<()> {
        let mut msg = PcanMsg {
            id: *cob as u32,
            msgtype: *rtr as u8,
            len: data.len() as u8,
            ..Default::default()
        };
        msg.data[..data.len()].copy_from_slice(data);
        // SAFETY: msg is a valid TPCANMsg for the duration of the call.
        match unsafe { (self.write)(self.channel, &mut msg) } {
            0 => Ok(()),
            status => Err(io::Error::other(format!("CAN_Write failed (PCAN status 0x{status:X})"))),
        }
    }

    fn recv(&self, timeout: Duration) -> io::Result<Option<Raw>> {
        let deadline = Instant::now() + timeout;
        loop {
            let (mut msg, mut ts) = (PcanMsg::default(), PcanTimestamp::default());
            // SAFETY: both out-pointers are valid for the duration of the call.
            let status = unsafe { (self.read)(self.channel, &mut msg, &mut ts) };
            // 0x02 extended, 0x40 error frame, 0x80 status message: not CANopen data
            if status == 0 && msg.msgtype & 0xC2 == 0 {
                let len = (msg.len as usize).min(8);
                let rtr = msg.msgtype & 0x01 != 0;
                return Ok(Some((
                    msg.id as u16,
                    if rtr { Vec::new() } else { msg.data[..len].to_vec() },
                    rtr,
                )));
            }
            if status != 0 {
                // shortcut: polls the receive queue every ms; use the PCAN receive event if latency matters
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl Drop for Pcan {
    fn drop(&mut self) {
        // SAFETY: the library is still loaded (dropped after this).
        unsafe { (self.uninit)(self.channel) };
    }
}

// ---------------------------------------------------------------- Linux SocketCAN

#[cfg(target_os = "linux")]
struct SocketCan(socketcan::CanSocket);

#[cfg(target_os = "linux")]
impl SocketCan {
    fn open(channel: &str) -> io::Result<Self> {
        use socketcan::Socket;
        Ok(Self(socketcan::CanSocket::open(channel)?))
    }
}

#[cfg(target_os = "linux")]
impl Driver for SocketCan {
    fn send(&self, (cob, data, rtr): &Raw) -> io::Result<()> {
        use socketcan::{CanFrame, EmbeddedFrame, Socket, StandardId};
        let id = StandardId::new(*cob).unwrap();
        let frame = if *rtr {
            CanFrame::new_remote(id, data.len())
        } else {
            CanFrame::new(id, data)
        };
        self.0.write_frame(&frame.unwrap())
    }

    fn recv(&self, timeout: Duration) -> io::Result<Option<Raw>> {
        use socketcan::{CanFrame, EmbeddedFrame, Frame, Socket};
        match self.0.read_frame_timeout(timeout) {
            Ok(f @ (CanFrame::Data(_) | CanFrame::Remote(_))) if !f.is_extended() => {
                let rtr = f.is_remote_frame();
                Ok(Some((
                    f.raw_id() as u16,
                    if rtr { Vec::new() } else { f.data().to_vec() },
                    rtr,
                )))
            }
            Ok(_) => Ok(None),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slcan_lines() {
        assert_eq!(slcan_parse(b"t1852AABB"), Some((0x185, vec![0xAA, 0xBB], false)));
        assert_eq!(slcan_parse(b"r7050"), Some((0x705, vec![], true)));
        assert_eq!(slcan_parse(b"T000001852AABB"), None);
        assert_eq!(slcan_parse(b"z"), None);
        assert_eq!(slcan_parse(b"t18"), None);
    }

    #[test]
    fn interface_table() {
        let mut want = vec!["virtual", "udp_multicast", "pcan", "slcan"];
        if cfg!(target_os = "linux") {
            want.insert(1, "socketcan");
        }
        assert_eq!(interfaces(), want);
        let channels = ["local", "can0", "239.74.163.2", "PCAN_USBBUS1"];
        for (iface, channel) in ["virtual", "socketcan", "udp_multicast", "pcan"]
            .into_iter()
            .zip(channels)
        {
            assert_eq!(default_channel(iface), channel);
        }
        let slcan = if cfg!(windows) {
            "COM3"
        } else if cfg!(target_os = "macos") {
            "/dev/tty.usbmodem1"
        } else {
            "/dev/ttyACM0"
        };
        assert_eq!(default_channel("slcan"), slcan);
        assert_eq!(default_channel("kvaser"), "");
        let with_bitrate: Vec<_> = ["virtual", "socketcan", "udp_multicast", "pcan", "slcan", "x"]
            .into_iter()
            .filter(|i| has_bitrate(i))
            .collect();
        assert_eq!(with_bitrate, ["pcan", "slcan"]);
    }

    #[test]
    fn pcan_channels() {
        assert_eq!(pcan_channel("PCAN_USBBUS1"), Some(0x51));
        assert_eq!(pcan_channel("pcan_usbbus9"), Some(0x509));
        assert_eq!(pcan_channel("PCAN_LANBUS2"), Some(0x802));
        assert_eq!(pcan_channel("0x51"), Some(0x51));
        assert_eq!(pcan_channel("PCAN_USBBUS0"), None);
    }

    struct Broken;

    impl Driver for Broken {
        fn send(&self, _: &Raw) -> io::Result<()> {
            Err(io::Error::other("unplugged"))
        }
        fn recv(&self, _: Duration) -> io::Result<Option<Raw>> {
            Err(io::Error::other("unplugged"))
        }
    }

    #[test]
    fn reader_errors_reported_once_per_burst() {
        let bus = CanBus::start(Arc::new(Broken));
        std::thread::sleep(Duration::from_millis(350)); // ~4 failed reads
        assert_eq!(bus.take_error().as_deref(), Some("unplugged"));
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(bus.take_error(), None); // still the same burst
        assert!(bus.send(0x100, &[], false).is_err()); // send errors go to the caller, not the latch
        assert_eq!(bus.take_error(), None);

        let latch = ErrorLatch::default();
        let t0 = Instant::now();
        latch.record("a".into(), t0);
        latch.record("b".into(), t0 + Duration::from_secs(1));
        assert_eq!(latch.take().as_deref(), Some("a"));
        latch.record("c".into(), t0 + Duration::from_secs(5)); // only 4 s quiet
        assert_eq!(latch.take(), None);
        latch.record("d".into(), t0 + Duration::from_secs(11));
        assert_eq!(latch.take().as_deref(), Some("d"));
    }

    #[test]
    fn virtual_buses_share_a_channel() {
        let a = CanBus::open("virtual", "bus-test", 0).unwrap();
        let b = CanBus::open("virtual", "bus-test", 0).unwrap();
        let other = CanBus::open("virtual", "bus-test-other", 0).unwrap();
        let (rx_a, rx_b, rx_other) = (a.subscribe(), b.subscribe(), other.subscribe());
        a.send(0x123, &[1, 2], false).unwrap();
        let t = Duration::from_secs(1);
        assert_eq!(rx_a.recv_timeout(t).map(|f| f.rx), Ok(false)); // our own Tx
        let f = rx_b.recv_timeout(t).unwrap();
        assert!(f.rx && f.cob_id == 0x123 && f.data == [1, 2]);
        assert!(rx_other.recv_timeout(Duration::from_millis(100)).is_err());
        assert!(a.send(0x800, &[], false).is_err());
        assert!(a.send(0x100, &[0; 9], false).is_err());
    }
}
