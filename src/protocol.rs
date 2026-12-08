//! Pure CANopen (CiA 301) helpers: COB-IDs, data types, frame classification.

use serde::{Deserialize, Serialize};

/// NMT module control (master -> all).
pub const NMT: u16 = 0x000;
/// SYNC object.
pub const SYNC: u16 = 0x080;
/// Emergency base, + node-ID (same base as SYNC: node-ID 0 is SYNC).
pub const EMCY: u16 = 0x080; // + node id
/// TIME stamp object.
pub const TIME: u16 = 0x100;
/// TPDO1..4 base COB-IDs, + node-ID.
pub const TPDO_BASE: [u16; 4] = [0x180, 0x280, 0x380, 0x480];
/// RPDO1..4 base COB-IDs, + node-ID.
pub const RPDO_BASE: [u16; 4] = [0x200, 0x300, 0x400, 0x500];
/// SDO responses (server -> client) base, + node-ID.
pub const SDO_TX: u16 = 0x580; // server -> client
/// SDO requests (client -> server) base, + node-ID.
pub const SDO_RX: u16 = 0x600; // client -> server
/// NMT error control (heartbeat, boot-up) base, + node-ID.
pub const HEARTBEAT: u16 = 0x700;

/// NMT command names and specifiers, in menu order.
pub const NMT_COMMANDS: [(&str, u8); 5] = [
    ("Start", 0x01),
    ("Stop", 0x02),
    ("Pre-operational", 0x80),
    ("Reset node", 0x81),
    ("Reset comm", 0x82),
];

/// Name of a heartbeat NMT state, hex for unknown values.
pub fn nmt_state_name(state: u8) -> String {
    match state {
        0x00 => "Boot-up".into(),
        0x04 => "Stopped".into(),
        0x05 => "Operational".into(),
        0x7F => "Pre-operational".into(),
        s => format!("0x{s:02X}"),
    }
}

/// Meaning of an SDO abort code (CiA 301 table).
pub fn abort_text(code: u32) -> &'static str {
    match code {
        0x0503_0000 => "Toggle bit not alternated",
        0x0504_0000 => "SDO protocol timed out",
        0x0504_0001 => "Client/server command specifier not valid or unknown",
        0x0504_0002 => "Invalid block size",
        0x0504_0003 => "Invalid sequence number",
        0x0504_0004 => "CRC error",
        0x0504_0005 => "Out of memory",
        0x0601_0000 => "Unsupported access to an object",
        0x0601_0001 => "Attempt to read a write only object",
        0x0601_0002 => "Attempt to write a read only object",
        0x0602_0000 => "Object does not exist in the object dictionary",
        0x0604_0041 => "Object cannot be mapped to the PDO",
        0x0604_0042 => "Number and length of objects to be mapped would exceed PDO length",
        0x0604_0043 => "General parameter incompatibility reason",
        0x0604_0047 => "General internal incompatibility in the device",
        0x0606_0000 => "Access failed due to a hardware error",
        0x0607_0010 => "Data type does not match, length of service parameter does not match",
        0x0607_0012 => "Data type does not match, length of service parameter too high",
        0x0607_0013 => "Data type does not match, length of service parameter too low",
        0x0609_0011 => "Sub-index does not exist",
        0x0609_0030 => "Invalid value for parameter",
        0x0609_0031 => "Value of parameter written too high",
        0x0609_0032 => "Value of parameter written too low",
        0x0609_0036 => "Maximum value is less than minimum value",
        0x060A_0023 => "Resource not available: SDO connection",
        0x0800_0000 => "General error",
        0x0800_0020 => "Data cannot be transferred or stored to the application",
        0x0800_0021 => "Data cannot be transferred or stored to the application because of local control",
        0x0800_0022 => "Data cannot be transferred or stored to the application because of the present device state",
        0x0800_0023 => "Object dictionary dynamic generation fails or no object dictionary is present",
        0x0800_0024 => "No data available",
        _ => "Unknown abort code",
    }
}

