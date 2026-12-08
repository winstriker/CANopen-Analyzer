//! Everything the window shows and does, without the UI, so it can be tested headless.
//! The UI calls `poll` every millisecond and re-renders when it returns true.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::bus::{CanBus, Frame, now};
use crate::emulator::{EmulatedNode, Od};
use crate::filter::{FilterForm, FrameFilter, form_or_text, id_groups};
use crate::protocol::*;
use crate::sdo::{SdoClient, SdoError};

mod ticker;
use ticker::{Event, Job, Key, Ticker};

/// Frames kept in the trace (oldest dropped).
pub const TRACE_LIMIT: usize = 5000;
/// SDO log rows kept.
pub const LOG_LIMIT: usize = 500;
/// Samples kept per plotted SDO job or received PDO.
pub const PLOT_HISTORY: usize = 2000;

/// Quick picks for the SDO form: (label, index, sub-index, type).
pub const COMMON_OBJECTS: [(&str, u16, u8, DataType); 12] = [
    ("Device type", 0x1000, 0, DataType::U32),
    ("Error register", 0x1001, 0, DataType::U8),
    ("Device name", 0x1008, 0, DataType::Str),
    ("Hardware version", 0x1009, 0, DataType::Str),
    ("Software version", 0x100A, 0, DataType::Str),
    ("Heartbeat time", 0x1017, 0, DataType::U16),
    ("Vendor-ID", 0x1018, 1, DataType::U32),
    ("Product code", 0x1018, 2, DataType::U32),
    ("Revision", 0x1018, 3, DataType::U32),
    ("Serial number", 0x1018, 4, DataType::U32),
    ("TPDO1 COB-ID", 0x1800, 1, DataType::U32),
    ("TPDO1 event timer", 0x1800, 5, DataType::U16),
];

/// PDO presets: RPDO1-4 then TPDO1-4.
pub const PDO_PRESETS: [(&str, u16); 8] = [
    ("RPDO1", RPDO_BASE[0]),
    ("RPDO2", RPDO_BASE[1]),
    ("RPDO3", RPDO_BASE[2]),
    ("RPDO4", RPDO_BASE[3]),
    ("TPDO1", TPDO_BASE[0]),
    ("TPDO2", TPDO_BASE[1]),
    ("TPDO3", TPDO_BASE[2]),
    ("TPDO4", TPDO_BASE[3]),
];

// ---------------------------------------------------------------- workspace file (same JSON as the Python version)

/// Master: SDO client + optional emulator. Slave: the app is an emulated node itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Master,
    Slave,
}

/// SDO direction: read = upload, write = download.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Read,
    Write,
}

/// Connection settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub iface: String,
    pub channel: String,
    pub bitrate: u32,
    pub mode: Mode,
    pub slave_node: u8,
    pub emulator: bool,
    pub emu_node: u8,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            iface: "virtual".into(),
            channel: "local".into(),
            bitrate: 500_000,
            mode: Mode::Master,
            slave_node: 1,
            emulator: true,
            emu_node: 1,
        }
    }
}

/// SDO form; index and sub-index are kept as typed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SdoForm {
    pub node: u8,
    pub index: String,
    pub sub: String,
    #[serde(rename = "type")]
    pub dtype: DataType,
    pub value: String,
    pub timeout_ms: u64,
    pub period_ms: u64,
}

impl Default for SdoForm {
    fn default() -> Self {
        Self {
            node: 1,
            index: "0x1008".into(),
            sub: "0x00".into(),
            dtype: DataType::Str,
            value: String::new(),
            timeout_ms: 1000,
            period_ms: 1000,
        }
    }
}

/// PDO form; COB-ID and data are kept as typed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PdoForm {
    pub node: u8,
    pub cob: String,
    #[serde(rename = "data_hex")]
    pub data: String,
    pub period_ms: u64,
    /// How cyclic sends from this form change the data.
    pub pattern: PdoPattern,
}

impl Default for PdoForm {
    fn default() -> Self {
        Self {
            node: 1,
            cob: "0x201".into(),
            data: "00 00 00 00 00 00 00 00".into(),
            period_ms: 100,
            pattern: PdoPattern::default(),
        }
    }
}

/// What a cyclic PDO sends each time: the data as is, a wave in one field, or a sequence of byte edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wave {
    #[default]
    Fixed,
    Square,
    Sine,
    Sawtooth,
    Sequence,
}

impl Wave {
    pub const ALL: [Wave; 5] = [Wave::Fixed, Wave::Square, Wave::Sine, Wave::Sawtooth, Wave::Sequence];

    pub fn name(self) -> &'static str {
        match self {
            Wave::Fixed => "Fixed",
            Wave::Square => "Square",
            Wave::Sine => "Sine",
            Wave::Sawtooth => "Sawtooth",
            Wave::Sequence => "Sequence",
        }
    }
}

/// Pattern of a cyclic PDO, as typed in the form and saved with each job.
/// Frame `n` of a job is generated for time `n * job period` into the pattern, starting from the job's data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PdoPattern {
    pub wave: Wave,
    /// Waves write `len` bytes from byte `start`, read as `kind`.
    pub start: usize,
    pub len: usize,
    pub kind: FieldKind,
    pub big_endian: bool,
    pub min: String,
    pub max: String,
    /// Wave period, or the length of one sequence cycle.
    pub period_ms: u64,
    /// Sequence: each cycle starts from the job's data and applies every step whose time has come, in time
    /// order (steps at the same time in list order).
    pub sequence: Vec<SeqStep>,
}

/// A sequence step: at `at_ms` into the cycle, write `data` from byte `byte`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeqStep {
    pub at_ms: u64,
    pub byte: usize,
    pub data: Vec<u8>,
}

/// The step being typed in the cyclic PDO dialog, before it's added to the sequence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepForm {
    pub at_ms: u64,
    pub byte: usize,
    pub data: String,
}

impl Default for PdoPattern {
    fn default() -> Self {
        Self {
            wave: Wave::Fixed,
            start: 0,
            len: 1,
            kind: FieldKind::Unsigned,
            big_endian: false,
            min: "0".into(),
            max: "255".into(),
            period_ms: 1000,
            sequence: Vec::new(),
        }
    }
}

impl PdoPattern {
    /// The data to send `t_ms` into the pattern, built from `base`. Checks every setting, so a pattern
    /// that works at 0 ms works at any time.
    pub fn frame(&self, base: &[u8], t_ms: u64) -> Result<Vec<u8>, String> {
        let mut data = base.to_vec();
        let period = self.period_ms.max(1);
        let t = t_ms % period;
        match self.wave {
            Wave::Fixed => {}
            Wave::Sequence => {
                let mut steps: Vec<_> = self.sequence.iter().collect();
                steps.sort_by_key(|s| s.at_ms); // stable: steps at the same time keep their order
                for SeqStep {
                    at_ms: at,
                    byte,
                    data: value,
                } in steps
                {
                    if *at >= period {
                        return Err(format!("Step at {at} ms is past the {period} ms cycle"));
                    }
                    let end = byte + value.len();
                    if end > data.len() {
                        return Err(format!(
                            "Step at {at} ms writes byte {}, data has {} bytes",
                            end - 1,
                            data.len()
                        ));
                    }
                    if *at <= t {
                        data[*byte..end].copy_from_slice(value);
                    }
                }
            }
            wave => {
                let num = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite());
                let (Some(lo), Some(hi)) = (num(&self.min), num(&self.max)) else {
                    return Err("Min and max must be numbers".into());
                };
                let phase = t as f64 / period as f64;
                let v = match wave {
                    Wave::Square if phase < 0.5 => hi,
                    Wave::Square => lo,
                    Wave::Sine => (lo + hi) / 2.0 + (hi - lo) / 2.0 * (std::f64::consts::TAU * phase).sin(),
                    _ => lo + (hi - lo) * phase,
                };
                encode_field(&mut data, self.start, self.len, self.kind, self.big_endian, v)?;
            }
        }
        Ok(data)
    }
}

