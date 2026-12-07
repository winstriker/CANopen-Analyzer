//! An emulated CANopen slave node (CiA 301): NMT state machine + boot-up, heartbeat producer
//! (0x1017), SDO server (expedited + segmented), TPDO1 (event timer + SYNC), RPDO1 -> 0x2200:01.
//! Also used as the app's own node in slave mode.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::bus::{CanBus, Frame};
use crate::protocol::{DataType, HEARTBEAT, NMT, RPDO_BASE, SDO_RX, SDO_TX, SYNC, TPDO_BASE};

/// One object dictionary entry; `value` is little-endian raw bytes.
#[derive(Clone, Debug)]
pub struct Entry {
    pub value: Vec<u8>,
    pub writable: bool,
    pub dtype: DataType,
}

/// Object dictionary keyed by (index, sub-index).
pub type Od = BTreeMap<(u16, u8), Entry>;

/// The emulated node's dictionary (identity, heartbeat, TPDO1, test objects).
pub fn default_dictionary(node_id: u8) -> Od {
    let mut od = Od::new();
    let mut add = |index, sub, value: Vec<u8>, writable, dtype| {
        od.insert((index, sub), Entry { value, writable, dtype });
    };
    use DataType::*;
    let (ro, rw) = (false, true);
    add(0x1000, 0, 0u32.to_le_bytes().to_vec(), ro, U32); // device type
    add(0x1001, 0, vec![0], ro, U8); // error register
    add(0x1008, 0, b"CANopen Emulator".to_vec(), ro, Str); // device name (segmented upload)
    add(0x1009, 0, b"1.0".to_vec(), ro, Str); // hw version
    add(0x100A, 0, b"1.0.0".to_vec(), ro, Str); // sw version
    add(0x1017, 0, 1000u16.to_le_bytes().to_vec(), rw, U16); // producer heartbeat time [ms]
    add(0x1018, 0, vec![4], ro, U8); // identity
    add(0x1018, 1, 0u32.to_le_bytes().to_vec(), ro, U32); // vendor id
    add(0x1018, 2, 0xC0DEu32.to_le_bytes().to_vec(), ro, U32); // product code
    add(0x1018, 3, 0x0001_0000u32.to_le_bytes().to_vec(), ro, U32); // revision
    add(0x1018, 4, 0x1234_5678u32.to_le_bytes().to_vec(), ro, U32); // serial
    // TPDO1 communication parameter: COB-ID, transmission type, event timer
    add(0x1800, 0, vec![5], ro, U8);
    add(
        0x1800,
        1,
        (TPDO_BASE[0] as u32 + node_id as u32).to_le_bytes().to_vec(),
        rw,
        U32,
    );
    add(0x1800, 2, vec![0xFE], rw, U8); // 0xFE = event driven
    add(0x1800, 5, 500u16.to_le_bytes().to_vec(), rw, U16); // event timer [ms]
    add(0x2000, 0, 0u32.to_le_bytes().to_vec(), ro, U32); // free-running counter (TPDO1 bytes 0..3)
    add(0x2001, 0, 0x1234u16.to_le_bytes().to_vec(), rw, U16); // user value (TPDO1 bytes 4..5)
    add(0x2002, 0, b"Write a long string here".to_vec(), rw, Str); // segmented download playground
    add(0x2200, 0, vec![1], ro, U8);
    add(0x2200, 1, vec![0; 8], ro, Hex); // last RPDO1 payload
    od
}

/// Ongoing segmented transfer.
struct Segmented {
    upload: bool,
    index: u16,
    sub: u8,
    data: Vec<u8>,
    pos: usize,
    toggle: u8,
}

struct Node {
    bus: Arc<CanBus>,
    id: u8,
    state: u8,
    od: Od,
    sdo: Option<Segmented>,
}

fn u16_at(od: &Od, key: (u16, u8)) -> u16 {
    u16::from_le_bytes(od[&key].value[..2].try_into().unwrap())
}

fn u32_at(od: &Od, key: (u16, u8)) -> u32 {
    u32::from_le_bytes(od[&key].value[..4].try_into().unwrap())
}

impl Node {
    fn send(&self, cob: u16, data: &[u8]) {
        if let Err(e) = self.bus.send(cob, data, false) {
            self.bus.report_error(format!("node {}: {e}", self.id));
        }
    }

    fn boot(&mut self) {
        self.state = 0x00;
        self.sdo = None;
        self.send(HEARTBEAT + self.id as u16, &[0x00]); // boot-up
        self.state = 0x7F; // auto-enter pre-operational
    }

    fn send_tpdo1(&self) {
        let cob = u32_at(&self.od, (0x1800, 1));
        if self.state != 0x05 || cob & 0x8000_0000 != 0 {
            return; // only when operational and the PDO is valid
        }
        let mut data = self.od[&(0x2000, 0)].value.clone();
        data.extend(&self.od[&(0x2001, 0)].value);
        self.send((cob & 0x7FF) as u16, &data);
    }

