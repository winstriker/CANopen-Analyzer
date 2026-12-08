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
//!
//! `FilterForm` is what the filter window sets (message IDs, direction, errors, data, plus this text); it compiles
//! into a `FrameFilter`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::{Deserialize, Deserializer, Serialize};

use crate::bus::Frame;
use crate::protocol::{describe_cob_id, is_error_frame, node_of, parse_hex_bytes};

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

/// The trace's or a log session's filter, as set in the filter window; saved in the workspace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterForm {
    /// Message IDs: true = all pass but those in `except`, false = only those in `except` pass.
    /// So IDs not seen yet pass after "all" and don't after "none".
    pub all_ids: bool,
    pub except: BTreeSet<u16>,
    pub rx: bool,
    pub tx: bool,
    /// Only EMCY errors and SDO aborts.
    pub errors: bool,
    /// Hex bytes the data must contain.
    pub data: String,
    /// Filter text (syntax above), for what the boxes can't say.
    pub text: String,
}

impl Default for FilterForm {
    fn default() -> Self {
        Self {
            all_ids: true,
            except: BTreeSet::new(),
            rx: true,
            tx: true,
            errors: false,
            data: String::new(),
            text: String::new(),
        }
    }
}

impl FilterForm {
    pub fn id_on(&self, cob: u16) -> bool {
        self.all_ids != self.except.contains(&cob)
    }

    pub fn set_id(&mut self, cob: u16, on: bool) {
        if on == self.all_ids {
            self.except.remove(&cob);
        } else {
            self.except.insert(cob);
        }
    }

    /// All IDs (also those not seen yet) or none.
    pub fn set_all_ids(&mut self, on: bool) {
        self.all_ids = on;
        self.except.clear();
    }

    /// False when every frame passes.
    pub fn is_active(&self) -> bool {
        !(self.all_ids && self.except.is_empty() && self.rx && self.tx && !self.errors)
            || !self.data.trim().is_empty()
            || !self.text.trim().is_empty()
    }

    /// Err names what doesn't parse (data bytes or a text term).
    pub fn compile(&self) -> Result<FrameFilter, String> {
        let mut f = FrameFilter::parse(&self.text)?;
        if !(self.all_ids && self.except.is_empty()) {
            let cobs: Vec<bool> = (0..0x800).map(|cob| self.id_on(cob)).collect();
            f.cobs = match f.cobs.is_empty() {
                true => cobs,
                false => f.cobs.iter().zip(cobs).map(|(a, b)| *a && b).collect(),
            };
        }
        for (on, rx) in [(self.rx, true), (self.tx, false)] {
            if !on {
                f.terms.push((true, Term::Rx(rx)));
            }
        }
        if self.errors {
            f.terms.push((false, Term::Err));
        }
        let data = self.data.trim();
        if !data.is_empty() {
            let bytes = parse_hex_bytes(data).ok().filter(|b| !b.is_empty());
            f.terms
                .push((false, Term::Data(bytes.ok_or(format!("Data: can't read \"{data}\""))?)));
        }
        Ok(f)
    }