/// Serialized with the names the Python version used, so old workspaces still load.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataType {
    #[serde(rename = "UNSIGNED8")]
    U8,
    #[serde(rename = "UNSIGNED16")]
    U16,
    #[serde(rename = "UNSIGNED32")]
    U32,
    #[serde(rename = "UNSIGNED64")]
    U64,
    #[serde(rename = "INTEGER8")]
    I8,
    #[serde(rename = "INTEGER16")]
    I16,
    #[serde(rename = "INTEGER32")]
    I32,
    #[serde(rename = "INTEGER64")]
    I64,
    #[serde(rename = "REAL32")]
    F32,
    #[serde(rename = "REAL64")]
    F64,
    #[serde(rename = "VISIBLE_STRING")]
    Str,
    #[serde(rename = "OCTET_STRING", alias = "OCTET_STRING (hex)")]
    Hex,
}

use DataType::*;

impl DataType {
    /// Every type, in menu order.
    pub const ALL: [DataType; 12] = [U8, U16, U32, U64, I8, I16, I32, I64, F32, F64, Str, Hex];

    /// CiA 301 name, e.g. "UNSIGNED16".
    pub fn name(self) -> &'static str {
        match self {
            U8 => "UNSIGNED8",
            U16 => "UNSIGNED16",
            U32 => "UNSIGNED32",
            U64 => "UNSIGNED64",
            I8 => "INTEGER8",
            I16 => "INTEGER16",
            I32 => "INTEGER32",
            I64 => "INTEGER64",
            F32 => "REAL32",
            F64 => "REAL64",
            Str => "VISIBLE_STRING",
            Hex => "OCTET_STRING",
        }
    }

    /// Byte size of fixed-size types; None for strings.
    pub fn size(self) -> Option<usize> {
        match self {
            U8 | I8 => Some(1),
            U16 | I16 => Some(2),
            U32 | I32 | F32 => Some(4),
            U64 | I64 | F64 => Some(8),
            Str | Hex => None,
        }
    }

    fn signed(self) -> bool {
        matches!(self, I8 | I16 | I32 | I64)
    }
}

/// Bytes as "01 AB".
pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// "01 02 a0", "0102A0", "01,02,0xA0" -> [1, 2, 0xA0].
pub fn parse_hex_bytes(text: &str) -> Result<Vec<u8>, String> {
    let joined: String = text
        .replace("0x", "")
        .replace("0X", "")
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',')
        .collect();
    if joined.len() % 2 == 1 {
        return Err("Hex data must have an even number of digits".into());
    }
    (0..joined.len())
        .step_by(2)
        .map(|i| {
            joined
                .get(i..i + 2)
                .and_then(|s| u8::from_str_radix(s, 16).ok())
                .ok_or_else(|| format!("Invalid hex data: {text:?}"))
        })
        .collect()
}

/// Integer with optional sign and 0x / 0o / 0b prefix (like Python's int(text, 0)).
pub fn parse_int(text: &str) -> Result<i128, String> {
    let t = text.trim().replace('_', "");
    let (neg, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(&t)),
    };
    let lower = body.to_ascii_lowercase();
    let (radix, digits) = match lower.get(..2) {
        Some("0x") => (16, &lower[2..]),
        Some("0o") => (8, &lower[2..]),
        Some("0b") => (2, &lower[2..]),
        _ => (10, &lower[..]),
    };
    // from_str_radix accepts a sign of its own: reject it so "--1" or "0x-1" fail
    if digits.starts_with(['+', '-']) {
        return Err(format!("Invalid number: {text:?}"));
    }
    let v = i128::from_str_radix(digits, radix).map_err(|_| format!("Invalid number: {text:?}"))?;
    Ok(if neg { -v } else { v })
}

/// User text -> little-endian bytes for `dtype`, range-checked. Strings must be Latin-1.
pub fn encode_value(dtype: DataType, text: &str) -> Result<Vec<u8>, String> {
    match dtype {
        Str => text
            .chars()
            .map(|c| u8::try_from(u32::from(c)).map_err(|_| format!("{c:?} is not a Latin-1 character")))
            .collect(),
        Hex => parse_hex_bytes(text),
        F32 | F64 => {
            let v: f64 = text.trim().parse().map_err(|_| format!("Invalid number: {text:?}"))?;
            if dtype == F64 {
                return Ok(v.to_le_bytes().to_vec());
            }
            let f = v as f32;
            if f.is_infinite() && v.is_finite() {
                return Err(format!("Value out of range for {}", dtype.name()));
            }
            Ok(f.to_le_bytes().to_vec())
        }
        _ => {
            let v = parse_int(text)?;
            let bits = dtype.size().unwrap() as u32 * 8;
            let (lo, hi) = if dtype.signed() {
                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
            } else {
                (0, (1i128 << bits) - 1)
            };
            if v < lo || v > hi {
                return Err(format!("Value out of range for {}", dtype.name()));
            }
            Ok(v.to_le_bytes()[..bits as usize / 8].to_vec())
        }
    }
}

