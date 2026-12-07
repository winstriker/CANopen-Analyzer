//! Blocking SDO client (expedited + segmented transfers, CiA 301). Call from a worker thread.

use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::bus::{CanBus, Frame};
use crate::protocol::{SDO_RX, SDO_TX, abort_text};

// Command specifiers, bits 7..5 of byte 0
const CCS_DOWNLOAD_SEGMENT: u8 = 0;
const CCS_DOWNLOAD_INITIATE: u8 = 1;
const CCS_UPLOAD_INITIATE: u8 = 2;
const CCS_UPLOAD_SEGMENT: u8 = 3;
const CS_ABORT: u8 = 4;
const SCS_UPLOAD_SEGMENT: u8 = 0;
const SCS_DOWNLOAD_SEGMENT: u8 = 1;
const SCS_UPLOAD_INITIATE: u8 = 2;
const SCS_DOWNLOAD_INITIATE: u8 = 3;

/// Why a transfer failed.
#[derive(Debug, PartialEq)]
pub enum SdoError {
    /// Abort code sent by the server, or by us on a protocol error.
    Abort { code: u32, index: u16, sub: u8 },
    /// Timeout, send failure, cancel, bad arguments.
    Other(String),
}

impl fmt::Display for SdoError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            SdoError::Abort { code, index, sub } => {
                write!(
                    f,
                    "SDO abort 0x{code:08X} on {index:04X}:{sub:02X}: {}",
                    abort_text(*code)
                )
            }
            SdoError::Other(msg) => f.write_str(msg),
        }
    }
}

/// Data of an SDO abort transfer frame.
pub fn abort_frame(index: u16, sub: u8, code: u32) -> [u8; 8] {
    let [i0, i1] = index.to_le_bytes();
    let [c0, c1, c2, c3] = code.to_le_bytes();
    [CS_ABORT << 5, i0, i1, sub, c0, c1, c2, c3]
}

/// SDO client for any node on one bus. Transfers run one at a time.
pub struct SdoClient {
    bus: Arc<CanBus>,
    timeout_ms: AtomicU64,
    cancelled: AtomicBool,
    transfer: Mutex<()>, // one transfer at a time: the SDO channel is serial
}

/// How often a waiting transfer checks for `cancel`.
const CANCEL_POLL: Duration = Duration::from_millis(10);

/// Abort code sent when a transfer the server has open is cancelled ("General error").
const ABORT_CANCELLED: u32 = 0x0800_0000;

/// One ongoing transfer: its own subscription, so stale responses are never seen.
struct Transfer<'a> {
    bus: &'a CanBus,
    cancelled: &'a AtomicBool,
    /// A request was sent, so the server may hold the transfer open.
    open: Cell<bool>,
    rx: Receiver<Frame>,
    node: u8,
    index: u16,
    sub: u8,
    timeout: Duration,
}

fn cancelled_error() -> SdoError {
    SdoError::Other("SDO transfer cancelled".into())
}

impl Transfer<'_> {
    fn request(&self, payload: [u8; 8]) -> Result<[u8; 8], SdoError> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(self.abort_cancelled());
        }
        self.bus
            .send(SDO_RX + self.node as u16, &payload, false)
            .map_err(SdoError::Other)?;
        self.open.set(true);
        let deadline = Instant::now() + self.timeout;
        loop {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(self.abort_cancelled());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let f = match self.rx.recv_timeout(left.min(CANCEL_POLL)) {
                Ok(f) => f,
                Err(RecvTimeoutError::Timeout) if !left.is_zero() => continue,
                Err(_) => break,
            };
            if f.rx && f.cob_id == SDO_TX + self.node as u16 && f.data.len() == 8 {
                let resp: [u8; 8] = f.data.try_into().unwrap();
                if resp[0] >> 5 == CS_ABORT {
                    let code = u32::from_le_bytes(resp[4..8].try_into().unwrap());
                    return Err(SdoError::Abort {
                        code,
                        index: self.index,
                        sub: self.sub,
                    });
                }
                return Ok(resp);
            }
        }
        let _ = self.bus.send(
            SDO_RX + self.node as u16,
            &abort_frame(self.index, self.sub, 0x0504_0000),
            false,
        );
        Err(SdoError::Other(format!(
            "No SDO response from node {} for {:04X}:{:02X}",
            self.node, self.index, self.sub
        )))
    }

    /// Cancelled: aborts the transfer if the server may hold it open, so it doesn't wait for its own timeout.
    fn abort_cancelled(&self) -> SdoError {
        if self.open.get() {
            let _ = self.bus.send(
                SDO_RX + self.node as u16,
                &abort_frame(self.index, self.sub, ABORT_CANCELLED),
                false,
            );
        }
        cancelled_error()
    }

    fn fail(&self, code: u32) -> SdoError {
        let _ = self.bus.send(
            SDO_RX + self.node as u16,
            &abort_frame(self.index, self.sub, code),
            false,
        );
        SdoError::Abort {
            code,
            index: self.index,
            sub: self.sub,
        }
    }

    fn expect(&self, resp: &[u8; 8], scs: u8) -> Result<(), SdoError> {
        if resp[0] >> 5 == scs {
            Ok(())
        } else {
            Err(self.fail(0x0504_0001))
        }
    }

    fn expect_toggle(&self, resp: &[u8; 8], toggle: u8) -> Result<(), SdoError> {
        if (resp[0] >> 4) & 1 == toggle {
            Ok(())
        } else {
            Err(self.fail(0x0503_0000))
        }
    }

    fn initiate(&self, cs: u8, tail: [u8; 4]) -> [u8; 8] {
        let [i0, i1] = self.index.to_le_bytes();
        [cs, i0, i1, self.sub, tail[0], tail[1], tail[2], tail[3]]
    }
}