    fn on_frame(&mut self, f: &Frame) {
        if !f.rx {
            return;
        }
        let (cob, d, id) = (f.cob_id, &f.data[..], self.id as u16);
        if cob == NMT && d.len() >= 2 && (d[1] == 0 || d[1] == self.id) {
            match d[0] {
                0x01 => self.state = 0x05,
                0x02 => self.state = 0x04,
                0x80 => self.state = 0x7F,
                0x81 => {
                    self.od = default_dictionary(self.id);
                    self.boot();
                }
                0x82 => self.boot(),
                _ => {}
            }
        } else if cob == SYNC && self.state == 0x05 {
            if (1..=240).contains(&self.od[&(0x1800, 2)].value[0]) {
                self.send_tpdo1();
            }
        } else if cob == SDO_RX + id && d.len() == 8 && self.state != 0x04 {
            self.on_sdo(d.try_into().unwrap());
        } else if cob == RPDO_BASE[0] + id && self.state == 0x05 {
            let mut value = d.to_vec();
            value.resize(8, 0);
            self.od.get_mut(&(0x2200, 1)).unwrap().value = value;
        } else if cob == HEARTBEAT + id && f.rtr {
            self.send(HEARTBEAT + id, &[self.state]);
        }
    }

    fn respond(&self, payload: &[u8]) {
        let mut data = payload.to_vec();
        data.resize(8, 0);
        self.send(SDO_TX + self.id as u16, &data);
    }

    fn initiate(cs: u8, index: u16, sub: u8, tail: &[u8]) -> Vec<u8> {
        let mut v = vec![cs];
        v.extend(index.to_le_bytes());
        v.push(sub);
        v.extend(tail);
        v
    }

    fn abort(&mut self, index: u16, sub: u8, code: u32) {
        self.sdo = None;
        self.respond(&crate::sdo::abort_frame(index, sub, code));
    }

    /// Stores a written value, or aborts if its length doesn't fit the entry.
    fn store(&mut self, index: u16, sub: u8, value: Vec<u8>) -> bool {
        let entry = &self.od[&(index, sub)];
        if entry.dtype != DataType::Str && value.len() != entry.value.len() {
            let code = if value.len() > entry.value.len() {
                0x0607_0012
            } else {
                0x0607_0013
            };
            self.abort(index, sub, code);
            return false;
        }
        self.od.get_mut(&(index, sub)).unwrap().value = value;
        true
    }

    fn on_sdo(&mut self, d: [u8; 8]) {
        let ccs = d[0] >> 5;
        if ccs == 4 {
            self.sdo = None; // abort from the client
            return;
        }
        if ccs == 1 || ccs == 2 {
            let (index, sub) = (u16::from_le_bytes([d[1], d[2]]), d[3]);
            let Some(entry) = self.od.get(&(index, sub)) else {
                let code = if self.od.keys().any(|(i, _)| *i == index) {
                    0x0609_0011
                } else {
                    0x0602_0000
                };
                return self.abort(index, sub, code);
            };
            if ccs == 2 {
                let value = entry.value.clone();
                if (1..=4).contains(&value.len()) {
                    let cs = 0x43 | (((4 - value.len()) as u8) << 2);
                    return self.respond(&Self::initiate(cs, index, sub, &value));
                }
                let size = (value.len() as u32).to_le_bytes();
                self.sdo = Some(Segmented {
                    upload: true,
                    index,
                    sub,
                    data: value,
                    pos: 0,
                    toggle: 0,
                });
                return self.respond(&Self::initiate(0x41, index, sub, &size));
            }
            if !entry.writable {
                return self.abort(index, sub, 0x0601_0002);
            }
            if d[0] & 0x02 != 0 {
                let n = if d[0] & 0x01 != 0 {
                    ((d[0] >> 2) & 0x03) as usize
                } else {
                    0
                };
                if self.store(index, sub, d[4..8 - n].to_vec()) {
                    self.respond(&Self::initiate(0x60, index, sub, &[]));
                }
                return;
            }
            self.sdo = Some(Segmented {
                upload: false,
                index,
                sub,
                data: Vec::new(),
                pos: 0,
                toggle: 0,
            });
            return self.respond(&Self::initiate(0x60, index, sub, &[]));
        }

        let Some(t) = self.sdo.as_mut() else {
            return self.abort(0, 0, 0x0504_0001);
        };
        let toggle = (d[0] >> 4) & 1;
        let (index, sub) = (t.index, t.sub);
        if toggle != t.toggle {
            return self.abort(index, sub, 0x0503_0000);
        }
        if ccs == 3 && t.upload {
            let end = (t.pos + 7).min(t.data.len());
            let chunk = t.data[t.pos..end].to_vec();
            t.pos = end;
            let last = t.pos >= t.data.len();
            t.toggle ^= 1;
            if last {
                self.sdo = None;
            }
            let mut resp = vec![(toggle << 4) | (((7 - chunk.len()) as u8) << 1) | last as u8];
            resp.extend(chunk);
            return self.respond(&resp);
        }
        if ccs == 0 && !t.upload {
            let n = ((d[0] >> 1) & 0x07) as usize;
            t.data.extend_from_slice(&d[1..8 - n]);
            if d[0] & 0x01 != 0 {
                let data = std::mem::take(&mut t.data);
                self.sdo = None;
                if !self.store(index, sub, data) {
                    return;
                }
            } else {
                t.toggle ^= 1;
            }
            return self.respond(&[0x20 | (toggle << 4)]);
        }
        self.abort(index, sub, 0x0504_0001);
    }

