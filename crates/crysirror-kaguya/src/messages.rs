// SPDX-License-Identifier: MPL-2.0
//! File::CMessage (460D50), version 4.0. The name pools and the groups
//! use different index spaces. Only resolve text when an SCR requests it.
use super::*;
use std::ops::Range;
#[derive(Default)]
pub struct Messages {
    data: Vec<u8>,
    choices: Vec<Range<usize>>,
    speakers: Vec<Range<usize>>,
    lines: Vec<Range<usize>>,
    attachments: Vec<Range<usize>>,
    groups: Vec<(i32, Vec<usize>)>,
}
fn count(b: &[u8], p: &mut usize) -> Result<usize> {
    let n = usize::try_from(long(b, *p)?)?;
    *p += 4;
    ensure!(n <= 500000, "message count {n}");
    Ok(n)
}
impl Messages {
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        ensure!(
            data.starts_with(b"[SCR-MESSAGE]ver4.0\x01\xff"),
            "unsupported message version"
        );
        let mut p = 21;
        let mut speakers = vec![];
        let mut choices = vec![];
        for pool in [&mut speakers, &mut choices] {
            for _ in 0..count(&data, &mut p)? {
                let len = word(&data, p)? as usize;
                p += 2;
                ensure!(len <= data.len() - p, "truncated name pool");
                pool.push(p..p + len);
                p += len;
            }
        }
        let mut lines = vec![];
        let mut attachments = vec![];
        for _ in 0..count(&data, &mut p)? {
            let len = usize::try_from(long(&data, p)?)?;
            p += 4;
            let raw = long(&data, p)?;
            ensure!(
                len >= 4
                    && len <= data.len() - p
                    && raw <= 0
                    && raw.unsigned_abs() as usize <= len - 4,
                "message record"
            );
            lines.push(p + 4..p + 4 + raw.unsigned_abs() as usize);
            attachments.push(p + 4 + raw.unsigned_abs() as usize..p + len);
            p += len;
        }
        let mut groups = vec![];
        for _ in 0..count(&data, &mut p)? {
            let who = long(&data, p)?;
            p += 4;
            let n = *data.get(p).context("message group")?;
            p += 1;
            let mut entries = vec![];
            for _ in 0..n {
                let i = usize::try_from(long(&data, p)?)?;
                p += 4;
                ensure!(i < lines.len(), "message index");
                entries.push(i)
            }
            groups.push((who, entries))
        }
        Ok(Self {
            data,
            speakers,
            choices,
            lines,
            attachments,
            groups,
        })
    }
    pub fn voices(&self, i: i32) -> Result<Vec<(String, String)>> {
        let (_, entries) = self.groups.get(i as usize).context("unknown message")?;
        let mut out = Vec::new();
        for &index in entries {
            let raw = &self.data[self.attachments[index].clone()];
            if raw.is_empty() {
                continue;
            }
            ensure!(
                raw.len() <= 4096 && raw.len() % 2 == 0,
                "invalid voice field"
            );
            let words: Vec<_> = raw
                .chunks_exact(2)
                .map(|w| !u16::from_le_bytes([w[0], w[1]]))
                .take_while(|v| *v != 0)
                .collect();
            let name = String::from_utf16(&words)?;
            if name.is_empty() {
                continue;
            }
            let (stem, volume) = name.rsplit_once('.').context("voice volume")?;
            ensure!(
                !stem.is_empty()
                    && !stem.contains(['/', '\\', ':'])
                    && matches!(volume, "voice00" | "voice01" | "voice02"),
                "invalid voice reference"
            );
            out.push((volume.into(), format!("{stem}.ogg")));
        }
        Ok(out)
    }
    pub fn choice(&self, i: i32) -> Result<String> {
        let r = self.choices.get(i as usize).context("choice string")?;
        script::table_string(&self.data[r.clone()], false)
    }
    pub fn get(&self, i: i32) -> Result<String> {
        let (speaker, entries) = self.groups.get(i as usize).context("unknown message")?;
        let mut out = String::new();
        if *speaker >= 0 {
            let range = self.speakers.get(*speaker as usize).context("speaker")?;
            out.push_str(&script::table_string(&self.data[range.clone()], false)?);
            out.push('\n');
        }
        for &entry in entries {
            let raw = &self.data[self.lines[entry].clone()];
            let raw = if matches!(raw.last(), Some(254 | 255)) {
                &raw[..raw.len() - 1]
            } else {
                raw
            };
            out.push_str(&script::table_string(raw, false)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attached_voice_fields_follow_their_message_group() {
        let mut b = b"[SCR-MESSAGE]ver4.0\x01\xff".to_vec();
        b.extend([0; 8]);
        b.extend(3u32.to_le_bytes());
        for file in ["left.voice00", "right.voice01", "../bad.voice02"] {
            let voice: Vec<u8> = file
                .encode_utf16()
                .chain([0])
                .flat_map(|v| (!v).to_le_bytes())
                .collect();
            b.extend((6 + voice.len() as u32).to_le_bytes());
            b.extend((-2i32).to_le_bytes());
            b.extend([!b'A', 255]);
            b.extend(voice);
        }
        b.extend(2u32.to_le_bytes());
        for group in [&[1i32, 0][..], &[2][..]] {
            b.extend((-1i32).to_le_bytes());
            b.push(group.len() as u8);
            for i in group {
                b.extend(i.to_le_bytes());
            }
        }
        let messages = Messages::parse(b).unwrap();
        assert_eq!(messages.get(0).unwrap(), "AA");
        assert_eq!(
            messages.voices(0).unwrap(),
            [
                ("voice01".into(), "right.ogg".into()),
                ("voice00".into(), "left.ogg".into())
            ]
        );
        assert!(messages.voices(1).is_err());
    }
}
