//! Frame filter for the trace and the trace log: space-separated terms, case-insensitive.
//!
//! - `185`, `0x185`: COB-ID (hex); `180-1FF`: COB-ID range
//! - `sdo`, `tpdo1`, `emcy`, `sync`...: part of the frame type, spaces dropped ("SDO tx" = `sdotx`,
//!   heartbeat "NMT EC" = `nmtec`)
//! - `node:5`, `node:1-10`: node-ID (decimal)
//! - `rx`, `tx`: direction; `err`: EMCY errors and SDO aborts
//! - `data:2B1760`: data contains these bytes (hex)
//! - `-term` or `!term`: hide frames that match it
//!
//! Terms of the same kind match any, kinds must all match: `rx sdo node:5 -err` = received SDO frames of
//! node 5 that aren't aborts.

use std::sync::LazyLock;

use crate::bus::Frame;
use crate::protocol::{describe_cob_id, is_error_frame, parse_hex_bytes};

/// The syntax, for a tooltip.
pub const FILTER_HELP: &str = "185, 180-1FF: COB-ID, range (hex)
sdo, tpdo1, emcy, nmtec, sync: frame type
node:5, node:1-10: node-ID
rx, tx: direction
err: EMCY errors and SDO aborts
data:2B17: data contains these bytes
-sdo: hide matches
Same kind: any matches. Different kinds: all must.";

#[derive(Debug)]
enum Term {
    /// COB-ID range and/or type name fragment.
    Id(Option<(u16, u16)>, Option<String>),
    Node(u16, u16),
    Rx(bool),
    Err,
    Data(Vec<u8>),
}

impl Term {
    /// Terms in the same group are OR'ed, groups AND'ed.
    fn group(&self) -> usize {
        match self {
            Term::Id(..) => 0,
            Term::Node(..) => 1,
            Term::Rx(_) => 2,
            Term::Err => 3,
            Term::Data(_) => 4,
        }
    }

    fn hits_cob(&self, cob: u16) -> bool {
        match self {
            Term::Id(range, name) => {
                range.is_some_and(|(lo, hi)| (lo..=hi).contains(&cob))
                    || name
                        .as_ref()
                        .is_some_and(|n| TYPE_NAMES[cob as usize].contains(n.as_str()))
            }
            Term::Node(lo, hi) => (*lo..=*hi).contains(&(cob & 0x7F)),
            _ => false,
        }
    }

    fn hits_frame(&self, f: &Frame) -> bool {
        match self {
            Term::Rx(rx) => f.rx == *rx,
            Term::Err => is_error_frame(f.cob_id, &f.data),
            Term::Data(bytes) => f.data.windows(bytes.len()).any(|w| w == bytes),
            _ => false,
        }
    }
}

/// Frame type per COB-ID without the node-ID, uppercased, no spaces: "TPDO1", "SDOTX", "NMTEC".
static TYPE_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    (0..0x800)
        .map(|cob| {
            let name = describe_cob_id(cob);
            name.split(" (")
                .next()
                .unwrap_or_default()
                .to_uppercase()
                .replace(' ', "")
        })
        .collect()
});

/// Every negated term misses and, per group with plain terms, at least one of them hits.
fn eval<'a>(terms: impl IntoIterator<Item = &'a (bool, Term)>, hit: impl Fn(&Term) -> bool) -> bool {
    let mut groups = [None::<bool>; 5];
    for (not, t) in terms {
        let h = hit(t);
        if *not {
            if h {
                return false;
            }
        } else {
            let g = &mut groups[t.group()];
            *g = Some(g.unwrap_or(false) || h);
        }
    }
    groups.iter().all(|g| *g != Some(false))
}

/// `lo-hi` or a single number (`lo == hi`).
fn range(text: &str, num: impl Fn(&str) -> Option<u16>) -> Option<(u16, u16)> {
    let (lo, hi) = match text.split_once('-') {
        Some((a, b)) => (num(a)?, num(b)?),
        None => (num(text)?, num(text)?),
    };
    (lo <= hi).then_some((lo, hi))
}

/// One term, uppercased and without its `-`/`!`.
fn parse_term(t: &str) -> Option<Term> {
    if let Some(v) = t.strip_prefix("NODE:") {
        let (lo, hi) = range(v, |s| s.parse().ok())?;
        return (hi <= 127).then_some(Term::Node(lo, hi));
    }
    if let Some(v) = t.strip_prefix("DATA:") {
        return parse_hex_bytes(v).ok().filter(|b| !b.is_empty()).map(Term::Data);
    }
    match t {
        "RX" => return Some(Term::Rx(true)),
        "TX" => return Some(Term::Rx(false)),
        "ERR" => return Some(Term::Err),
        _ => {}
    }
    let hex = |s: &str| u16::from_str_radix(s.strip_prefix("0X").unwrap_or(s), 16).ok();
    let cob = range(t, hex).filter(|&(_, hi)| hi <= 0x7FF);
    if t.contains('-') {
        return cob.map(|r| Term::Id(Some(r), None));
    }
    // Words like "SDO" and "EC" are type names too; "185" and "0x185" are only COB-IDs
    let name = (!t.starts_with("0X") && t.contains(|c: char| c.is_ascii_alphabetic() || c == '?')).then(|| t.into());
    (cob.is_some() || name.is_some()).then_some(Term::Id(cob, name))
}