    /// One line for the log header and tooltips: "all frames", or what filters.
    pub fn summary(&self) -> String {
        let ids = || {
            self.except
                .iter()
                .map(|c| format!("{c:03X}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut parts = Vec::new();
        match (self.all_ids, self.except.is_empty()) {
            (true, true) => {}
            (true, false) => parts.push(format!("IDs except {}", ids())),
            (false, true) => parts.push("no IDs".into()),
            (false, false) => parts.push(format!("IDs {}", ids())),
        }
        match (self.rx, self.tx) {
            (true, true) => {}
            (true, false) => parts.push("Rx".into()),
            (false, true) => parts.push("Tx".into()),
            (false, false) => parts.push("no direction".into()),
        }
        if self.errors {
            parts.push("errors".into());
        }
        if !self.data.trim().is_empty() {
            parts.push(format!("data {}", self.data.trim()));
        }
        if !self.text.trim().is_empty() {
            parts.push(self.text.trim().into());
        }
        if parts.is_empty() {
            "all frames".into()
        } else {
            parts.join(", ")
        }
    }
}

/// Workspace field: a `FilterForm`, or the filter text older workspaces saved (loaded as `text`).
pub fn form_or_text<'de, D: Deserializer<'de>>(d: D) -> Result<FilterForm, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Form(FilterForm),
        Text(String),
    }
    Ok(match Saved::deserialize(d)? {
        Saved::Form(f) => f,
        Saved::Text(text) => FilterForm {
            text,
            ..Default::default()
        },
    })
}

/// COB-IDs grouped by node (None = not node-specific: NMT, SYNC, TIME...), sorted, the None group first.
pub fn id_groups(ids: impl IntoIterator<Item = u16>) -> Vec<(Option<u8>, Vec<u16>)> {
    let mut groups = BTreeMap::<Option<u8>, Vec<u16>>::new();
    for cob in ids {
        groups.entry(node_of(cob)).or_default().push(cob);
    }
    for v in groups.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    groups.into_iter().collect()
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

    #[test]
    fn filter_form() {
        let frames = [
            frame(0x000, &[1, 5], false),                  // 0 NMT
            frame(0x185, &[1, 2, 3], true),                // 1 TPDO1 node 5
            frame(0x585, &[0x80, 0x17, 0x10, 0, 0], true), // 2 SDO abort from node 5
            frame(0x605, &[0x40, 0x17, 0x10, 0], false),   // 3 SDO rx node 5
            frame(0x705, &[5], true),                      // 4 heartbeat node 5
        ];
        let hits = |form: &FilterForm| -> Vec<usize> {
            let filter = form.compile().unwrap();
            (0..frames.len()).filter(|&i| filter.matches(&frames[i])).collect()
        };
        let mut form = FilterForm::default();
        assert!(!form.is_active() && form.summary() == "all frames");
        assert_eq!(hits(&form), [0, 1, 2, 3, 4]);
        // Unchecked IDs are hidden, IDs not listed pass
        form.set_id(0x705, false);
        assert!(form.is_active() && !form.id_on(0x705) && form.id_on(0x123));
        assert_eq!(hits(&form), [0, 1, 2, 3]);
        // None, then two checked: only those
        form.set_all_ids(false);
        assert_eq!(hits(&form), Vec::<usize>::new());
        form.set_id(0x185, true);
        form.set_id(0x585, true);
        assert_eq!(hits(&form), [1, 2]);
        assert_eq!(form.summary(), "IDs 185 585");
        form.set_id(0x185, false);
        assert_eq!(form.except.iter().copied().collect::<Vec<_>>(), [0x585]);
        form.set_all_ids(true);
        // Direction, errors, data, text: all must pass
        form.tx = false;
        assert_eq!(hits(&form), [1, 2, 4]);
        form.errors = true;
        assert_eq!(hits(&form), [2]);
        form.errors = false;
        form.data = "17 10".into();
        assert_eq!(hits(&form), [2]);
        form.data.clear();
        form.text = "node:5 -sdo".into();
        assert_eq!(hits(&form), [1, 4]);
        form.set_id(0x185, false); // ANDed with the text's COB-ID terms
        assert_eq!(hits(&form), [4]);
        assert_eq!(form.summary(), "IDs except 185, Rx, node:5 -sdo");
        form.rx = false;
        assert_eq!(hits(&form), Vec::<usize>::new());
        form.data = "zz".into();
        assert_eq!(form.compile().err().unwrap(), "Data: can't read \"zz\"");
        form.data.clear();
        form.text = "node:".into();
        assert!(form.compile().is_err());

        // Grouped by node, broadcast IDs first
        assert_eq!(
            id_groups([0x705, 0x080, 0x185, 0x000, 0x183, 0x7E5, 0x0A3]),
            [
                (None, vec![0x000, 0x080, 0x7E5]),
                (Some(3), vec![0x183]),
                (Some(5), vec![0x185, 0x705]),
                (Some(0x23), vec![0x0A3]),
            ]
        );
        // Old workspaces saved the text only
        #[derive(Deserialize)]
        struct W {
            #[serde(deserialize_with = "form_or_text")]
            f: FilterForm,
        }
        let w: W = serde_json::from_str(r#"{"f": "sdo"}"#).unwrap();
        assert_eq!(w.f.text, "sdo");
        let w: W = serde_json::from_str(r#"{"f": {"all_ids": false, "except": [389]}}"#).unwrap();
        assert!(w.f.id_on(0x185) && !w.f.id_on(0x186) && w.f.rx);
    }
}