    /// Periodic producers, called every 10 ms.
    fn tick(&mut self, now: Instant, next_hb: &mut Instant, next_tpdo: &mut Instant) {
        let counter = self.od.get_mut(&(0x2000, 0)).unwrap();
        let next = u32::from_le_bytes(counter.value[..4].try_into().unwrap()).wrapping_add(1);
        counter.value = next.to_le_bytes().to_vec();
        let hb_ms = u16_at(&self.od, (0x1017, 0));
        let ev_ms = u16_at(&self.od, (0x1800, 5));
        if hb_ms > 0 && now >= *next_hb {
            *next_hb = now + Duration::from_millis(hb_ms as u64);
            self.send(HEARTBEAT + self.id as u16, &[self.state]);
        }
        if ev_ms > 0 && now >= *next_tpdo {
            *next_tpdo = now + Duration::from_millis(ev_ms as u64);
            self.send_tpdo1();
        }
    }
}

/// A running emulated node. Stops when dropped.
pub struct EmulatedNode {
    pub node_id: u8,
    bus: Arc<CanBus>,
    node: Arc<Mutex<Node>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl EmulatedNode {
    /// Boots node `node_id` (1..127) on `bus` and runs it on its own thread.
    pub fn start(bus: Arc<CanBus>, node_id: u8) -> Result<Self, String> {
        if !(1..=127).contains(&node_id) {
            return Err("Node-ID must be 1..127".into());
        }
        let rx: Receiver<Frame> = bus.subscribe();
        let mut node = Node {
            bus: bus.clone(),
            id: node_id,
            state: 0,
            od: default_dictionary(node_id),
            sdo: None,
        };
        node.boot();
        let node = Arc::new(Mutex::new(node));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (node, stop) = (node.clone(), stop.clone());
            std::thread::spawn(move || {
                let start = Instant::now();
                let (mut next_tick, mut next_hb, mut next_tpdo) = (start, start, start);
                while !stop.load(Ordering::Relaxed) {
                    let wait = next_tick.saturating_duration_since(Instant::now());
                    let lock = || node.lock().unwrap_or_else(|e| e.into_inner());
                    if let Ok(frame) = rx.recv_timeout(wait) {
                        lock().on_frame(&frame);
                    }
                    let now = Instant::now();
                    if now >= next_tick {
                        next_tick = now + Duration::from_millis(10);
                        lock().tick(now, &mut next_hb, &mut next_tpdo);
                    }
                }
            })
        };
        Ok(Self {
            node_id,
            bus,
            node,
            stop,
            thread: Some(thread),
        })
    }

    /// The node, even if its thread panicked while holding the lock (then it's just no longer running).
    fn lock(&self) -> MutexGuard<'_, Node> {
        self.node.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// NMT state (0x00 boot-up, 0x04 stopped, 0x05 operational, 0x7F pre-operational).
    pub fn state(&self) -> u8 {
        self.lock().state
    }

    /// NMT state and a copy of the object dictionary.
    pub fn snapshot(&self) -> (u8, Od) {
        let node = self.lock();
        (node.state, node.od.clone())
    }

    /// Raw value of an OD entry, None if it doesn't exist.
    pub fn get(&self, index: u16, sub: u8) -> Option<Vec<u8>> {
        self.lock().od.get(&(index, sub)).map(|e| e.value.clone())
    }

    /// First error sending on the node's bus after a quiet period (see `CanBus::take_error`).
    pub fn take_error(&self) -> Option<String> {
        self.bus.take_error()
    }

    /// Writes an entry as the application would (read-only only restricts SDO access).
    pub fn set_value(&self, index: u16, sub: u8, value: Vec<u8>) -> Result<(), String> {
        let mut node = self.lock();
        let entry = node
            .od
            .get_mut(&(index, sub))
            .ok_or_else(|| format!("No object {index:04X}:{sub:02X}"))?;
        if entry.dtype != DataType::Str && value.len() != entry.value.len() {
            return Err(format!(
                "{index:04X}:{sub:02X} needs exactly {} byte(s)",
                entry.value.len()
            ));
        }
        entry.value = value;
        Ok(())
    }
}

impl Drop for EmulatedNode {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poisoned_node_still_answers() {
        let emu = EmulatedNode::start(CanBus::open("virtual", "emu-poison", 0).unwrap(), 4).unwrap();
        let node = emu.node.clone();
        let _ = std::thread::spawn(move || {
            let _guard = node.lock().unwrap();
            panic!("poison the node lock (expected in this test)");
        })
        .join();
        assert!(emu.node.is_poisoned());
        assert_eq!(emu.state(), 0x7F);
        assert!(emu.snapshot().1.contains_key(&(0x2001, 0)));
        emu.set_value(0x2001, 0, vec![1, 2]).unwrap();
        assert_eq!(emu.get(0x2001, 0), Some(vec![1, 2]));
    }
}