/// Python's "%g": 6 significant digits, trailing zeros removed.
pub fn fmt_g(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf" } else { "-inf" }.into();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.into();
    }
    fn trim(s: &str) -> &str {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.')
        } else {
            s
        }
    }
    let sci = format!("{v:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exp.abs())
    } else {
        trim(&format!("{v:.*}", (5 - exp) as usize)).to_string()
    }
}

fn int_value(dtype: DataType, raw: &[u8]) -> i128 {
    let mut buf = [0u8; 8];
    buf[..raw.len()].copy_from_slice(raw);
    let u = u64::from_le_bytes(buf);
    if dtype.signed() {
        let shift = 64 - raw.len() * 8;
        (((u << shift) as i64) >> shift) as i128
    } else {
        u as i128
    }
}

fn number(dtype: DataType, raw: &[u8]) -> f64 {
    match dtype {
        F32 => f32::from_le_bytes(raw.try_into().unwrap()) as f64,
        F64 => f64::from_le_bytes(raw.try_into().unwrap()),
        _ => int_value(dtype, raw) as f64,
    }
}

/// Bytes -> display text; unsigned values also show hex ("4660 (0x1234)").
pub fn decode_value(dtype: DataType, data: &[u8]) -> Result<String, String> {
    let Some(size) = dtype.size() else {
        return Ok(match dtype {
            Str => data
                .iter()
                .map(|&b| b as char)
                .collect::<String>()
                .trim_end_matches('\0')
                .to_string(),
            _ => hex(data),
        });
    };
    if data.len() < size {
        return Err(format!(
            "{} byte(s) received, {} needs {size}",
            data.len(),
            dtype.name()
        ));
    }
    let raw = &data[..size];
    Ok(match dtype {
        F32 | F64 => fmt_g(number(dtype, raw)),
        U8 | U16 | U32 | U64 => {
            let v = int_value(dtype, raw);
            format!("{v} (0x{v:0width$X})", width = size * 2)
        }
        _ => int_value(dtype, raw).to_string(),
    })
}

/// Plain numeric value of a read, for plotting. None for string types or short data.
pub fn decode_numeric(dtype: DataType, data: &[u8]) -> Option<f64> {
    let size = dtype.size()?;
    (data.len() >= size).then(|| number(dtype, &data[..size]))
}

/// How to read or write a byte range of a PDO.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Unsigned,
    Signed,
    Float,
}

/// Value of `len` bytes of `data` from byte `start`, for plotting part of a PDO.
/// Ok(None) if the frame is too short.
pub fn decode_field(
    data: &[u8],
    start: usize,
    len: usize,
    kind: FieldKind,
    big_endian: bool,
) -> Result<Option<f64>, String> {
    if kind == FieldKind::Float && len != 4 && len != 8 {
        return Err("Float needs 4 or 8 bytes".into());
    }
    if len == 0 || len > 8 || start + len > data.len() {
        return Ok(None);
    }
    let mut raw = data[start..start + len].to_vec();
    if big_endian {
        raw.reverse();
    }
    Ok(Some(match kind {
        FieldKind::Float if len == 4 => number(F32, &raw),
        FieldKind::Float => number(F64, &raw),
        FieldKind::Signed => int_value(I64, &raw) as f64,
        FieldKind::Unsigned => int_value(U64, &raw) as f64,
    }))
}

