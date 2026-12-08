//! Cyclic PDOs, SDOs and SYNC, timed on their own thread so they keep their period while the UI thread is
//! busy or blocked (macOS stops the main thread while a window is dragged).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use super::{PdoPattern, Request, SDO_WORKER_STOPPED};
use crate::bus::{CanBus, now};
use crate::protocol::SYNC;

/// Which cyclic thing a timer runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Pdo(u64),
    Sdo(u64),
    Sync,
}

/// What a timer sends each period.
pub enum Job {
    /// Frame n is `pattern` at n × period, n counting from `count`.
    Pdo {
        cob: u16,
        data: Vec<u8>,
        pattern: PdoPattern,
        count: u64,
    },
    /// Queues `req` on the SDO worker, skipping periods while the last one is queued or in flight.
    Sdo {
        req: Request,
        requests: Sender<Request>,
    },
    Sync,
}

/// What the thread reports back.
pub enum Event {
    /// Cyclic PDO `id` sent `data` at Unix time `ts`.
    Sent(u64, f64, Vec<u8>),
    /// The timer stopped after this error.
    Stopped(Key, String),
}

enum Cmd {
    Start(Key, u64, Job),
    Stop(Key),
}

struct Timer {
    key: Key,
    period: Duration,
    next: Instant,
    job: Job,
}

/// Handle to the timer thread; dropping it ends the thread.
pub struct Ticker(Sender<Cmd>);

impl Ticker {
    pub fn start(bus: Arc<CanBus>) -> (Self, Receiver<Event>) {
        let (cmds, queue) = channel();
        let (events, rx) = channel();
        std::thread::spawn(move || run(&bus, &queue, &events));
        (Self(cmds), rx)
    }

    /// Starts `key` (restarts it if running): first due one period from now.
    pub fn start_job(&self, key: Key, period_ms: u64, job: Job) {
        let _ = self.0.send(Cmd::Start(key, period_ms.max(1), job));
    }

    pub fn stop(&self, key: Key) {
        let _ = self.0.send(Cmd::Stop(key));
    }
}

fn run(bus: &CanBus, queue: &Receiver<Cmd>, events: &Sender<Event>) {
    let mut timers: Vec<Timer> = Vec::new();
    loop {
        let cmd = match timers.iter().map(|t| t.next).min() {
            Some(next) => queue.recv_timeout(next.saturating_duration_since(Instant::now())),
            None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match cmd {
            Ok(Cmd::Start(key, period_ms, job)) => {
                timers.retain(|t| t.key != key);
                let period = Duration::from_millis(period_ms);
                timers.push(Timer {
                    key,
                    period,
                    next: Instant::now() + period,
                    job,
                });
                continue;
            }
            Ok(Cmd::Stop(key)) => {
                timers.retain(|t| t.key != key);
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        timers.retain_mut(|t| {
            if now < t.next {
                return true;
            }
            t.next += t.period;
            if t.next <= now {
                t.next = now + t.period; // fell behind: don't burst
            }
            match fire(bus, t) {
                Ok(event) => {
                    if let Some(e) = event {
                        let _ = events.send(e);
                    }
                    true
                }
                Err(e) => {
                    let _ = events.send(Event::Stopped(t.key, e));
                    false
                }
            }
        });
    }
}

fn fire(bus: &CanBus, t: &mut Timer) -> Result<Option<Event>, String> {
    match &mut t.job {
        Job::Pdo {
            cob,
            data,
            pattern,
            count,
        } => {
            let frame = pattern.frame(data, *count * t.period.as_millis() as u64)?;
            bus.send(*cob, &frame, false)?;
            *count += 1;
            let Key::Pdo(id) = t.key else {
                unreachable!("PDO job under {:?}", t.key)
            };
            Ok(Some(Event::Sent(id, now(), frame)))
        }
        Job::Sdo { req, requests } => {
            let busy: &AtomicBool = req.busy.get_or_insert_with(Default::default);
            if !busy.swap(true, Ordering::Relaxed) {
                requests.send(req.clone()).map_err(|_| SDO_WORKER_STOPPED.to_string())?;
            }
            Ok(None)
        }
        Job::Sync => bus.send(SYNC, &[], false).map(|()| None),
    }
}
