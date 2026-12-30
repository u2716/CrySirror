// SPDX-License-Identifier: MPL-2.0 AND MIT
//! What decrypts the archives of one game. No keys are part of this crate:
//! they come from the game's own program, or from a scheme file that the
//! player puts beside the archives.

use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::extra_crypt::ExtraCrypt;

/// Scheme file in the layout that OpenShiina uses for GARbro's schemes.
pub const SCHEME_FILE: &str = "Formats.Json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// 2470 for "2.47".
    pub(super) version: i32,
    pub(super) entry_name_size: usize,
    pub(super) key: Vec<u8>,
    pub(super) image: Vec<u8>,
    pub(super) region: Vec<u8>,
    pub(super) decode: Vec<u8>,
    pub(super) helper_key: [u32; 5],
    pub(super) extra: Option<ExtraCrypt>,
}

impl Profile {
    /// Archives up to WARC 1.1.
    pub(super) fn keyless() -> Self {
        Self {
            version: 0,
            entry_name_size: 16,
            key: vec![],
            image: vec![],
            region: vec![],
            decode: vec![],
            helper_key: [0; 5],
            extra: None,
        }
    }

    pub(super) fn max_index(&self, warc: u16) -> usize {
        let entries = if warc < 150 || self.version < 2310 { 8192 } else { 16384 };
        (self.entry_name_size + 24) * entries
    }

    #[cfg(test)]
    pub(super) fn pattern(version: i32) -> Self {
        let bytes = |n, m, a| (0..n).map(|i: usize| (i * m + a) as u8).collect();
        Self {
            version,
            entry_name_size: 16,
            key: bytes(64, 17, 3),
            image: bytes(1024, 29, 7),
            region: bytes(9216, 13, 5),
            decode: bytes(8192, 11, 1),
            helper_key: [1, 2, 3, 4, 5],
            extra: None,
        }
    }
}

fn hex(text: &str) -> Result<Vec<u8>> {
    ensure!(text.is_ascii() && text.len().is_multiple_of(2), "bad hexadecimal bytes");
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).context("bad hexadecimal bytes"))
        .collect()
}

fn base64(text: &str) -> Result<Vec<u8>> {
    let (mut out, mut word, mut bits) = (Vec::new(), 0u32, 0);
    for b in text.bytes().filter(|b| *b != b'=' && !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => bail!("bad base64 bytes"),
        };
        word = word << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((word >> bits) as u8);
        }
    }
    Ok(out)
}

/// The profiles of a scheme file, with their names. Broken ones are skipped.
pub fn read_schemes(data: &[u8]) -> Result<Vec<(String, Profile)>> {
    let root: Value = serde_json::from_slice(data).context("reading the scheme file")?;
    let mut images = HashMap::new();
    for (name, v) in root["CommonImages"].as_object().into_iter().flatten() {
        images.insert(name.as_str(), base64(v.as_str().unwrap_or(""))?);
    }
    let mut out = Vec::new();
    for format in root["SchemeMap"].as_object().context("no SchemeMap in the scheme file")?.values() {
        for scheme in format["KnownSchemes"].as_array().into_iter().flatten() {
            if let Ok(profile) = read_scheme(scheme, &root["SharedData"], &images) {
                out.push((scheme["Name"].as_str().unwrap_or("").to_owned(), profile));
            }
        }
    }
    Ok(out)
}

fn read_scheme(s: &Value, shared: &Value, images: &HashMap<&str, Vec<u8>>) -> Result<Profile> {
    let bytes = |v: &Value| -> Result<Vec<u8>> {
        match v.as_str() {
            None => Ok(vec![]),
            Some(text) => match text.strip_prefix('@') {
                Some(name) => hex(shared[name].as_str().context("unknown shared data")?),
                None => hex(text),
            },
        }
    };
    let mut helper_key = [0; 5];
    for (k, v) in helper_key.iter_mut().zip(s["HelperKey"].as_array().into_iter().flatten()) {
        let text = v.as_str().context("helper key")?.trim();
        *k = u32::from_str_radix(text.trim_start_matches("0x").trim_start_matches("0X"), 16)?;
    }
    let mut image = vec![];
    if let Some(i) = s["ShiinaImage"].as_object() {
        let name = i.get("Common").and_then(Value::as_str).unwrap_or("");
        let common = images.get(name).context("unknown common image")?;
        let length = i.get("CommonLength").and_then(Value::as_u64).unwrap_or(common.len() as u64);
        image.extend_from_slice(common.get(..length as usize).context("common image length")?);
        image.extend(base64(i.get("Tail").and_then(Value::as_str).unwrap_or(""))?);
    }
    let x = &s["ExtraCrypt"];
    let extra = if x.is_null() {
        None
    } else {
        let name = x["$type"].as_str().context("extra encryption type")?;
        let kind = ExtraCrypt::kind(name).with_context(|| format!("extra encryption {name}"))?;
        let seed = x["Seed"].as_u64().or(x["Key"].as_u64()).unwrap_or(0) as u32;
        let table = if x["DecodeTable"].is_string() { &x["DecodeTable"] } else { &x["Key"] };
        Some(ExtraCrypt::new(kind, seed, bytes(table)?)?)
    };
    let profile = Profile {
        version: s["Version"].as_i64().context("scheme version")? as i32,
        entry_name_size: s["EntryNameSize"].as_u64().context("entry name size")? as usize,
        key: bytes(&s["CryptKey"])?,
        image,
        region: bytes(&s["Region"])?,
        decode: bytes(&s["DecodeBin"])?,
        helper_key,
        extra,
    };
    ensure!(matches!(profile.entry_name_size, 16 | 32), "entry name size");
    ensure!(matches!(profile.region.len(), 0 | 9216), "region size");
    ensure!(matches!(profile.decode.len(), 0 | 8192), "decoder size");
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_file_with_shared_parts() {
        let text = r#"{"SharedData":{"K":"0102"},"CommonImages":{"I":"AQIDBA=="},
            "SchemeMap":{"WAR":{"KnownSchemes":[
              {"Name":"One","Version":2470,"EntryNameSize":32,"CryptKey":"@K",
               "HelperKey":["0x10","ff"],
               "ShiinaImage":{"Common":"I","CommonLength":3,"Tail":"CQ=="},
               "ExtraCrypt":{"$type":"X.UshimitsuCrypt","Key":7}},
              {"Name":"Broken","Version":2470,"EntryNameSize":32,"CryptKey":"@None"}]}}}"#;
        let found = read_schemes(text.as_bytes()).unwrap();
        assert_eq!(found.len(), 1);
        let p = &found[0].1;
        assert_eq!((p.key.as_slice(), p.image.as_slice()), (&[1u8, 2][..], &[1u8, 2, 3, 9][..]));
        assert_eq!(p.helper_key, [16, 255, 0, 0, 0]);
        assert!(p.extra.is_some());
    }
}