/// NMT / SYNC form.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NmtForm {
    pub node: u8,
    #[serde(rename = "broadcast_all")]
    pub all: bool,
    pub sync_period_ms: u64,
}

impl Default for NmtForm {
    fn default() -> Self {
        Self {
            node: 1,
            all: false,
            sync_period_ms: 1000,
        }
    }
}

/// A cyclic SDO job as saved in the workspace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SdoJobFile {
    pub op: Op,
    pub node: u8,
    pub index: u16,
    pub sub: u8,
    pub dtype: DataType,
    #[serde(default)]
    pub payload_hex: String,
    #[serde(default = "default_period")]
    pub period_ms: u64,
}

/// A cyclic PDO as saved in the workspace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdoJobFile {
    pub cob: u16,
    #[serde(default)]
    pub data_hex: String,
    #[serde(default = "default_period")]
    pub period_ms: u64,
    #[serde(default)]
    pub pattern: PdoPattern,
}

fn default_period() -> u64 {
    1000
}

/// The `.canworkspace` file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub version: u32,
    pub connection: Connection,
    pub sdo: SdoForm,
    pub sdo_cyclic: Vec<SdoJobFile>,
    pub pdo: PdoForm,
    pub pdo_cyclic: Vec<PdoJobFile>,
    pub nmt: NmtForm,
    #[serde(deserialize_with = "form_or_text")]
    pub trace_filter: FilterForm,
    #[serde(deserialize_with = "form_or_text")]
    pub log_filter: FilterForm,
}

impl Default for Workspace {
    fn default() -> Self {
        Session::default().workspace()
    }
}

fn plain_hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- runtime state

/// A cyclic SDO read or write.
pub struct SdoJob {
    pub id: u64,
    pub op: Op,
    pub node: u8,
    pub index: u16,
    pub sub: u8,
    pub dtype: DataType,
    pub payload: Vec<u8>,
    pub period_ms: u64,
    pub active: bool,
    /// Finished transfers.
    pub count: u64,
    /// Unix time of the last result, None before the first.
    pub updated: Option<f64>,
    pub result: String,
    pub ok: bool,
    /// (Unix time, value) for the plot, oldest first, at most `PLOT_HISTORY`.
    pub samples: VecDeque<(f64, f64)>,
}

impl SdoJob {
    /// Numeric reads can be plotted.
    pub fn plottable(&self) -> bool {
        self.op == Op::Read && self.dtype.size().is_some()
    }
}

/// A cyclic PDO send.
pub struct PdoJob {
    pub id: u64,
    pub cob: u16,
    /// Data before the pattern is applied.
    pub data: Vec<u8>,
    pub period_ms: u64,
    pub pattern: PdoPattern,
    pub active: bool,
    pub count: u64,
    /// (Unix time, data) of the frames sent, for the plot, oldest first, at most `PLOT_HISTORY`.
    pub history: VecDeque<(f64, Vec<u8>)>,
}

/// Last received frame of one PDO COB-ID.
pub struct RxPdo {
    pub data: Vec<u8>,
    pub count: u64,
    /// Time since the previous frame, None after the first.
    pub period_ms: Option<f64>,
    /// Unix time of the last frame.
    pub last: f64,
    /// (Unix time, data) for the plot, oldest first, at most `PLOT_HISTORY`.
    pub history: VecDeque<(f64, Vec<u8>)>,
}

/// What heartbeats and EMCYs told us about a node.
#[derive(Default)]
pub struct NodeInfo {
    /// NMT state from the last heartbeat (see `nmt_state_name`).
    pub state: Option<u8>,
    /// Unix time of the last heartbeat.
    pub heartbeat: Option<f64>,
    /// Last EMCY: (Unix time, error code, error register).
    pub emcy: Option<(f64, u16, u8)>,
}

/// One finished one-shot SDO transfer.
pub struct LogEntry {
    pub ts: f64,
    pub node: u8,
    pub op: Op,
    pub index: u16,
    pub sub: u8,
    pub dtype: DataType,
    pub result: String,
    pub ok: bool,
}

#[derive(Clone)]
struct Request {
    job: Option<u64>, // None = one-shot from the form
    op: Op,
    node: u8,
    index: u16,
    sub: u8,
    dtype: DataType,
    payload: Vec<u8>,
    /// Cyclic: set while queued or in flight, cleared by the worker when done.
    busy: Option<Arc<AtomicBool>>,
}

struct Done {
    req: Request,
    ok: bool,
    text: String,
    raw: Option<Vec<u8>>,
    ts: f64,
}

/// An open connection. Dropping it closes everything.
struct Link {
    bus: Arc<CanBus>,
    rx: Receiver<Frame>,
    sdo: Option<Arc<SdoClient>>,
    requests: Option<Sender<Request>>,
    results: Receiver<Done>,
    slave: Option<EmulatedNode>,
    emulator: Option<EmulatedNode>,
    /// Times the cyclic jobs; `ticks` are its reports.
    ticker: Ticker,
    ticks: Receiver<Event>,
}

impl Drop for Link {
    /// Stops the in-flight SDO transfer; the worker then exits without blocking us.
    fn drop(&mut self) {
        if let Some(sdo) = &self.sdo {
            sdo.cancel();
        }
    }
}

fn transfer(sdo: &SdoClient, r: &Request) -> (bool, String, Option<Vec<u8>>) {
    let result = match r.op {
        Op::Read => sdo.upload(r.node, r.index, r.sub).map(|raw| {
            let text = decode_value(r.dtype, &raw).unwrap_or_else(|e| e);
            (format!("{text}   [{}]", hex(&raw)), Some(raw))
        }),
        Op::Write => sdo
            .download(r.node, r.index, r.sub, &r.payload)
            .map(|()| (format!("OK   [{}]", hex(&r.payload)), None)),
    };
    match result {
        Ok((text, raw)) => (true, text, raw),
        Err(SdoError::Abort { code, .. }) => (false, format!("Abort 0x{code:08X}: {}", abort_text(code)), None),
        Err(SdoError::Other(msg)) => (false, msg, None),
    }
}

/// Local date and time of a frame timestamp, "2026-12-08 21:04:05.123456".
pub fn date_time(ts: f64) -> String {
    jiff::Timestamp::from_nanosecond((ts * 1e9) as i128)
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M:%S%.6f")
                .to_string()
        })
        .unwrap_or_default()
}

/// A trace log line: time, direction, COB-ID, type, DLC, data (or "RTR").
pub fn log_line(f: &Frame) -> String {
    format!(
        "{}  {}  {:03X}  {:<12}  {}  {}",
        date_time(f.ts),
        if f.rx { "Rx" } else { "Tx" },
        f.cob_id,
        describe_cob_id(f.cob_id),
        f.data.len(),
        if f.rtr { "RTR".into() } else { hex(&f.data) }
    )
}

/// The frames that pass a filter, written to a file as they arrive (see `Session::start_trace_log`).
pub struct TraceLog {
    pub path: PathBuf,
    filter: FrameFilter,
    out: BufWriter<File>,
    /// Frames written so far.
    pub frames: u64,
}

