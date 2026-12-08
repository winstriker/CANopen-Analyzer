//! SDO / NMT / PDO against the emulator, and the session (everything the window does) end to end.

use std::sync::Arc;
use std::time::{Duration, Instant};

use canopen_transceiver::bus::{CanBus, Frame};
use canopen_transceiver::emulator::EmulatedNode;
use canopen_transceiver::protocol::{DataType, nmt_frame};
use canopen_transceiver::sdo::{SdoClient, SdoError, abort_frame};
use canopen_transceiver::session::{Mode, Op, PdoPattern, Session, Wave};

const NODE: u8 = 5;

fn unique(name: &str) -> String {
    format!(
        "{name}-{:?}-{}",
        std::thread::current().id(),
        canopen_transceiver::bus::now()
    )
}

fn wait_for(mut pred: impl FnMut() -> bool, timeout_s: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(timeout_s);
    while Instant::now() < end {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

struct Setup {
    master: Arc<CanBus>,
    node: EmulatedNode,
    client: SdoClient,
}

fn setup() -> Setup {
    let channel = unique("test");
    let master = CanBus::open("virtual", &channel, 0).unwrap();
    let node = EmulatedNode::start(CanBus::open("virtual", &channel, 0).unwrap(), NODE).unwrap();
    let client = SdoClient::new(master.clone(), Duration::from_millis(500));
    Setup { master, node, client }
}

#[test]
fn expedited_upload_download() {
    let s = setup();
    assert_eq!(s.client.upload(NODE, 0x1018, 2).unwrap(), 0xC0DEu32.to_le_bytes());
    s.client.download(NODE, 0x2001, 0, &[0xAA, 0xBB]).unwrap();
    assert_eq!(s.client.upload(NODE, 0x2001, 0).unwrap(), [0xAA, 0xBB]);
}

#[test]
fn segmented_upload_download() {
    let s = setup();
    assert_eq!(s.client.upload(NODE, 0x1008, 0).unwrap(), b"CANopen Emulator");
    let text = b"A segmented SDO download spanning several frames!";
    s.client.download(NODE, 0x2002, 0, text).unwrap();
    assert_eq!(s.client.upload(NODE, 0x2002, 0).unwrap(), text);
    s.client.download(NODE, 0x2002, 0, b"").unwrap(); // empty string: one empty segment
    assert_eq!(s.client.upload(NODE, 0x2002, 0).unwrap(), b"");
}

#[test]
fn aborts_and_timeout() {
    let s = setup();
    let code = |r: Result<_, SdoError>| match r {
        Err(SdoError::Abort { code, .. }) => code,
        other => panic!("expected an abort, got {other:?}"),
    };
    assert_eq!(code(s.client.upload(NODE, 0x3000, 0).map(drop)), 0x0602_0000);
    assert_eq!(code(s.client.upload(NODE, 0x1018, 9).map(drop)), 0x0609_0011);
    assert_eq!(code(s.client.download(NODE, 0x1000, 0, &[0; 4])), 0x0601_0002);
    assert_eq!(code(s.client.download(NODE, 0x2001, 0, &[1, 2, 3])), 0x0607_0012);
    assert!(
        matches!(s.client.upload(NODE + 1, 0x1000, 0), Err(SdoError::Other(m)) if m.starts_with("No SDO response"))
    );
    assert!(s.client.upload(0, 0x1000, 0).is_err());
}

#[test]
fn nmt_pdo_roundtrip() {
    let s = setup();
    let frames = s.master.subscribe();
    let mut seen: Vec<Frame> = Vec::new();
    let (cob, data) = nmt_frame(0x01, NODE);
    s.master.send(cob, &data, false).unwrap();
    assert!(wait_for(|| s.node.state() == 0x05, 2.0));
    // TPDO1 produced by the node
    assert!(wait_for(
        || {
            seen.extend(frames.try_iter());
            seen.iter().any(|f| f.rx && f.cob_id == 0x180 + NODE as u16)
        },
        2.0
    ));
    // RPDO1 consumed by the node, visible through SDO
    let payload = [1, 2, 3, 4, 5, 6, 7, 8];
    s.master.send(0x200 + NODE as u16, &payload, false).unwrap();
    assert!(wait_for(|| s.node.get(0x2200, 1).as_deref() == Some(&payload[..]), 2.0));
    assert_eq!(s.client.upload(NODE, 0x2200, 1).unwrap(), payload);
    // heartbeat reports operational
    s.client.download(NODE, 0x1017, 0, &50u16.to_le_bytes()).unwrap();
    assert!(wait_for(
        || {
            seen.extend(frames.try_iter());
            seen.iter()
                .any(|f| f.rx && f.cob_id == 0x700 + NODE as u16 && f.data == [5])
        },
        2.0
    ));
    // NMT stop silences the SDO server; reset node restores the dictionary
    s.client.download(NODE, 0x2001, 0, &[9, 9]).unwrap();
    s.master.send(0, &[0x81, NODE], false).unwrap();
    assert!(wait_for(
        || s.node.get(0x2001, 0) == Some(vec![0x34, 0x12]) && s.node.state() == 0x7F,
        2.0
    ));
}

#[test]
fn cancel_aborts_the_open_transfer_once() {
    let channel = unique("cancel");
    let watch = CanBus::open("virtual", &channel, 0).unwrap();
    let seen = watch.subscribe();
    let client = Arc::new(SdoClient::new(
        CanBus::open("virtual", &channel, 0).unwrap(),
        Duration::from_secs(5),
    ));
    let c = client.clone();
    let start = Instant::now();
    let worker = std::thread::spawn(move || c.upload(NODE, 0x1008, 0));
    assert!(seen.recv_timeout(Duration::from_secs(1)).is_ok()); // the request; nobody answers
    client.cancel();
    let result = worker.join().unwrap();
    assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
    assert!(matches!(result, Err(SdoError::Other(m)) if m.contains("cancelled")));
    let abort = abort_frame(0x1008, 0, 0x0800_0000);
    assert!(
        seen.recv_timeout(Duration::from_millis(200))
            .is_ok_and(|f| f.cob_id == 0x600 + NODE as u16 && f.data == abort)
    );
    assert!(client.download(NODE, 0x2001, 0, &[1, 2]).is_err()); // later transfers fail too
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err()); // without sending anything

    // Disconnecting the session cancels its transfer in flight: one abort, no timeout abort later
    let mut s = Session::new();
    s.conn.channel = unique("cancel-session");
    s.conn.emulator = false;
    s.sdo.timeout_ms = 300;
    let watch = CanBus::open("virtual", &s.conn.channel, 0).unwrap();
    let seen = watch.subscribe();
    s.connect().unwrap();
    s.sdo.node = 9;
    s.sdo_transfer(Op::Read).unwrap();
    assert!(
        seen.recv_timeout(Duration::from_secs(1))
            .is_ok_and(|f| f.cob_id == 0x609)
    );
    let start = Instant::now();
    s.disconnect();
    assert!(start.elapsed() < Duration::from_millis(200), "{:?}", start.elapsed());
    let abort = abort_frame(0x1008, 0, 0x0800_0000);
    assert!(
        seen.recv_timeout(Duration::from_millis(200))
            .is_ok_and(|f| f.cob_id == 0x609 && f.data == abort)
    );
    assert!(seen.recv_timeout(Duration::from_millis(700)).is_err());
}

// ---------------------------------------------------------------- session (the window's logic)

fn pump(s: &mut Session, mut cond: impl FnMut(&Session) -> bool, timeout_s: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(timeout_s);
    while Instant::now() < end {
        s.poll();
        if cond(s) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

#[test]
fn session_end_to_end() {
    let mut s = Session::new();
    s.conn.channel = unique("gui");
    s.conn.emulator = true;
    s.conn.emu_node = 3;
    (s.sdo.node, s.pdo.node, s.nmt.node) = (3, 3, 3);
    assert_eq!(s.sdo_transfer(Op::Read), Err("Not connected".into()));
    s.connect().unwrap();
    assert!(s.is_connected() && s.emulator().is_some());

    // SDO read of the device name (segmented)
    s.sdo.index = "0x1008".into();
    s.sdo.sub = "0".into();
    s.sdo.dtype = DataType::Str;
    s.sdo_transfer(Op::Read).unwrap();
    assert!(s.sdo_busy);
    assert!(pump(&mut s, |s| s.sdo_log.len() == 1, 3.0));
    assert!(s.sdo_log[0].result.starts_with("CANopen Emulator") && s.sdo_log[0].ok && !s.sdo_busy);

    // SDO to a node that doesn't exist times out without touching the others
    s.set_sdo_timeout(100);
    s.sdo.node = 9;
    s.sdo_transfer(Op::Read).unwrap();
    assert!(pump(&mut s, |s| s.sdo_log.len() == 2, 3.0));
    assert_eq!(s.sdo_log[0].node, 9);
    assert!(!s.sdo_log[0].ok && s.sdo_log[0].result.starts_with("No SDO response"));
    s.sdo_log.pop_front();
    s.sdo.node = 3;

    // Invalid input is rejected before anything is sent
    s.sdo.index = "0x10000".into();
    assert!(s.sdo_transfer(Op::Read).is_err());
    s.sdo.index = "0x2001".into();
    s.sdo.dtype = DataType::U16;
    s.sdo.value = "70000".into();
    assert!(s.sdo_transfer(Op::Write).is_err());
    // Write, then read back with a recalled log row
    s.sdo.value = "0xBEEF".into();
    s.sdo_transfer(Op::Write).unwrap();
    assert!(pump(&mut s, |s| s.sdo_log.len() == 2, 3.0));
    assert_eq!(s.sdo_log[0].result, "OK   [EF BE]");
    s.pick_common(2); // device name
    assert_eq!((s.sdo.index.as_str(), s.sdo.dtype), ("0x1008", DataType::Str));
    s.recall_log(0);
    assert_eq!(
        (s.sdo.index.as_str(), s.sdo.sub.as_str(), s.sdo.dtype),
        ("0x2001", "0x00", DataType::U16)
    );
    s.sdo_transfer(Op::Read).unwrap();
    assert!(pump(&mut s, |s| s.sdo_log.len() == 3, 3.0));
    assert_eq!(s.sdo_log[0].result, "48879 (0xBEEF)   [EF BE]");

    // Abort codes are shown with their meaning
    s.sdo.index = "0x1000".into();
    s.sdo.dtype = DataType::U32;
    s.sdo.value = "1".into();
    s.sdo_transfer(Op::Write).unwrap();
    assert!(pump(&mut s, |s| s.sdo_log.len() == 4, 3.0));
    assert_eq!(
        s.sdo_log[0].result,
        "Abort 0x06010002: Attempt to write a read only object"
    );

    // NMT start to another node leaves ours pre-operational; then start node 3
    s.nmt.node = 9;
    s.send_nmt(0x01).unwrap();
    pump(&mut s, |_| false, 0.3);
    assert_eq!(s.emulator().unwrap().state(), 0x7F);
    s.nmt.node = 3;
    s.send_nmt(0x01).unwrap();
    assert!(pump(&mut s, |s| s.pdos.contains_key(&0x183), 3.0));
    assert!(pump(
        &mut s,
        |s| s.nodes.get(&3).and_then(|n| n.state) == Some(0x05),
        3.0
    ));
    assert!(pump(&mut s, |s| s.pdos[&0x183].count >= 2, 3.0));
    let pdo = &s.pdos[&0x183];
    assert_eq!(pdo.data[4..6], [0xEF, 0xBE]); // 0x2001 is mapped into TPDO1 bytes 4..5
    assert!(pdo.period_ms.unwrap() > 300.0 && pdo.history.len() as u64 == pdo.count);

    // RPDO1 preset follows the PDO node; send it, then read it back via SDO
    s.pdo_preset = Some(0);
    s.pdo.node = 5;
    s.update_pdo_cob();
    assert_eq!(s.pdo.cob, "0x205");
    s.pdo.node = 3;
    s.update_pdo_cob();
    assert_eq!(s.pdo.cob, "0x203");
    s.pdo.data = "DE AD BE EF 01 02 03 04".into();
    s.send_pdo().unwrap();
    s.pdo.data = "00 11 22 33 44 55 66 77 88".into();
    assert!(s.send_pdo().is_err());
    s.sdo.index = "0x2200".into();
    s.sdo.sub = "1".into();
    s.sdo.dtype = DataType::Hex;
    s.sdo_transfer(Op::Read).unwrap();
    assert!(pump(&mut s, |s| s.sdo_log.len() == 5, 3.0));
    assert!(s.sdo_log[0].result.starts_with("DE AD BE EF 01 02 03 04"));
    assert!(!s.trace.is_empty() && s.rx_count > 0 && s.tx_count > 0);

    // SYNC once and cyclic
    let tx_before = s.trace.iter().filter(|f| f.cob_id == 0x080 && !f.rx).count();
    s.send_sync().unwrap();
    s.nmt.sync_period_ms = 20;
    s.set_sync(true).unwrap();
    assert!(pump(
        &mut s,
        |s| s.trace.iter().filter(|f| f.cob_id == 0x080 && !f.rx).count() >= tx_before + 4,
        3.0
    ));
    s.set_sync(false).unwrap();

    // Cyclic SDO schedule: a write and two reads, each with its own period
    s.sdo.index = "0x2001".into();
    s.sdo.sub = "0".into();
    s.sdo.dtype = DataType::U16;
    s.sdo.value = "4660".into();
    s.sdo.period_ms = 30;
    s.add_sdo_job(Op::Write).unwrap();
    s.add_sdo_job(Op::Read).unwrap();
    s.sdo.index = "0x1008".into();
    s.sdo.dtype = DataType::Str;
    s.sdo.period_ms = 90;
    s.add_sdo_job(Op::Read).unwrap();
    let jobs: Vec<_> = s.sdo_jobs.iter().map(|j| (j.op, j.index, j.active)).collect();
    assert_eq!(
        jobs,
        [
            (Op::Write, 0x2001, true),
            (Op::Read, 0x2001, true),
            (Op::Read, 0x1008, true)
        ]
    );
    assert!(pump(&mut s, |s| s.sdo_jobs.iter().all(|j| j.count >= 3), 5.0));
    assert!(s.sdo_jobs[1].count > s.sdo_jobs[2].count);
    assert!(s.sdo_jobs[0].result.starts_with("OK"));
    assert!(s.sdo_jobs[1].result.starts_with("4660"));
    assert!(s.sdo_jobs[2].result.starts_with("CANopen Emulator"));
    // numeric reads are sampled for the plot, strings are not
    assert!(s.sdo_jobs[1].plottable() && !s.sdo_jobs[2].plottable());
    assert!(s.sdo_jobs[1].samples.iter().all(|&(_, v)| v == 4660.0) && s.sdo_jobs[2].samples.is_empty());
    let id = s.sdo_jobs[0].id;
    s.remove_sdo_job(id);
    assert_eq!(
        s.sdo_jobs.iter().map(|j| j.op).collect::<Vec<_>>(),
        [Op::Read, Op::Read]
    );
    s.set_sdo_job(0, false).unwrap();
    assert!(s.sdo_jobs.iter().all(|j| !j.active));
    let counts: Vec<u64> = s.sdo_jobs.iter().map(|j| j.count).collect();
    pump(&mut s, |_| false, 0.3);
    assert_eq!(s.sdo_jobs.iter().map(|j| j.count).collect::<Vec<_>>(), counts);

    // Two cyclic PDOs with different periods, the second a sawtooth in byte 1 (4 frames per tooth)
    s.pdo.cob = "0x203".into();
    s.pdo.data = "01".into();
    s.pdo.period_ms = 20;
    s.add_pdo_job().unwrap();
    s.pdo.cob = "0x303".into();
    s.pdo.data = "02 03".into();
    s.pdo.period_ms = 40;
    s.pdo.pattern = PdoPattern {
        wave: Wave::Sawtooth,
        start: 1,
        min: "0".into(),
        max: "40".into(),
        period_ms: 160,
        ..Default::default()
    };
    s.add_pdo_job().unwrap();
    assert_eq!(s.pdo_jobs.len(), 2);
    assert!(pump(&mut s, |s| s.pdo_jobs.iter().all(|j| j.count >= 5), 3.0));
    assert!(s.pdo_jobs[0].count > s.pdo_jobs[1].count);
    assert!(s.pdo_jobs[0].history.iter().all(|(_, d)| d == &[1]));
    let sent: Vec<_> = s.pdo_jobs[1].history.iter().take(5).map(|(_, d)| d.clone()).collect();
    assert_eq!(sent, [[2, 0], [2, 10], [2, 20], [2, 30], [2, 0]]);
    assert!(s.trace.iter().any(|f| !f.rx && f.cob_id == 0x303 && f.data == [2, 20]));
    let id = s.pdo_jobs[0].id;
    s.remove_pdo_job(id);
    assert_eq!(s.pdo_jobs.iter().map(|j| j.cob).collect::<Vec<_>>(), [0x303]);

    // Trace filter (full syntax tested in `filter`); pause stops recording
    let rows = |s: &Session| {
        s.trace_rows()
            .unwrap()
            .into_iter()
            .map(|i| s.trace[i].clone())
            .collect::<Vec<_>>()
    };
    s.trace_filter.text = "183".into();
    assert!(!rows(&s).is_empty() && rows(&s).iter().all(|f| f.cob_id == 0x183));
    s.trace_filter.text = "nmt sync".into();
    assert!(
        rows(&s)
            .iter()
            .all(|f| f.cob_id == 0 || f.cob_id == 0x80 || f.cob_id >= 0x700)
    );
    s.trace_filter.text = "tx 303".into();
    assert!(!rows(&s).is_empty() && rows(&s).iter().all(|f| !f.rx && f.cob_id == 0x303));
    s.trace_filter.text = "node:".into();
    assert!(s.trace_rows().is_err());
    s.trace_filter.text.clear();
    // The window's boxes: IDs seen, by node; unchecking one hides it
    assert!(s.seen_ids.contains(&0x183) && s.seen_ids.contains(&0x303));
    let groups = s.filter_ids(&s.trace_filter);
    assert!(groups[0].0.is_none() && groups[0].1.contains(&0x080)); // NMT, SYNC: no node, listed first
    assert!(
        groups
            .iter()
            .any(|(node, ids)| *node == Some(3) && ids.contains(&0x183))
    );
    s.trace_filter.set_id(0x183, false);
    s.trace_filter.rx = false;
    assert!(!rows(&s).is_empty() && rows(&s).iter().all(|f| f.cob_id != 0x183 && !f.rx));
    s.trace_filter = Default::default();
    assert_eq!(s.trace_rows().unwrap().len(), s.trace.len());
    s.trace_paused = true;
    pump(&mut s, |_| false, 0.05);
    let len = s.trace.len();
    pump(&mut s, |_| false, 0.2);
    assert_eq!(s.trace.len(), len);

    // Workspace round trip keeps the schedule; loading disconnects
    let json = s.to_json();
    let mut other = Session::new();
    other.load_json(&json).unwrap();
    assert_eq!(other.workspace(), s.workspace());
    assert_eq!(other.pdo_jobs[0].data, [2, 3]);
    assert_eq!(other.pdo_jobs[0].pattern.wave, Wave::Sawtooth);
    s.load_json(&json).unwrap();
    assert!(!s.is_connected() && s.pdo_jobs.iter().all(|j| !j.active));
    assert_eq!(s.set_pdo_job(0, true), Err("Not connected".into()));
    s.new_workspace();
    assert!(s.sdo_jobs.is_empty() && s.pdo_jobs.is_empty() && s.trace.is_empty());
    assert_eq!((s.sdo.node, s.pdo.node, s.pdo.cob.as_str()), (3, 3, "0x203"));
}

#[test]
fn trace_log_to_file() {
    let mut s = Session::new();
    s.conn.channel = unique("log");
    s.conn.emulator = false;
    let path = std::env::temp_dir().join(format!("{}.log", unique("trace-log")));
    s.log_filter.text = "node:".into();
    assert!(s.start_trace_log(path.clone()).is_err() && s.trace_log.is_none() && !path.exists());
    s.log_filter.text = "-data:FF".into();
    s.log_filter.tx = false;
    s.log_filter.set_all_ids(false);
    s.log_filter.set_id(0x185, true); // only 185, though it wasn't seen yet
    s.start_trace_log(path.clone()).unwrap();
    s.connect().unwrap();
    s.trace_paused = true; // pausing the trace doesn't pause the log
    let other = CanBus::open("virtual", &s.conn.channel, 0).unwrap();
    other.send(0x185, &[1, 2], false).unwrap();
    other.send(0x185, &[0xFF], false).unwrap(); // hidden by -data:FF
    other.send(0x186, &[3], false).unwrap(); // not 185
    other.send(0x185, &[], true).unwrap();
    (s.pdo.cob, s.pdo.data) = ("0x185".into(), "09".into());
    s.send_pdo().unwrap(); // Tx: not rx
    assert!(pump(&mut s, |s| s.rx_count == 4 && s.tx_count == 1, 2.0));
    assert_eq!(s.trace_log.as_ref().unwrap().frames, 2);
    s.new_workspace(); // disconnects; the log keeps going
    assert!(s.trace_log.is_some());
    s.stop_trace_log();
    assert!(s.trace_log.is_none());

    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("# CANopen trace started ") && lines[0].ends_with(", filter: IDs 185, Rx, -data:FF"));
    assert_eq!(lines.len(), 4, "{text}");
    assert!(lines[2].ends_with("  Rx  185  TPDO1 (5)     2  01 02"), "{}", lines[2]);
    assert!(lines[3].ends_with("  Rx  185  TPDO1 (5)     0  RTR"), "{}", lines[3]);
    let _ = std::fs::remove_file(path);
}

#[test]
fn python_workspace_loads() {
    let json = r#"{"version": 1,
        "connection": {"iface": "virtual", "channel": "x", "bitrate": 250000, "mode": "Slave", "slave_node": 7, "emulator": false, "emu_node": 2},
        "sdo": {"node": 4, "index": "0x2001", "sub": "0x00", "type": "OCTET_STRING (hex)", "value": "", "timeout_ms": 300, "period_ms": 50},
        "sdo_cyclic": [{"op": "write", "node": 4, "index": 8193, "sub": 0, "dtype": "UNSIGNED16", "payload_hex": "3412", "period_ms": 30}],
        "pdo": {"node": 4, "cob": "0x204", "data_hex": "01 02", "period_ms": 100},
        "pdo_cyclic": [{"cob": 516, "data_hex": "0102", "period_ms": 20}],
        "nmt": {"node": 4, "broadcast_all": true, "sync_period_ms": 500},
        "trace_filter": "PDO"}"#;
    let mut s = Session::new();
    s.load_json(json).unwrap();
    assert!(s.is_slave() && s.conn.slave_node == 7 && s.conn.bitrate == 250_000);
    assert_eq!((s.sdo.dtype, s.sdo.timeout_ms), (DataType::Hex, 300));
    assert_eq!(
        (s.sdo_jobs[0].index, s.sdo_jobs[0].payload.clone()),
        (0x2001, vec![0x34, 0x12])
    );
    assert_eq!((s.pdo_jobs[0].cob, s.pdo_jobs[0].data.clone()), (0x204, vec![1, 2]));
    assert!(s.nmt.all && s.trace_filter.text == "PDO");
    assert!(s.load_json("{not json").is_err());
    assert!(Session::new().load_json("{}").is_ok()); // every field has a default
}

#[test]
fn session_slave_mode() {
    // The app runs as node 7; an external master (plain SdoClient) talks to it.
    let channel = unique("slave");
    let master_bus = CanBus::open("virtual", &channel, 0).unwrap();
    let master = SdoClient::new(master_bus.clone(), Duration::from_secs(1));
    let heard = master_bus.subscribe();

    let mut s = Session::new();
    s.conn.mode = Mode::Slave;
    s.conn.channel = channel;
    s.conn.slave_node = 7;
    s.update_pdo_cob();
    assert_eq!(s.pdo.cob, "0x207"); // presets use our own node-ID in slave mode
    s.connect().unwrap();
    assert!(s.slave().is_some() && s.emulator().is_none());
    assert_eq!(s.sdo_transfer(Op::Read), Err("Not connected".into())); // no SDO client as a slave
    assert!(wait_for(|| heard.try_iter().any(|f| f.rx && f.cob_id == 0x707), 3.0)); // boot-up / heartbeat

    // External master reads and writes our object dictionary over SDO
    assert_eq!(master.upload(7, 0x1008, 0).unwrap(), b"CANopen Emulator");
    master.download(7, 0x2001, 0, &500u16.to_le_bytes()).unwrap();
    let (_, od) = s.od().unwrap();
    assert!(od[&(0x2001, 0)].value == 500u16.to_le_bytes());

    // Local edit in the OD tab is visible to the master
    assert!(s.od_set().is_err()); // nothing selected
    s.od_select((0x2001, 0));
    assert_eq!(s.od_value, "500");
    s.od_value = "0xBEEF".into();
    s.od_set().unwrap();
    assert_eq!(master.upload(7, 0x2001, 0).unwrap(), 0xBEEFu16.to_le_bytes());
    s.od_value = "70000".into();
    assert!(s.od_set().is_err());
    s.od_select((0x1008, 0));
    s.od_value = "A longer device name".into(); // strings may change length
    s.od_set().unwrap();
    assert_eq!(master.upload(7, 0x1008, 0).unwrap(), b"A longer device name");

    // NMT from the master changes our state
    let (cob, data) = nmt_frame(0x01, 7);
    master_bus.send(cob, &data, false).unwrap();
    assert!(pump(&mut s, |s| s.od().unwrap().0 == 0x05, 3.0));

    s.disconnect();
    assert!(s.slave().is_none() && s.od().is_none());
}

/// Needs `canopen-emulator --interface udp_multicast --node 1` running in another process.
#[test]
#[ignore]
fn udp_multicast_external_emulator() {
    let bus = CanBus::open("udp_multicast", "239.74.163.2", 0).unwrap();
    let client = SdoClient::new(bus.clone(), Duration::from_secs(1));
    assert_eq!(client.upload(1, 0x1008, 0).unwrap(), b"CANopen Emulator");
    assert_eq!(bus.take_error(), None);
}

/// Timing only: `cargo test --release --test transceiver trace_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn trace_timing() {
    let mut s = Session::new();
    s.trace.extend((0..5000u16).map(|i| Frame {
        ts: 0.0,
        cob_id: [0x185, 0x605, 0x585, 0x080, 0x705, 0x203][i as usize % 6],
        data: vec![0; 8],
        rx: true,
        rtr: false,
    }));
    s.trace_filter.text = "185 SDO rx -data:0102".into();
    let reps = 50;
    let t = Instant::now();
    let mut n = 0;
    for _ in 0..reps {
        n = s.trace_rows().unwrap().len();
    }
    println!("trace_rows x5000: {:?} per render ({n} rows)", t.elapsed() / reps);

    // poll() with a burst of 5000 received frames
    s.conn.channel = unique("timing");
    s.conn.emulator = false;
    s.connect().unwrap();
    let other = CanBus::open("virtual", &s.conn.channel, 0).unwrap();
    for i in 0..5000u16 {
        other.send(0x180 + (i % 100) + 1, &[0; 8], false).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    s.poll();
    println!("poll() with a 5000-frame burst: {:?} (rx {})", t.elapsed(), s.rx_count);
}

#[test]
fn bad_connection_is_reported() {
    let mut s = Session::new();
    s.conn.iface = "udp_multicast".into();
    s.conn.channel = "not an address".into();
    let err = s.connect().unwrap_err();
    assert!(err.contains("not an address") && !s.is_connected());
    s.conn.iface = "nonsense".into();
    assert!(s.connect().is_err());
}