/// Writes `v` into `len` bytes of `data` from byte `start` (the inverse of `decode_field`).
/// Integers are rounded and clamped to what the field can hold.
pub fn encode_field(
    data: &mut [u8],
    start: usize,
    len: usize,
    kind: FieldKind,
    big_endian: bool,
    v: f64,
) -> Result<(), String> {
    if kind == FieldKind::Float && len != 4 && len != 8 {
        return Err("Float needs 4 or 8 bytes".into());
    }
    if len == 0 || len > 8 || start + len > data.len() {
        return Err(format!(
            "{len} byte(s) from byte {start} don't fit in {} data bytes",
            data.len()
        ));
    }
    let mut raw = match kind {
        FieldKind::Float if len == 4 => (v as f32).to_le_bytes().to_vec(),
        FieldKind::Float => v.to_le_bytes().to_vec(),
        _ => {
            let bits = len as u32 * 8;
            let (lo, hi) = if kind == FieldKind::Signed {
                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
            } else {
                (0, (1i128 << bits) - 1)
            };
            (v.round() as i128).clamp(lo, hi).to_le_bytes()[..len].to_vec()
        }
    };
    if big_endian {
        raw.reverse();
    }
    data[start..start + len].copy_from_slice(&raw);
    Ok(())
}

/// Human readable name of a COB-ID in the predefined connection set.
pub fn describe_cob_id(cob_id: u16) -> String {
    match cob_id {
        NMT => return "NMT".into(),
        SYNC => return "SYNC".into(),
        TIME => return "TIME".into(),
        _ => {}
    }
    let (func, node) = (cob_id & 0x780, cob_id & 0x7F);
    let name = match func {
        _ if node == 0 => None,
        0x080 => Some("EMCY"),
        0x180 => Some("TPDO1"),
        0x200 => Some("RPDO1"),
        0x280 => Some("TPDO2"),
        0x300 => Some("RPDO2"),
        0x380 => Some("TPDO3"),
        0x400 => Some("RPDO3"),
        0x480 => Some("TPDO4"),
        0x500 => Some("RPDO4"),
        0x580 => Some("SDO tx"),
        0x600 => Some("SDO rx"),
        0x700 => Some("NMT EC"),
        _ => None,
    };
    name.map_or("?".into(), |n| format!("{n} ({node})"))
}

/// Node-ID of a node-specific COB-ID (EMCY, PDO, SDO, NMT EC); None for NMT, SYNC, TIME and the rest.
pub fn node_of(cob_id: u16) -> Option<u8> {
    let node = (cob_id & 0x7F) as u8;
    (node != 0 && matches!(cob_id & 0x780, 0x080 | 0x180..=0x600 | 0x700)).then_some(node)
}

/// True for TPDO1..4 / RPDO1..4 COB-IDs of nodes 1..127.
pub fn is_pdo(cob_id: u16) -> bool {
    let func = cob_id & 0x780;
    (TPDO_BASE.contains(&func) || RPDO_BASE.contains(&func)) && cob_id & 0x7F != 0
}

/// True for an EMCY frame reporting an active error, or an SDO abort.
pub fn is_error_frame(cob_id: u16, data: &[u8]) -> bool {
    match cob_id & 0x780 {
        EMCY => data.len() >= 2 && (data[0] != 0 || data[1] != 0),
        SDO_TX | SDO_RX => data.first() == Some(&0x80),
        _ => false,
    }
}