impl SdoClient {
    /// `timeout` is how long each request waits for the server's response.
    pub fn new(bus: Arc<CanBus>, timeout: Duration) -> Self {
        Self {
            bus,
            timeout_ms: AtomicU64::new(timeout.as_millis() as u64),
            cancelled: AtomicBool::new(false),
            transfer: Mutex::new(()),
        }
    }

    /// Applies to the next request, also within a running transfer.
    pub fn set_timeout(&self, timeout: Duration) {
        self.timeout_ms.store(timeout.as_millis() as u64, Ordering::Relaxed);
    }

    /// Ends the running transfer within about 10 ms (with one abort frame if the server has it open)
    /// and fails every later one without sending anything. For closing the connection.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// True once `cancel` was called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn begin(&self, node: u8, index: u16, sub: u8) -> Result<Transfer<'_>, SdoError> {
        if !(1..=127).contains(&node) {
            return Err(SdoError::Other("Node-ID must be 1..127".into()));
        }
        let timeout = Duration::from_millis(self.timeout_ms.load(Ordering::Relaxed));
        Ok(Transfer {
            bus: &self.bus,
            cancelled: &self.cancelled,
            open: Cell::new(false),
            rx: self.bus.subscribe(),
            node,
            index,
            sub,
            timeout,
        })
    }

    /// Reads an object from the remote node's object dictionary.
    pub fn upload(&self, node: u8, index: u16, sub: u8) -> Result<Vec<u8>, SdoError> {
        let _lock = self.transfer.lock().unwrap();
        let t = self.begin(node, index, sub)?;
        let resp = t.request(t.initiate(CCS_UPLOAD_INITIATE << 5, [0; 4]))?;
        t.expect(&resp, SCS_UPLOAD_INITIATE)?;
        if resp[1..4] != t.initiate(0, [0; 4])[1..4] {
            return Err(t.fail(0x0504_0001));
        }
        let (expedited, size_set) = (resp[0] & 0x02 != 0, resp[0] & 0x01 != 0);
        if expedited {
            let n = if size_set { ((resp[0] >> 2) & 0x03) as usize } else { 0 };
            return Ok(resp[4..8 - n].to_vec());
        }
        let expected = size_set.then(|| u32::from_le_bytes(resp[4..8].try_into().unwrap()) as usize);
        let mut data = Vec::new();
        let mut toggle = 0;
        loop {
            let resp = t.request([(CCS_UPLOAD_SEGMENT << 5) | (toggle << 4), 0, 0, 0, 0, 0, 0, 0])?;
            t.expect(&resp, SCS_UPLOAD_SEGMENT)?;
            t.expect_toggle(&resp, toggle)?;
            let n = ((resp[0] >> 1) & 0x07) as usize;
            data.extend_from_slice(&resp[1..8 - n]);
            if resp[0] & 0x01 != 0 {
                break;
            }
            toggle ^= 1;
        }
        match expected {
            Some(len) if len != data.len() => Err(SdoError::Other(format!(
                "Segmented upload size mismatch: got {}, expected {len}",
                data.len()
            ))),
            _ => Ok(data),
        }
    }

    /// Writes an object into the remote node's object dictionary.
    pub fn download(&self, node: u8, index: u16, sub: u8, data: &[u8]) -> Result<(), SdoError> {
        let _lock = self.transfer.lock().unwrap();
        let t = self.begin(node, index, sub)?;
        if (1..=4).contains(&data.len()) {
            let cs = (CCS_DOWNLOAD_INITIATE << 5) | (((4 - data.len()) as u8) << 2) | 0x03;
            let mut tail = [0; 4];
            tail[..data.len()].copy_from_slice(data);
            let resp = t.request(t.initiate(cs, tail))?;
            return t.expect(&resp, SCS_DOWNLOAD_INITIATE);
        }
        let cs = (CCS_DOWNLOAD_INITIATE << 5) | 0x01; // segmented, size indicated
        let resp = t.request(t.initiate(cs, (data.len() as u32).to_le_bytes()))?;
        t.expect(&resp, SCS_DOWNLOAD_INITIATE)?;
        let mut toggle = 0;
        let mut offset = 0;
        loop {
            let chunk = &data[offset..(offset + 7).min(data.len())];
            offset += chunk.len();
            let last = offset >= data.len();
            let mut req = [0u8; 8];
            req[0] = (CCS_DOWNLOAD_SEGMENT << 5) | (toggle << 4) | (((7 - chunk.len()) as u8) << 1) | last as u8;
            req[1..1 + chunk.len()].copy_from_slice(chunk);
            let resp = t.request(req)?;
            t.expect(&resp, SCS_DOWNLOAD_SEGMENT)?;
            t.expect_toggle(&resp, toggle)?;
            if last {
                return Ok(());
            }
            toggle ^= 1;
        }
    }
}
