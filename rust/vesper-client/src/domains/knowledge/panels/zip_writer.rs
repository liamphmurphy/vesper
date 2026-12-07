//! Pure-Rust IEEE 802.3 CRC-32, base64 codec, and standard ZIP archive framing
//! (Local File Header, Central Directory Header, End of Central Directory Record).

use serde::{Deserialize, Serialize};

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            if (c & 1) != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// Standard IEEE 802.3 CRC-32.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        let idx = ((crc ^ (byte as u32)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC_TABLE[idx];
    }
    crc ^ 0xFFFF_FFFF
}

/// Pure-Rust base64 encoder (RFC 4648 standard alphabet with `=` padding).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() {
            input[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < input.len() {
            input[i + 2] as u32
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// Pure-Rust base64 decoder (ignores ASCII whitespace).
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_string());
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.as_chunks::<4>().0 {
        let a = val(chunk[0]).ok_or_else(|| "invalid base64 byte".to_string())?;
        let b = val(chunk[1]).ok_or_else(|| "invalid base64 byte".to_string())?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]).ok_or_else(|| "invalid base64 byte".to_string())?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]).ok_or_else(|| "invalid base64 byte".to_string())?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct ZipEntryBytes {
    pub path: String,
    pub raw: Vec<u8>,
    /// Optional pre-compressed raw-DEFLATE (method 8) bytes; used only if strictly smaller than `raw`.
    pub deflated: Option<Vec<u8>>,
}

/// Builds a standard ZIP archive containing `entries` in order.
pub fn build_zip(entries: &[ZipEntryBytes]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();

    for entry in entries {
        let name_bytes = entry.path.as_bytes();
        let raw = &entry.raw;
        let crc = crc32(raw);
        let (method, payload): (u16, &[u8]) = match &entry.deflated {
            Some(c) if c.len() < raw.len() => (8, c.as_slice()),
            _ => (0, raw.as_slice()),
        };
        let local_offset = out.len() as u32;

        // Local file header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date (2022-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra length
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(payload);

        // Central directory header (PK\x01\x02)
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra length
        central.extend_from_slice(&0u16.to_le_bytes()); // comment length
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        central.extend_from_slice(&0u32.to_le_bytes()); // external attributes
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory record (PK\x05\x06)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // central dir disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length
    out
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Crc32Input {
    data_base64: String,
}

#[derive(Debug, Clone, Serialize)]
struct Crc32Output {
    crc32: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZipEntryJson {
    path: String,
    data_base64: String,
    #[serde(default)]
    deflated_base64: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ZipArchiveInput {
    entries: Vec<ZipEntryJson>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ZipArchiveOutput {
    archive_base64: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "zip.crc32" => {
            let input: Crc32Input = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let bytes = base64_decode(&input.data_base64)?;
            let out = Crc32Output {
                crc32: crc32(&bytes),
            };
            serde_json::to_string(&out).map_err(|e| e.to_string())
        }
        "zip.archive" => {
            let input: ZipArchiveInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let mut entries = Vec::with_capacity(input.entries.len());
            for e in input.entries {
                let raw = base64_decode(&e.data_base64)?;
                let deflated = match e.deflated_base64 {
                    Some(b64) => Some(base64_decode(&b64)?),
                    None => None,
                };
                entries.push(ZipEntryBytes {
                    path: e.path,
                    raw,
                    deflated,
                });
            }
            let archive = build_zip(&entries);
            let out = ZipArchiveOutput {
                archive_base64: base64_encode(&archive),
            };
            serde_json::to_string(&out).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown zip op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_ieee_standard_check_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0x0000_0000);
    }

    #[test]
    fn base64_roundtrips_all_padding_cases() {
        for sample in [
            b"".as_slice(),
            b"a",
            b"ab",
            b"abc",
            b"hello world!",
            &[0, 1, 2, 254, 255],
        ] {
            let enc = base64_encode(sample);
            let dec = base64_decode(&enc).unwrap();
            assert_eq!(dec, sample);
        }
    }

    #[test]
    fn build_zip_has_valid_local_central_and_eocd_signatures() {
        let zip = build_zip(&[
            ZipEntryBytes {
                path: "hello.txt".to_string(),
                raw: b"Hello ZIP!".to_vec(),
                deflated: None,
            },
            ZipEntryBytes {
                path: "dir/sub.xml".to_string(),
                raw: b"<root/>".to_vec(),
                deflated: None,
            },
        ]);
        // Local file header magic PK\x03\x04
        assert_eq!(&zip[0..4], &[0x50, 0x4B, 0x03, 0x04]);
        // EOCD magic PK\x05\x06 at the end (22 bytes)
        let eocd_start = zip.len() - 22;
        assert_eq!(&zip[eocd_start..eocd_start + 4], &[0x50, 0x4B, 0x05, 0x06]);
        // Entry count in EOCD = 2
        let count = u16::from_le_bytes([zip[eocd_start + 8], zip[eocd_start + 9]]);
        assert_eq!(count, 2);
        let text = String::from_utf8_lossy(&zip);
        assert!(text.contains("hello.txt"));
        assert!(text.contains("dir/sub.xml"));
    }

    #[test]
    fn build_zip_prefers_deflate_only_when_smaller() {
        let zip = build_zip(&[ZipEntryBytes {
            path: "a.txt".to_string(),
            raw: b"aaaaaaaaaa".to_vec(),
            deflated: Some(vec![1, 2, 3]),
        }]);
        // Compression method at offset 8..10 should be 8 (DEFLATE)
        let method = u16::from_le_bytes([zip[8], zip[9]]);
        assert_eq!(method, 8);
    }
}