/// (COB-ID, data) of an NMT command; node 0 = all nodes.
pub fn nmt_frame(command: u8, node_id: u8) -> (u16, [u8; 2]) {
    (NMT, [command, node_id & 0x7F])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs() {
        assert_eq!(encode_value(U16, "0x1234").unwrap(), [0x34, 0x12]);
        assert_eq!(encode_value(I8, "-1").unwrap(), [0xFF]);
        assert_eq!(encode_value(I16, "-32768").unwrap(), [0x00, 0x80]);
        assert_eq!(encode_value(U64, "18446744073709551615").unwrap(), [0xFF; 8]);
        assert_eq!(decode_value(F32, &encode_value(F32, "1.5").unwrap()).unwrap(), "1.5");
        assert_eq!(decode_value(Str, b"abc\0").unwrap(), "abc");
        assert_eq!(decode_value(U16, &[0x34, 0x12]).unwrap(), "4660 (0x1234)");
        assert_eq!(decode_value(I32, &[0xFE, 0xFF, 0xFF, 0xFF]).unwrap(), "-2");
        assert_eq!(decode_value(Hex, &[1, 0xAB]).unwrap(), "01 AB");
        assert!(decode_value(U32, &[1, 2]).is_err());
        assert_eq!(parse_hex_bytes("01 02,0xA0").unwrap(), [1, 2, 0xA0]);
        assert!(parse_hex_bytes("123").is_err());
        assert!(parse_hex_bytes("zz").is_err());
        assert!(encode_value(U8, "256").is_err());
        assert!(encode_value(I8, "-129").is_err());
        assert!(encode_value(U8, "-1").is_err());
        assert!(encode_value(F32, "1e40").is_err());
        assert!(encode_value(Str, "€").is_err());
        assert_eq!(parse_int("0b101").unwrap(), 5);
        assert_eq!(parse_int(" -0x10 ").unwrap(), -16);
        assert!(parse_int("0x-1").is_err());
        assert_eq!(describe_cob_id(0x185), "TPDO1 (5)");
        assert_eq!(describe_cob_id(0x605), "SDO rx (5)");
        assert_eq!(describe_cob_id(0x180), "?");
        assert_eq!(nmt_frame(0x01, 5), (0, [0x01, 0x05]));
        assert!(is_pdo(0x203) && !is_pdo(0x200) && !is_pdo(0x583));
        assert!(is_error_frame(0x585, &[0x80, 0, 0, 0, 0, 0, 0, 0]));
        assert!(is_error_frame(0x085, &[0x10, 0x00]) && !is_error_frame(0x085, &[0, 0]));
        assert_eq!(serde_json::from_str::<DataType>("\"OCTET_STRING (hex)\"").unwrap(), Hex);
    }

    #[test]
    fn g_format() {
        for (v, s) in [
            (1.5, "1.5"),
            (4660.0, "4660"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (123456.0, "123456"),
            (1234567.0, "1.23457e+06"),
            (999999.5, "1e+06"),
            (-2.25, "-2.25"),
            (1.0 / 3.0, "0.333333"),
        ] {
            assert_eq!(fmt_g(v), s, "{v}");
        }
    }

    #[test]
    fn fields() {
        let data = [0xFE, 0xFF, 0x34, 0x12, 0x00, 0x00, 0x80, 0x3F];
        let f = |s, l, k, be| decode_field(&data, s, l, k, be).unwrap();
        assert_eq!(f(0, 2, FieldKind::Unsigned, false), Some(65534.0));
        assert_eq!(f(0, 2, FieldKind::Signed, false), Some(-2.0));
        assert_eq!(f(2, 2, FieldKind::Unsigned, true), Some(0x3412 as f64));
        assert_eq!(f(2, 3, FieldKind::Unsigned, false), Some(0x1234 as f64));
        assert_eq!(f(4, 4, FieldKind::Float, false), Some(1.0));
        assert_eq!(f(7, 1, FieldKind::Signed, false), Some(63.0));
        assert_eq!(f(6, 4, FieldKind::Unsigned, false), None);
        assert!(decode_field(&data, 0, 2, FieldKind::Float, false).is_err());

        let enc = |s, l, k, be, v| {
            let mut d = [0u8; 8];
            encode_field(&mut d, s, l, k, be, v).map(|()| d)
        };
        assert_eq!(enc(0, 2, FieldKind::Signed, false, -2.0).unwrap()[..2], [0xFE, 0xFF]);
        assert_eq!(
            enc(2, 2, FieldKind::Unsigned, true, 4660.4).unwrap()[2..4],
            [0x12, 0x34]
        ); // rounded
        assert_eq!(enc(0, 1, FieldKind::Unsigned, false, 300.0).unwrap()[0], 255); // clamped
        assert_eq!(enc(0, 1, FieldKind::Signed, false, -300.0).unwrap()[0], 0x80);
        assert_eq!(enc(4, 4, FieldKind::Float, false, 1.0).unwrap()[4..], data[4..]);
        assert!(enc(0, 2, FieldKind::Float, false, 1.0).is_err());
        assert!(enc(6, 4, FieldKind::Unsigned, false, 1.0).is_err());
        for (s, l, k, be, v) in [
            (0, 3, FieldKind::Signed, true, -1234.0),
            (0, 8, FieldKind::Float, false, 0.1),
        ] {
            assert_eq!(decode_field(&enc(s, l, k, be, v).unwrap(), s, l, k, be), Ok(Some(v)));
        }
    }
}