/// Plot points of bytes `start..start + len` of received PDO frames, and a line describing the last frame.
/// Frames too short for the range are skipped; Err if the range can't be decoded as `kind`.
pub fn pdo_points(
    history: &VecDeque<(f64, Vec<u8>)>,
    start: usize,
    len: usize,
    kind: FieldKind,
    big_endian: bool,
) -> Result<(Vec<(f64, f64)>, String), String> {
    let decode = |d: &[u8]| decode_field(d, start, len, kind, big_endian);
    let points = (history.iter())
        .map(|(ts, d)| decode(d).map(|v| v.map(|v| (*ts, v))))
        .collect::<Result<Vec<_>, _>>()?;
    let info = match history.back() {
        Some((_, last)) => {
            let end = (start + len).min(last.len());
            let value = decode(last).ok().flatten().map_or("frame too short".into(), fmt_g);
            format!(
                "[{}]   bytes {}..{} = [{}]   {value}",
                hex(last),
                start,
                start + len - 1,
                hex(&last[start.min(end)..end])
            )
        }
        None => String::new(),
    };
    Ok((points.into_iter().flatten().collect(), info))
}

/// Starts or stops job `$id` (0 = all) of `$session.$jobs` (`SdoJob`s or `PdoJob`s, timer `$key`), first due
/// one period from now. Starting needs a connection.
macro_rules! start_stop {
    ($session:expr, $jobs:ident, $key:path, $id:expr, $on:expr) => {{
        let (s, id, on) = ($session, $id, $on);
        if on && !s.is_connected() {
            return Err(NOT_CONNECTED.into());
        }
        let ids: Vec<u64> = (s.$jobs.iter_mut().filter(|j| j.id == id || id == 0))
            .map(|j| {
                j.active = on;
                j.id
            })
            .collect();
        for id in ids {
            s.retime($key(id));
        }
        Ok(())
    }};
}

/// Decoded value of an OD entry, raw hex if it doesn't decode.
pub fn od_text(dtype: DataType, raw: &[u8]) -> String {
    decode_value(dtype, raw).unwrap_or_else(|_| hex(raw))
}

/// Value text that `encode_value` turns back into `payload` (floats at full precision, no "(0x…)").
fn value_text(dtype: DataType, payload: &[u8]) -> String {
    match (dtype, payload.len()) {
        (DataType::F32, 4) => f32::from_le_bytes(payload.try_into().unwrap()).to_string(),
        (DataType::F64, 8) => f64::from_le_bytes(payload.try_into().unwrap()).to_string(),
        _ => od_text(dtype, payload).split(" (0x").next().unwrap_or_default().into(),
    }
}

/// Forms, jobs, received data and the open connection.
#[derive(Default)]
pub struct Session {
    pub conn: Connection,
    pub sdo: SdoForm,
    pub pdo: PdoForm,
    pub nmt: NmtForm,
    pub trace_filter: FilterForm,
    pub trace_paused: bool,
    /// Filter for the next trace log.
    pub log_filter: FilterForm,
    /// COB-IDs received or sent since the trace was last cleared, for the filter window.
    pub seen_ids: BTreeSet<u16>,
    /// Running trace log; it keeps going through pause, disconnect and workspace changes.
    pub trace_log: Option<TraceLog>,
    /// Index into `PDO_PRESETS`, None = custom COB-ID.
    pub pdo_preset: Option<usize>,
    /// Next sequence step for the PDO form's pattern.
    pub step: StepForm,
    /// The forms as they were before a job was loaded into them for editing (see `edit_sdo_job`).
    edit_backup: Option<(SdoForm, PdoForm, Option<usize>)>,
    pub sdo_jobs: Vec<SdoJob>,
    pub pdo_jobs: Vec<PdoJob>,
    /// Newest first, at most `LOG_LIMIT`.
    pub sdo_log: VecDeque<LogEntry>,
    /// Oldest first, at most `TRACE_LIMIT`.
    pub trace: VecDeque<Frame>,
    /// Received PDOs by COB-ID.
    pub pdos: BTreeMap<u16, RxPdo>,
    /// Nodes seen on the bus, by node-ID.
    pub nodes: BTreeMap<u8, NodeInfo>,
    pub rx_count: u64,
    pub tx_count: u64,
    /// A one-shot SDO transfer from the form is queued or running.
    pub sdo_busy: bool,
    pub sync_on: bool,
    /// Selected (index, sub-index) in our dictionary (slave mode).
    pub od_selected: Option<(u16, u8)>,
    /// Value text of the selected entry, as edited.
    pub od_value: String,
    /// Problems found while polling (a cyclic send failed...), for the UI to show and clear.
    pub messages: Vec<String>,
    next_id: u64,
    link: Option<Link>,
}

const NOT_CONNECTED: &str = "Not connected";
const SDO_WORKER_STOPPED: &str = "SDO worker stopped, reconnect";

impl Session {
    /// Defaults, with the RPDO1 preset selected.
    pub fn new() -> Self {
        let mut s = Self {
            pdo_preset: Some(0),
            ..Default::default()
        };
        s.update_pdo_cob();
        s
    }

    /// A bus is open.
    pub fn is_connected(&self) -> bool {
        self.link.is_some()
    }

    /// Slave mode is selected (connected or not).
    pub fn is_slave(&self) -> bool {
        self.conn.mode == Mode::Slave
    }

    /// Our own node, while connected in slave mode.
    pub fn slave(&self) -> Option<&EmulatedNode> {
        self.link.as_ref()?.slave.as_ref()
    }

    /// The emulated node next to the master, if enabled and connected.
    pub fn emulator(&self) -> Option<&EmulatedNode> {
        self.link.as_ref()?.emulator.as_ref()
    }

    // ------------------------------------------------------------ connection