#[derive(Debug, Default)]
pub struct FrameFilter {
    /// Per COB-ID: passes the COB-ID, type and node terms. Empty when there are none.
    cobs: Vec<bool>,
    /// Direction, error and data terms, checked per frame.
    terms: Vec<(bool, Term)>,
}

impl FrameFilter {
    /// Err names the first term that doesn't parse. An empty text matches every frame.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (mut by_cob, mut terms) = (Vec::new(), Vec::new());
        for token in text.split_whitespace() {
            let up = token.to_uppercase();
            let (not, t) = match up.strip_prefix(['-', '!']) {
                Some(t) => (true, t),
                None => (false, up.as_str()),
            };
            let term = parse_term(t).ok_or_else(|| format!("Filter: can't read \"{token}\""))?;
            match term {
                Term::Id(..) | Term::Node(..) => by_cob.push((not, term)),
                _ => terms.push((not, term)),
            }
        }
        let cobs = if by_cob.is_empty() {
            Vec::new()
        } else {
            (0..0x800).map(|cob| eval(&by_cob, |t| t.hits_cob(cob))).collect()
        };
        Ok(Self { cobs, terms })
    }

    pub fn matches(&self, f: &Frame) -> bool {
        (self.cobs.is_empty() || self.cobs.get(f.cob_id as usize) == Some(&true))
            && eval(&self.terms, |t| t.hits_frame(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(cob_id: u16, data: &[u8], rx: bool) -> Frame {
        Frame {
            ts: 0.0,
            cob_id,
            data: data.to_vec(),
            rx,
            rtr: false,
        }
    }

    #[test]
    fn filter_terms() {
        let frames = [
            frame(0x000, &[1, 5], false),                  // 0 NMT
            frame(0x080, &[], false),                      // 1 SYNC
            frame(0x185, &[1, 2, 3], true),                // 2 TPDO1 node 5
            frame(0x605, &[0x40, 0x17, 0x10, 0], false),   // 3 SDO rx node 5
            frame(0x585, &[0x80, 0x17, 0x10, 0, 0], true), // 4 SDO abort from node 5
            frame(0x705, &[5], true),                      // 5 heartbeat node 5
            frame(0x0A3, &[0x10, 0x81, 1], true),          // 6 EMCY node 0x23
            frame(0x583, &[0x4B, 0x17, 0x10, 0, 1], true), // 7 SDO tx node 3
            frame(0x7E5, &[], true),                       // 8 LSS, no type name
        ];
        let hits = |text: &str| -> Vec<usize> {
            let filter = FrameFilter::parse(text).unwrap();
            (0..frames.len()).filter(|&i| filter.matches(&frames[i])).collect()
        };
        assert_eq!(hits(""), (0..9).collect::<Vec<_>>());
        assert_eq!(hits("185"), [2]);
        assert_eq!(hits("0x185 0X705"), [2, 5]);
        assert_eq!(hits("580-5FF"), [4, 7]);
        assert_eq!(hits("sdo"), [3, 4, 7]);
        assert_eq!(hits("SDOtx"), [4, 7]);
        assert_eq!(hits("nmt"), [0, 5]);
        assert_eq!(hits("nmtec"), [5]);
        assert_eq!(hits("?"), [8]);
        assert_eq!(hits("node:5"), [2, 3, 4, 5]);
        assert_eq!(hits("node:3-5 sdo"), [3, 4, 7]); // different kinds: both must match
        assert_eq!(hits("rx sdo"), [4, 7]);
        assert_eq!(hits("rx tx"), (0..9).collect::<Vec<_>>());
        assert_eq!(hits("err"), [4, 6]);
        assert_eq!(hits("-err sdo"), [3, 7]);
        assert_eq!(hits("!sync -nmt -?"), [2, 3, 4, 6, 7]);
        assert_eq!(hits("data:1710"), [3, 4, 7]);
        assert_eq!(hits("data:17,10 -data:0001"), [3, 4]);
        assert_eq!(hits("EC"), [5]); // hex and a type name: no frame with COB-ID 0x0EC here
        for bad in [
            "node:200", "node:x", "data:zz", "data:", "800", "5FF-580", "1-", "-", "0x", "12345",
        ] {
            assert!(FrameFilter::parse(bad).is_err(), "{bad:?}");
        }
    }
}