    /// Opens the bus from `conn` and starts the SDO worker / emulated nodes. No-op if connected.
    pub fn connect(&mut self) -> Result<(), String> {
        if self.link.is_some() {
            return Ok(());
        }
        let c = self.conn.clone();
        let (iface, channel_name) = (c.iface.trim(), c.channel.trim());
        let open = || CanBus::open(iface, channel_name, c.bitrate);
        let link = (|| -> Result<Link, String> {
            let bus = open()?;
            let (results_tx, results) = channel();
            let (ticker, ticks) = Ticker::start(bus.clone());
            let mut link = Link {
                bus: bus.clone(),
                rx: bus.subscribe(),
                sdo: None,
                requests: None,
                results,
                slave: None,
                emulator: None,
                ticker,
                ticks,
            };
            if c.mode == Mode::Slave {
                link.slave = Some(EmulatedNode::start(bus, c.slave_node)?);
                return Ok(link);
            }
            let sdo = Arc::new(SdoClient::new(bus, Duration::from_millis(self.sdo.timeout_ms)));
            let (requests, queue) = channel::<Request>();
            let worker_sdo = sdo.clone();
            // One worker runs every SDO transfer in order (the SDO channel is serial anyway).
            std::thread::spawn(move || {
                for req in queue {
                    if worker_sdo.is_cancelled() {
                        break;
                    }
                    let (ok, text, raw) = transfer(&worker_sdo, &req);
                    if let Some(busy) = &req.busy {
                        busy.store(false, Ordering::Relaxed);
                    }
                    if results_tx
                        .send(Done {
                            req,
                            ok,
                            text,
                            raw,
                            ts: now(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            link.sdo = Some(sdo);
            link.requests = Some(requests);
            if c.emulator {
                link.emulator = Some(EmulatedNode::start(open()?, c.emu_node)?);
            }
            Ok(link)
        })()
        .map_err(|e| format!("Could not open {iface}:{channel_name}: {e}"))?;
        self.link = Some(link);
        Ok(())
    }

    /// Stops cyclic jobs, cancels any SDO transfer in flight and closes the bus.
    pub fn disconnect(&mut self) {
        for j in &mut self.sdo_jobs {
            j.active = false;
        }
        for j in &mut self.pdo_jobs {
            j.active = false;
        }
        self.sync_on = false;
        self.sdo_busy = false;
        self.od_selected = None;
        self.link = None;
    }

    fn bus(&self) -> Result<Arc<CanBus>, String> {
        self.link
            .as_ref()
            .map(|l| l.bus.clone())
            .ok_or_else(|| NOT_CONNECTED.to_string())
    }

    /// Sends one frame.
    pub fn send(&self, cob: u16, data: &[u8]) -> Result<(), String> {
        self.bus()?
            .send(cob, data, false)
            .map_err(|e| format!("Send failed: {e}"))
    }

    // ------------------------------------------------------------ SDO

    /// Sets the form timeout and applies it to the running client.
    pub fn set_sdo_timeout(&mut self, ms: u64) {
        self.sdo.timeout_ms = ms;
        if let Some(sdo) = self.link.as_ref().and_then(|l| l.sdo.as_ref()) {
            sdo.set_timeout(Duration::from_millis(ms));
        }
    }

    /// Fills the form with `COMMON_OBJECTS[i]`.
    pub fn pick_common(&mut self, i: usize) {
        let (_, index, sub, dtype) = COMMON_OBJECTS[i];
        self.sdo.index = format!("0x{index:04X}");
        self.sdo.sub = format!("0x{sub:02X}");
        self.sdo.dtype = dtype;
    }

    /// Copies the object of an SDO log row back into the form.
    pub fn recall_log(&mut self, i: usize) {
        if let Some(e) = self.sdo_log.get(i) {
            self.sdo.index = format!("0x{:04X}", e.index);
            self.sdo.sub = format!("0x{:02X}", e.sub);
            self.sdo.dtype = e.dtype;
        }
    }

    fn sdo_request(&self, op: Op) -> Result<Request, String> {
        let (index, sub) = (parse_int(&self.sdo.index)?, parse_int(&self.sdo.sub)?);
        let (Ok(index), Ok(sub)) = (u16::try_from(index), u8::try_from(sub)) else {
            return Err("Index must be 0..0xFFFF and sub-index 0..0xFF".into());
        };
        let payload = if op == Op::Write {
            encode_value(self.sdo.dtype, &self.sdo.value)?
        } else {
            Vec::new()
        };
        Ok(Request {
            job: None,
            op,
            node: self.sdo.node,
            index,
            sub,
            dtype: self.sdo.dtype,
            payload,
            busy: None,
        })
    }

    /// One read or write with the values in the form.
    pub fn sdo_transfer(&mut self, op: Op) -> Result<(), String> {
        let requests = self
            .link
            .as_ref()
            .and_then(|l| l.requests.clone())
            .ok_or(NOT_CONNECTED)?;
        let req = self.sdo_request(op)?;
        requests.send(req).map_err(|_| SDO_WORKER_STOPPED)?;
        self.sdo_busy = true;
        Ok(())
    }

    /// Adds a cyclic job from the form, active if connected.
    pub fn add_sdo_job(&mut self, op: Op) -> Result<(), String> {
        let r = self.sdo_request(op)?;
        self.push_sdo_job(op, r.node, r.index, r.sub, r.dtype, r.payload, self.sdo.period_ms);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn push_sdo_job(
        &mut self,
        op: Op,
        node: u8,
        index: u16,
        sub: u8,
        dtype: DataType,
        payload: Vec<u8>,
        period_ms: u64,
    ) {
        let (id, period_ms) = self.new_job(period_ms);
        self.sdo_jobs.push(SdoJob {
            id,
            op,
            node,
            index,
            sub,
            dtype,
            payload,
            period_ms,
            active: self.is_connected(),
            count: 0,
            updated: None,
            result: String::new(),
            ok: true,
            samples: VecDeque::new(),
        });
        self.retime(Key::Sdo(id));
    }

    /// Loads cyclic SDO `id` into the form for editing (the form is restored by `end_job_edit`); its op, or
    /// None if it's gone.
    pub fn edit_sdo_job(&mut self, id: u64) -> Option<Op> {
        let j = self.sdo_jobs.iter().find(|j| j.id == id)?;
        let form = SdoForm {
            node: j.node,
            index: format!("0x{:04X}", j.index),
            sub: format!("0x{:02X}", j.sub),
            dtype: j.dtype,
            value: if j.op == Op::Write {
                value_text(j.dtype, &j.payload)
            } else {
                String::new()
            },
            period_ms: j.period_ms,
            ..self.sdo.clone()
        };
        let op = j.op;
        self.backup_forms();
        self.sdo = form;
        Some(op)
    }

    /// Loads cyclic PDO `id` into the form for editing (the form is restored by `end_job_edit`); false if
    /// it's gone. Picks the preset the COB-ID belongs to, if any.
    pub fn edit_pdo_job(&mut self, id: u64) -> bool {
        let Some((cob, data, period_ms, pattern)) =
            (self.pdo_jobs.iter().find(|j| j.id == id)).map(|j| (j.cob, hex(&j.data), j.period_ms, j.pattern.clone()))
        else {
            return false;
        };
        self.backup_forms();
        let slave = self.is_slave().then_some(self.conn.slave_node as u16);
        self.pdo_preset = PDO_PRESETS.iter().position(|&(_, base)| {
            let node = cob.wrapping_sub(base);
            (1..=127).contains(&node) && slave.is_none_or(|n| n == node)
        });
        if let (Some(p), None) = (self.pdo_preset, slave) {
            self.pdo.node = (cob - PDO_PRESETS[p].1) as u8;
        }
        self.pdo = PdoForm {
            cob: format!("0x{cob:03X}"),
            data,
            period_ms,
            pattern,
            ..self.pdo.clone()
        };
        true
    }

    fn backup_forms(&mut self) {
        if self.edit_backup.is_none() {
            self.edit_backup = Some((self.sdo.clone(), self.pdo.clone(), self.pdo_preset));
        }
    }

    /// A job is loaded into the form for editing.
    pub fn is_editing_job(&self) -> bool {
        self.edit_backup.is_some()
    }

    /// Puts back the forms saved when editing started.
    pub fn end_job_edit(&mut self) {
        if let Some((sdo, pdo, preset)) = self.edit_backup.take() {
            (self.sdo, self.pdo, self.pdo_preset) = (sdo, pdo, preset);
        }
    }

    /// Clears the cyclic-job form (SDO, PDO, pattern/sequence) so opening "+"
    /// for a new job starts from empty inputs instead of the last creation.
    pub fn clear_job_form(&mut self) {
        self.sdo = SdoForm::default();
        self.pdo = PdoForm::default();
        self.step = StepForm::default();
        self.pdo_preset = None;
    }

    /// Replaces cyclic SDO `id` with the form; it keeps its place, id and on/off state, and starts counting
    /// and plotting again.
    pub fn replace_sdo_job(&mut self, id: u64, op: Op) -> Result<(), String> {
        let at = (self.sdo_jobs.iter().position(|j| j.id == id)).ok_or("This cyclic SDO was removed")?;
        self.add_sdo_job(op)?;
        let new = self.sdo_jobs.pop().expect("just added");
        let (active, new_id) = (self.sdo_jobs[at].active, new.id);
        self.sdo_jobs[at] = SdoJob { id, active, ..new };
        self.retime(Key::Sdo(new_id));
        self.retime(Key::Sdo(id));
        Ok(())
    }

    /// Replaces cyclic PDO `id` with the form (data and pattern), like `replace_sdo_job`.
    pub fn replace_pdo_job(&mut self, id: u64) -> Result<(), String> {
        let at = (self.pdo_jobs.iter().position(|j| j.id == id)).ok_or("This cyclic PDO was removed")?;
        self.add_pdo_job()?;
        let new = self.pdo_jobs.pop().expect("just added");
        let (active, new_id) = (self.pdo_jobs[at].active, new.id);
        self.pdo_jobs[at] = PdoJob { id, active, ..new };
        self.retime(Key::Pdo(new_id));
        self.retime(Key::Pdo(id));
        Ok(())
    }

    /// Id and period (at least 1 ms) of a new cyclic job.
    fn new_job(&mut self, period_ms: u64) -> (u64, u64) {
        self.next_id += 1;
        (self.next_id, period_ms.max(1))
    }

    /// (Re)starts the timer of a cyclic job or SYNC, first due one period from now, or stops it if the job is
    /// gone or off.
    fn retime(&self, key: Key) {
        let Some(link) = &self.link else { return };
        let job = match key {
            Key::Pdo(id) => (self.pdo_jobs.iter().find(|j| j.id == id && j.active)).map(|j| {
                let job = Job::Pdo {
                    cob: j.cob,
                    data: j.data.clone(),
                    pattern: j.pattern.clone(),
                    count: j.count,
                };
                (j.period_ms, job)
            }),
            Key::Sdo(id) => (self.sdo_jobs.iter().find(|j| j.id == id && j.active))
                .zip(link.requests.clone())
                .map(|(j, requests)| {
                    let req = Request {
                        job: Some(j.id),
                        op: j.op,
                        node: j.node,
                        index: j.index,
                        sub: j.sub,
                        dtype: j.dtype,
                        payload: j.payload.clone(),
                        busy: None,
                    };
                    (j.period_ms, Job::Sdo { req, requests })
                }),
            Key::Sync => self.sync_on.then_some((self.nmt.sync_period_ms, Job::Sync)),
        };
        match job {
            Some((period_ms, job)) => link.ticker.start_job(key, period_ms, job),
            None => link.ticker.stop(key),
        }
    }

    /// Starts or stops a job; `id` 0 = every job.
    pub fn set_sdo_job(&mut self, id: u64, on: bool) -> Result<(), String> {
        start_stop!(self, sdo_jobs, Key::Sdo, id, on)
    }

    /// Removes a job; a transfer in flight for it is discarded.
    pub fn remove_sdo_job(&mut self, id: u64) {
        self.sdo_jobs.retain(|j| j.id != id);
        self.retime(Key::Sdo(id));
    }

    /// Clears a job's plot samples.
    pub fn clear_samples(&mut self, id: u64) {
        if let Some(j) = self.sdo_jobs.iter_mut().find(|j| j.id == id) {
            j.samples.clear();
        }
    }

    /// Clears the plot history of a received PDO (keeps its last data and count).
    pub fn clear_pdo_history(&mut self, cob: u16) {
        if let Some(p) = self.pdos.get_mut(&cob) {
            p.history.clear();
        }
    }

    // ------------------------------------------------------------ PDO

    /// Recomputes the COB-ID of the selected preset: for our own node in slave mode, else the PDO node.
    pub fn update_pdo_cob(&mut self) {
        if let Some(p) = self.pdo_preset {
            let node = if self.is_slave() {
                self.conn.slave_node
            } else {
                self.pdo.node
            };
            self.pdo.cob = format!("0x{:03X}", PDO_PRESETS[p].1 + node as u16);
        }
    }

    fn pdo_frame(&self) -> Result<(u16, Vec<u8>), String> {
        let cob = parse_int(&self.pdo.cob)?;
        let data = parse_hex_bytes(&self.pdo.data)?;
        match u16::try_from(cob) {
            Ok(cob) if cob <= 0x7FF && data.len() <= 8 => Ok((cob, data)),
            _ => Err("COB-ID must be 0x000..0x7FF and data at most 8 bytes".into()),
        }
    }

    /// Sends the PDO form once.
    pub fn send_pdo(&mut self) -> Result<(), String> {
        let (cob, data) = self.pdo_frame()?;
        self.send(cob, &data)
    }

    /// Adds a cyclic PDO from the form (data and pattern), active if connected.
    pub fn add_pdo_job(&mut self) -> Result<(), String> {
        let (cob, data) = self.pdo_frame()?;
        self.push_pdo_job(cob, data, self.pdo.period_ms, self.pdo.pattern.clone())
    }

    /// Adds `step` to the form's sequence, after the steps at the same time or earlier.
    pub fn add_seq_step(&mut self) -> Result<(), String> {
        let StepForm { at_ms, byte, ref data } = self.step;
        let data = parse_hex_bytes(data)?;
        if data.is_empty() || byte + data.len() > 8 {
            return Err(format!("Value must be 1 to {} bytes from byte {byte}", 8 - byte.min(7)));
        }
        let seq = &mut self.pdo.pattern.sequence;
        let at = seq.iter().position(|s| s.at_ms > at_ms).unwrap_or(seq.len());
        seq.insert(at, SeqStep { at_ms, byte, data });
        Ok(())
    }

    /// Removes step `i` of the form's sequence.
    pub fn remove_seq_step(&mut self, i: usize) {
        if i < self.pdo.pattern.sequence.len() {
            self.pdo.pattern.sequence.remove(i);
        }
    }

    fn push_pdo_job(&mut self, cob: u16, data: Vec<u8>, period_ms: u64, pattern: PdoPattern) -> Result<(), String> {
        pattern.frame(&data, 0)?;
        let (id, period_ms) = self.new_job(period_ms);
        self.pdo_jobs.push(PdoJob {
            id,
            cob,
            data,
            period_ms,
            pattern,
            active: self.is_connected(),
            count: 0,
            history: VecDeque::new(),
        });
        self.retime(Key::Pdo(id));
        Ok(())
    }

    /// Clears the plot history of a cyclic PDO.
    pub fn clear_pdo_job_history(&mut self, id: u64) {
        if let Some(j) = self.pdo_jobs.iter_mut().find(|j| j.id == id) {
            j.history.clear();
        }
    }

    /// Starts or stops a cyclic PDO; `id` 0 = every job.
    pub fn set_pdo_job(&mut self, id: u64, on: bool) -> Result<(), String> {
        start_stop!(self, pdo_jobs, Key::Pdo, id, on)
    }

    /// Removes a cyclic PDO.
    pub fn remove_pdo_job(&mut self, id: u64) {
        self.pdo_jobs.retain(|j| j.id != id);
        self.retime(Key::Pdo(id));
    }

    /// Forgets received PDOs.
    pub fn clear_pdos(&mut self) {
        self.pdos.clear();
    }

    // ------------------------------------------------------------ NMT / SYNC

    /// Sends an NMT command to the form node, or to all.
    pub fn send_nmt(&mut self, cmd: u8) -> Result<(), String> {
        let (cob, data) = nmt_frame(cmd, if self.nmt.all { 0 } else { self.nmt.node });
        self.send(cob, &data)
    }

    /// Sends one SYNC.
    pub fn send_sync(&self) -> Result<(), String> {
        self.send(SYNC, &[])
    }

    /// Starts or stops cyclic SYNC with the form period.
    pub fn set_sync(&mut self, on: bool) -> Result<(), String> {
        if on && !self.is_connected() {
            return Err(NOT_CONNECTED.into());
        }
        self.sync_on = on;
        self.retime(Key::Sync);
        Ok(())
    }

    // ------------------------------------------------------------ slave object dictionary

    /// NMT state and dictionary of our node, in slave mode.
    pub fn od(&self) -> Option<(u8, Od)> {
        self.slave().map(|s| s.snapshot())
    }

    /// Selects an entry of our dictionary and puts its value in `od_value`.
    pub fn od_select(&mut self, key: (u16, u8)) {
        let Some((_, od)) = self.od() else { return };
        let Some(entry) = od.get(&key) else { return };
        let text = od_text(entry.dtype, &entry.value);
        // unsigned values show as "4660 (0x1234)": keep just the number so it can be re-entered
        self.od_value = match entry.dtype {
            DataType::U8 | DataType::U16 | DataType::U32 | DataType::U64 => text.split(" (").next().unwrap().into(),
            _ => text,
        };
        self.od_selected = Some(key);
    }

    /// Writes `od_value` into the selected entry.
    pub fn od_set(&mut self) -> Result<(), String> {
        let (Some(key), Some((_, od))) = (self.od_selected, self.od()) else {
            return Err("Select an entry first".into());
        };
        let entry = od.get(&key).ok_or("Select an entry first")?;
        let value = encode_value(entry.dtype, &self.od_value)?;
        self.slave().ok_or(NOT_CONNECTED)?.set_value(key.0, key.1, value)
    }

    // ------------------------------------------------------------ trace

    /// Indexes into `trace` of the frames that pass `trace_filter`, Err if it doesn't parse.
    pub fn trace_rows(&self) -> Result<Vec<usize>, String> {
        let filter = self.trace_filter.compile()?;
        Ok((self.trace.iter().enumerate())
            .filter(|(_, f)| filter.matches(f))
            .map(|(i, _)| i)
            .collect())
    }

    /// Empties the trace and the list of seen IDs.
    pub fn clear_trace(&mut self) {
        self.trace.clear();
        self.seen_ids.clear();
    }

    /// The IDs the filter window lists for `form`, by node: those seen plus those the form names.
    pub fn filter_ids(&self, form: &FilterForm) -> Vec<(Option<u8>, Vec<u16>)> {
        id_groups(self.seen_ids.union(&form.except).copied())
    }

    /// Starts writing the frames that pass `log_filter` to `path` (replacing the file), one line each,
    /// until `stop_trace_log`. Replaces a running log.
    // shortcut: one file, no size limit or rotation; roll over by size or day if logs get too big.
    pub fn start_trace_log(&mut self, path: PathBuf) -> Result<(), String> {
        let filter = self.log_filter.compile()?;
        self.stop_trace_log();
        let mut out = BufWriter::new(File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        let header = format!(
            "# CANopen trace started {}, filter: {}\n# time  dir  COB-ID  type  DLC  data\n",
            date_time(now()),
            self.log_filter.summary()
        );
        (out.write_all(header.as_bytes()).and_then(|()| out.flush()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.trace_log = Some(TraceLog {
            path,
            filter,
            out,
            frames: 0,
        });
        Ok(())
    }

    /// Stops the trace log, if one is running, and closes its file.
    pub fn stop_trace_log(&mut self) {
        if let Some(mut log) = self.trace_log.take() {
            let _ = log.out.flush();
        }
    }

    /// Writes `line` + newline to the trace log (flushed if `flush`); on error stops it with a message.
    fn log_write(&mut self, line: Option<&str>, flush: bool) {
        let Some(log) = &mut self.trace_log else { return };
        let mut r = line.map_or(Ok(()), |l| writeln!(log.out, "{l}"));
        if flush && r.is_ok() {
            r = log.out.flush();
        }
        if let Err(e) = r {
            self.messages.push(format!("Trace log stopped: {e}"));
            self.trace_log = None;
        }
    }

    // ------------------------------------------------------------ polling

    /// Handles received frames and finished transfers and runs due cyclic jobs. True if anything changed.
    pub fn poll(&mut self) -> bool {
        let Some(link) = &self.link else { return false };
        let results: Vec<Done> = link.results.try_iter().collect();
        let frames: Vec<Frame> = link.rx.try_iter().collect();
        let ticks: Vec<Event> = link.ticks.try_iter().collect();
        let bus_error = link.bus.take_error().map(|e| format!("Bus error: {e}"));
        let emu_error =
            (link.emulator.as_ref().and_then(|e| e.take_error())).map(|e| format!("Emulator bus error: {e}"));
        let errors: Vec<String> = bus_error.into_iter().chain(emu_error).collect();
        let changed = !results.is_empty() || !frames.is_empty() || !errors.is_empty() || !ticks.is_empty();
        for e in &errors {
            self.log_write(Some(&format!("# {} {e}", date_time(now()))), false);
        }
        self.messages.extend(errors);
        for done in results {
            self.on_done(done);
        }
        for f in frames {
            self.on_frame(f);
        }
        if changed {
            self.log_write(None, true); // a crash or power cut loses at most this poll's lines
        }
        for t in ticks {
            self.on_tick(t);
        }
        changed
    }

    /// A report from the ticker thread: a cyclic PDO went out, or a job stopped on an error.
    fn on_tick(&mut self, t: Event) {
        match t {
            Event::Sent(id, ts, data) => {
                // `active`: skip frames sent before a stop or edit that got here after it
                if let Some(j) = self.pdo_jobs.iter_mut().find(|j| j.id == id && j.active) {
                    j.count += 1;
                    j.history.push_back((ts, data));
                    if j.history.len() > PLOT_HISTORY {
                        j.history.pop_front();
                    }
                }
            }
            Event::Stopped(Key::Pdo(id), e) => {
                if let Some(j) = self.pdo_jobs.iter_mut().find(|j| j.id == id) {
                    j.active = false;
                    self.messages.push(format!("PDO 0x{:03X} stopped: {e}", j.cob));
                }
            }
            Event::Stopped(Key::Sdo(id), e) => {
                if let Some(j) = self.sdo_jobs.iter_mut().find(|j| j.id == id) {
                    j.active = false;
                    self.messages
                        .push(format!("SDO {:04X}:{:02X} stopped: {e}", j.index, j.sub));
                }
            }
            Event::Stopped(Key::Sync, e) => {
                self.sync_on = false;
                self.messages.push(format!("SYNC stopped: {e}"));
            }
        }
    }

    fn on_done(&mut self, d: Done) {
        let Some(id) = d.req.job else {
            self.sdo_busy = false;
            let r = d.req;
            self.sdo_log.push_front(LogEntry {
                ts: d.ts,
                node: r.node,
                op: r.op,
                index: r.index,
                sub: r.sub,
                dtype: r.dtype,
                result: d.text,
                ok: d.ok,
            });
            self.sdo_log.truncate(LOG_LIMIT);
            return;
        };
        let Some(j) = self.sdo_jobs.iter_mut().find(|j| j.id == id) else {
            return;
        }; // removed while in flight
        j.count += 1;
        j.updated = Some(d.ts);
        j.result = d.text;
        j.ok = d.ok;
        if let Some(v) = d.raw.as_deref().and_then(|raw| decode_numeric(j.dtype, raw)) {
            j.samples.push_back((d.ts, v));
            if j.samples.len() > PLOT_HISTORY {
                j.samples.pop_front();
            }
        }
    }

    fn on_frame(&mut self, f: Frame) {
        if f.rx {
            self.rx_count += 1;
        } else {
            self.tx_count += 1;
        }
        let cob = f.cob_id;
        if f.rx && is_pdo(cob) {
            let pdo = self.pdos.entry(cob).or_insert(RxPdo {
                data: Vec::new(),
                count: 0,
                period_ms: None,
                last: f.ts,
                history: VecDeque::new(),
            });
            pdo.period_ms = (pdo.count > 0).then_some((f.ts - pdo.last) * 1000.0);
            pdo.count += 1;
            pdo.last = f.ts;
            pdo.data = f.data.clone();
            pdo.history.push_back((f.ts, f.data.clone()));
            if pdo.history.len() > PLOT_HISTORY {
                pdo.history.pop_front();
            }
        } else if f.rx && cob > HEARTBEAT && cob <= HEARTBEAT + 127 && !f.data.is_empty() {
            let node = self.nodes.entry((cob - HEARTBEAT) as u8).or_default();
            node.state = Some(f.data[0]);
            node.heartbeat = Some(f.ts);
        } else if f.rx && cob > EMCY && cob <= EMCY + 127 && f.data.len() >= 3 {
            let code = u16::from_le_bytes([f.data[0], f.data[1]]);
            self.nodes.entry((cob - EMCY) as u8).or_default().emcy = Some((f.ts, code, f.data[2]));
        }
        self.seen_ids.insert(f.cob_id);
        if let Some(log) = &mut self.trace_log
            && log.filter.matches(&f)
        {
            log.frames += 1;
            self.log_write(Some(&log_line(&f)), false);
        }
        if !self.trace_paused {
            self.trace.push_back(f);
            if self.trace.len() > TRACE_LIMIT {
                self.trace.pop_front();
            }
        }
    }

    // ------------------------------------------------------------ workspace

    /// The current state as a workspace file.
    pub fn workspace(&self) -> Workspace {
        Workspace {
            version: 1,
            connection: self.conn.clone(),
            sdo: self.sdo.clone(),
            sdo_cyclic: self
                .sdo_jobs
                .iter()
                .map(|j| SdoJobFile {
                    op: j.op,
                    node: j.node,
                    index: j.index,
                    sub: j.sub,
                    dtype: j.dtype,
                    payload_hex: plain_hex(&j.payload),
                    period_ms: j.period_ms,
                })
                .collect(),
            pdo: self.pdo.clone(),
            pdo_cyclic: self
                .pdo_jobs
                .iter()
                .map(|j| PdoJobFile {
                    cob: j.cob,
                    data_hex: plain_hex(&j.data),
                    period_ms: j.period_ms,
                    pattern: j.pattern.clone(),
                })
                .collect(),
            nmt: self.nmt.clone(),
            trace_filter: self.trace_filter.clone(),
            log_filter: self.log_filter.clone(),
        }
    }

    /// Disconnects and loads a workspace; cyclic jobs start inactive.
    pub fn apply_workspace(&mut self, ws: Workspace) -> Result<(), String> {
        self.disconnect();
        let clamp = |n: u8| n.clamp(1, 127);
        self.conn = ws.connection;
        self.conn.slave_node = clamp(self.conn.slave_node);
        self.conn.emu_node = clamp(self.conn.emu_node);
        self.sdo = ws.sdo;
        self.sdo.node = clamp(self.sdo.node);
        self.pdo = ws.pdo;
        self.pdo.node = clamp(self.pdo.node);
        self.nmt = ws.nmt;
        self.nmt.node = clamp(self.nmt.node);
        self.trace_filter = ws.trace_filter;
        self.log_filter = ws.log_filter;
        self.pdo_preset = None; // keep the COB-ID from the file
        self.sdo_jobs.clear();
        for j in ws.sdo_cyclic {
            let payload = parse_hex_bytes(&j.payload_hex)?;
            self.push_sdo_job(j.op, clamp(j.node), j.index, j.sub, j.dtype, payload, j.period_ms);
        }
        self.pdo_jobs.clear();
        for j in ws.pdo_cyclic {
            if j.cob > 0x7FF {
                return Err(format!("Invalid COB-ID 0x{:X}", j.cob));
            }
            self.push_pdo_job(j.cob, parse_hex_bytes(&j.data_hex)?, j.period_ms, j.pattern)?;
        }
        Ok(())
    }

    /// Parses and applies a workspace file.
    pub fn load_json(&mut self, json: &str) -> Result<(), String> {
        let ws: Workspace = serde_json::from_str(json).map_err(|e| e.to_string())?;
        self.apply_workspace(ws)
    }

    /// The workspace as pretty JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(&self.workspace()).unwrap()
    }

    /// Clears jobs, logs and forms; keeps the connection setup and the node-IDs.
    pub fn new_workspace(&mut self) {
        self.disconnect();
        let nodes = (self.sdo.node, self.pdo.node, self.nmt.node);
        *self = Self {
            conn: std::mem::take(&mut self.conn),
            trace_log: self.trace_log.take(),
            ..Self::new()
        };
        (self.sdo.node, self.pdo.node, self.nmt.node) = nodes;
        self.update_pdo_cob();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_jobs() {
        // A cyclic SDO write loads back into the form, is replaced in place, and the form comes back
        let mut s = Session::new();
        s.sdo.index = "0x2001".into();
        s.sdo.dtype = DataType::U16;
        s.sdo.value = "1234".into();
        s.sdo.period_ms = 50;
        s.add_sdo_job(Op::Write).unwrap();
        s.sdo = SdoForm::default();
        let page = s.sdo.clone();
        let id = s.sdo_jobs[0].id;
        assert_eq!(s.edit_sdo_job(id), Some(Op::Write));
        assert!(s.is_editing_job());
        assert_eq!(
            (s.sdo.index.as_str(), s.sdo.dtype, s.sdo.value.as_str(), s.sdo.period_ms),
            ("0x2001", DataType::U16, "1234", 50)
        );
        s.sdo.sub = "0x01".into();
        s.sdo.period_ms = 70;
        s.sdo_jobs[0].count = 9;
        s.replace_sdo_job(id, Op::Read).unwrap();
        let j = &s.sdo_jobs[0];
        assert_eq!(
            (s.sdo_jobs.len(), j.id, j.sub, j.op, j.period_ms, j.count),
            (1, id, 1, Op::Read, 70, 0)
        );
        s.end_job_edit();
        assert!(!s.is_editing_job() && s.sdo == page);
        assert!(s.replace_sdo_job(999, Op::Read).is_err() && s.sdo_jobs.len() == 1);
        assert_eq!(s.edit_sdo_job(999), None);
        assert!(!s.is_editing_job());
        for (dtype, value) in [
            (DataType::F32, "0.1"),
            (DataType::F64, "-1.234567891"),
            (DataType::Str, "a b"),
        ] {
            let payload = encode_value(dtype, value).unwrap();
            assert_eq!(value_text(dtype, &payload), value);
        }

        // Cyclic PDOs: the preset is found from the COB-ID, else Custom
        s.pdo_preset = None;
        s.pdo.cob = "0x305".into();
        s.pdo.data = "01 02".into();
        s.pdo.pattern.wave = Wave::Square;
        s.add_pdo_job().unwrap();
        s.pdo.cob = "0x7FF".into();
        s.add_pdo_job().unwrap();
        s.pdo_jobs[0].active = true;
        let page = (s.pdo.clone(), s.pdo_preset);
        let id = s.pdo_jobs[0].id;
        assert!(s.edit_pdo_job(id));
        assert_eq!((s.pdo_preset, s.pdo.node, s.pdo.cob.as_str()), (Some(1), 5, "0x305"));
        assert_eq!((s.pdo.data.as_str(), s.pdo.pattern.wave), ("01 02", Wave::Square));
        s.pdo.data = "03".into();
        s.replace_pdo_job(id).unwrap();
        let j = &s.pdo_jobs[0];
        assert_eq!(
            (j.id, j.cob, j.data.as_slice(), j.active),
            (id, 0x305, &[3u8][..], true)
        );
        s.end_job_edit();
        assert_eq!((s.pdo.clone(), s.pdo_preset), page);
        assert!(s.edit_pdo_job(s.pdo_jobs[1].id));
        assert_eq!(s.pdo_preset, None);
        assert!(s.replace_pdo_job(999).is_err() && s.pdo_jobs.len() == 2);
    }

    #[test]
    fn dead_sdo_worker_is_reported() {
        let mut s = Session::new();
        s.conn.channel = "session-dead-worker".into();
        s.conn.emulator = false;
        s.connect().unwrap();
        s.link.as_mut().unwrap().requests = Some(channel().0); // worker gone: its queue is closed
        assert_eq!(s.sdo_transfer(Op::Read), Err(SDO_WORKER_STOPPED.into()));
        assert!(!s.sdo_busy);

        s.sdo.period_ms = 1;
        s.add_sdo_job(Op::Read).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert!(s.poll());
        assert!(!s.sdo_jobs[0].active);
        assert_eq!(s.messages, [format!("SDO 1008:00 stopped: {SDO_WORKER_STOPPED}")]);
    }

    #[test]
    fn start_and_stop_jobs() {
        let mut s = Session::new();
        s.add_pdo_job().unwrap();
        s.add_pdo_job().unwrap();
        s.add_sdo_job(Op::Read).unwrap();
        let (a, b) = (s.pdo_jobs[0].id, s.pdo_jobs[1].id);
        assert!(s.sdo_jobs[0].id > b && s.pdo_jobs.iter().all(|j| !j.active)); // not connected: added stopped
        assert_eq!(s.set_pdo_job(a, true), Err(NOT_CONNECTED.into()));
        s.conn.channel = "session-jobs".into();
        s.conn.emulator = false;
        s.connect().unwrap();
        s.set_pdo_job(b, true).unwrap();
        assert_eq!(s.pdo_jobs.iter().map(|j| j.active).collect::<Vec<_>>(), [false, true]);
        s.set_pdo_job(0, true).unwrap();
        s.set_sdo_job(0, true).unwrap();
        assert!(s.pdo_jobs.iter().all(|j| j.active) && s.sdo_jobs[0].active);
        s.set_pdo_job(a, false).unwrap(); // stopping works by id too and needs no connection check
        assert_eq!(s.pdo_jobs.iter().map(|j| j.active).collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn cyclic_jobs_keep_time_without_poll() {
        // The UI thread can stall (macOS blocks it while a window is dragged): jobs run on their own thread
        let mut s = Session::new();
        s.conn.channel = "session-ticker".into();
        s.conn.emulator = false;
        s.connect().unwrap();
        s.pdo.period_ms = 2;
        s.add_pdo_job().unwrap();
        s.nmt.sync_period_ms = 2;
        s.set_sync(true).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(s.poll());
        let syncs = s.trace.iter().filter(|f| f.cob_id == SYNC).count();
        let (count, plotted) = (s.pdo_jobs[0].count, s.pdo_jobs[0].history.len());
        assert!(
            count >= 50 && plotted as u64 == count && syncs >= 50,
            "{count} PDOs, {syncs} SYNCs"
        );
        // Stopped jobs send nothing more
        s.set_pdo_job(0, false).unwrap();
        s.set_sync(false).unwrap();
        s.poll();
        std::thread::sleep(Duration::from_millis(20));
        s.poll();
        let tx = s.tx_count;
        std::thread::sleep(Duration::from_millis(20));
        s.poll();
        assert_eq!(s.tx_count, tx);
    }

    #[test]
    fn pdo_plot_points_and_clear() {
        let history: VecDeque<_> = [
            (1.0, vec![0x34, 0x12, 0xFF]),
            (2.0, vec![0x01]),
            (3.0, vec![0xFF, 0xFF, 0]),
        ]
        .into();
        let (points, info) = pdo_points(&history, 0, 2, FieldKind::Unsigned, false).unwrap();
        assert_eq!(points, [(1.0, 4660.0), (3.0, 65535.0)]); // the 1-byte frame is skipped
        assert_eq!(info, "[FF FF 00]   bytes 0..1 = [FF FF]   65535");
        let (points, _) = pdo_points(&history, 0, 2, FieldKind::Signed, true).unwrap();
        assert_eq!(points, [(1.0, 13330.0), (3.0, -1.0)]);
        let short: VecDeque<_> = [(1.0, vec![0x01])].into();
        assert_eq!(
            pdo_points(&short, 1, 2, FieldKind::Unsigned, false).unwrap().1,
            "[01]   bytes 1..2 = []   frame too short"
        );
        assert!(pdo_points(&history, 0, 2, FieldKind::Float, false).is_err());
        assert_eq!(
            pdo_points(&VecDeque::new(), 0, 2, FieldKind::Float, false),
            Ok((vec![], String::new()))
        );

        let mut s = Session::new();
        let pdo = RxPdo {
            data: vec![1],
            count: 1,
            period_ms: None,
            last: 1.0,
            history,
        };
        s.pdos.insert(0x181, pdo);
        s.clear_pdo_history(0x181);
        s.clear_pdo_history(0x182); // unknown: ignored
        assert!(s.pdos[&0x181].history.is_empty() && s.pdos[&0x181].count == 1);
    }

    #[test]
    fn pdo_patterns() {
        let base = [0xAA, 0, 0, 0];
        let p = |wave, len, kind| PdoPattern {
            wave,
            start: 1,
            len,
            kind,
            min: "-100".into(),
            max: "100".into(),
            period_ms: 1000,
            ..Default::default()
        };
        let at = |p: &PdoPattern, t| p.frame(&base, t).unwrap();
        assert_eq!(at(&p(Wave::Fixed, 1, FieldKind::Signed), 300), base);
        let square = p(Wave::Square, 1, FieldKind::Signed);
        assert_eq!(
            [at(&square, 0)[1], at(&square, 499)[1], at(&square, 500)[1]],
            [100, 100, 0x9C]
        );
        assert_eq!(at(&square, 1000), at(&square, 0)); // repeats
        let sine = p(Wave::Sine, 2, FieldKind::Signed);
        let v = |t| {
            decode_field(&at(&sine, t), 1, 2, FieldKind::Signed, false)
                .unwrap()
                .unwrap()
        };
        assert_eq!([v(0), v(250), v(500), v(750)], [0.0, 100.0, 0.0, -100.0]);
        let saw = p(Wave::Sawtooth, 4, FieldKind::Float);
        assert!(saw.frame(&base, 0).is_err()); // 4 bytes from byte 1 don't fit in 4
        let saw = PdoPattern { start: 0, ..saw };
        let v = |t| {
            decode_field(&at(&saw, t), 0, 4, FieldKind::Float, false)
                .unwrap()
                .unwrap()
        };
        assert_eq!([v(0), v(500), v(750), v(1000)], [-100.0, 0.0, 50.0, -100.0]);
        assert!(PdoPattern { max: "x".into(), ..saw }.frame(&base, 0).is_err());

        // Sequence steps added from the step form: sorted by time, same-time steps in the order added
        let mut s = Session::new();
        s.pdo.pattern.wave = Wave::Sequence;
        let mut add = |at_ms, byte, data: &str| {
            s.step = StepForm {
                at_ms,
                byte,
                data: data.into(),
            };
            s.add_seq_step()
        };
        for (at_ms, byte, data) in [(500, 0, "02"), (500, 2, "BE EF"), (0, 1, "01"), (0, 1, "11")] {
            add(at_ms, byte, data).unwrap();
        }
        for (byte, data) in [(0, ""), (0, "1"), (7, "0102"), (0, "00 11 22 33 44 55 66 77 88")] {
            assert!(add(0, byte, data).is_err(), "{byte} {data}");
        }
        let seq = s.pdo.pattern.clone();
        let order: Vec<_> = seq.sequence.iter().map(|st| (st.at_ms, st.data[0])).collect();
        assert_eq!(order, [(0, 0x01), (0, 0x11), (500, 0x02), (500, 0xBE)]);
        // Each cycle starts from the base data and applies the steps due so far
        assert_eq!(at(&seq, 0), [0xAA, 0x11, 0, 0]);
        assert_eq!(at(&seq, 700), [0x02, 0x11, 0xBE, 0xEF]);
        assert_eq!(at(&seq, 1200), [0xAA, 0x11, 0, 0]);
        let too_late = PdoPattern {
            period_ms: 500,
            ..seq.clone()
        };
        assert!(too_late.frame(&base, 0).is_err());
        assert!(seq.frame(&[0, 0, 0], 0).is_err()); // writes byte 3
        s.remove_seq_step(0);
        s.remove_seq_step(9); // out of range: ignored
        assert_eq!(s.pdo.pattern.sequence.len(), 3);

        // Jobs check the pattern when added
        s.pdo.data = "00 00".into();
        assert!(s.add_pdo_job().is_err() && s.pdo_jobs.is_empty());
        s.pdo.data = "00 00 00 00".into();
        s.add_pdo_job().unwrap();
        s.clear_pdo_job_history(s.pdo_jobs[0].id);
    }
}
