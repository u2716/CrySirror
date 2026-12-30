// SPDX-License-Identifier: MPL-2.0
use super::*;
use work::asset;

#[derive(Debug, Clone)]
pub(crate) struct Fade {
    pub kind: String,
    pub variant: u32,
    pub ms: u32,
}
impl Fade {
    pub fn mask(&self) -> Option<&str> {
        self.kind.strip_prefix('@')
    }
    pub fn new(kind: &str, variant: u32, ms: u32) -> Result<Self> {
        // VA 480C44 / 48A966 select effect 255 and copy the filename
        // (up to 255 CP932 bytes) following the leading @.
        if let Some(name) = kind.strip_prefix('@') {
            let encoded = encoding_rs::SHIFT_JIS.encode(name).0;
            let name = encoding_rs::SHIFT_JIS
                .decode_without_bom_handling_and_without_replacement(
                    &encoded[..encoded.len().min(255)],
                )
                .context("incomplete mask filename")?;
            let name = asset(&name)?;
            ensure!(!name.is_empty(), "empty transition mask name");
            return Ok(Self {
                kind: format!("@trans/{name}"),
                variant: variant.max(1),
                ms,
            });
        }
        // YuukiNovelRun VA 487D34 and 490CC8 use the same indexed names.
        const TABLE: [&str; 10] = [
            "DEFAULT",
            "NONE",
            "BLIND",
            "SHUTTER",
            "BLEND",
            "PUZZLE",
            "R-SUTTER",
            "CAMERA",
            "WIND",
            "CROSSLINE",
        ];
        let kind = if let Ok(code) = kind.parse::<usize>() {
            TABLE
                .get(code)
                .with_context(|| format!("unknown transition {code}"))?
                .to_string()
        } else {
            kind.to_ascii_uppercase()
        };
        ensure!(
            kind.is_empty() || TABLE.contains(&kind.as_str()),
            "unknown transition {kind}"
        );
        Ok(Self {
            ms: if matches!(kind.as_str(), "NONE" | "") {
                0
            } else {
                ms
            },
            kind,
            variant: variant.max(1),
        })
    }
}
#[derive(Clone, Debug)]
pub(crate) enum Op {
    Text(String),
    Advance,
    Line,
    Page,
    Wait(u32),
    Graph(String, Option<Fade>),
    Fill([u8; 4], Option<Fade>),
    Character(String, String, u8, u8),
    Delete(String),
    Clear,
    Window(Option<String>),
    LinkWindow(Option<String>),
    Music(u32, String, u32),
    Stop(u32, u32),
    Disc(u32),
    Counter(String, bool, i32, Option<i32>),
    Serif(bool),
    Size(u32),
    Color([u8; 4]),
    DefaultFont,
}
impl Op {
    pub fn mask(&self) -> Option<&str> {
        match self {
            Self::Graph(_, Some(f)) | Self::Fill(_, Some(f)) => f.mask(),
            _ => None,
        }
    }
    pub fn file(&self) -> Option<&String> {
        match self {
            Self::Graph(path, _) | Self::Character(_, path, ..) | Self::Music(_, path, _) => {
                Some(path)
            }
            _ => None,
        }
    }
}
fn tokens(line: &str) -> Result<Vec<&str>> {
    let mut rest = line.trim();
    let mut out = vec![];
    while !rest.is_empty() {
        ensure!(out.len() < 8, "too many command arguments");
        let (field, tail) = if let Some(s) = rest.strip_prefix('"') {
            s.split_once('"').context("missing closing quote")?
        } else {
            rest.split_once([' ', '\t']).unwrap_or((rest, ""))
        };
        out.push(field);
        rest = tail.trim_start_matches([' ', '\t']);
    }
    Ok(out)
}
pub(crate) fn alignment(t: &str, words: [&str; 3]) -> Result<u8> {
    Ok(words
        .iter()
        .position(|w| w.eq_ignore_ascii_case(t))
        .with_context(|| format!("invalid alignment {t}"))? as u8)
}
fn parse(line: &str, version: u8) -> Result<Op> {
    let a = tokens(line)?;
    let cmd = a[0].to_ascii_uppercase();
    let arg = |i: usize| -> Result<&str> {
        a.get(i)
            .copied()
            .with_context(|| format!("{cmd} missing argument {i}"))
    };
    let num = |i| -> Result<u32> { Ok(arg(i)?.parse()?) };
    let ms =
        |i: usize| -> Result<u32> { Ok(a.get(i).map(|v| v.parse()).transpose()?.unwrap_or(0)) };
    let col =
        || -> Result<[u8; 4]> { Ok([arg(1)?.parse()?, arg(2)?.parse()?, arg(3)?.parse()?, 255]) };
    let fade = |i: usize| -> Result<Option<Fade>> {
        if i >= a.len() {
            return Ok(None);
        }
        ensure!(a.len() <= i + 3, "extra effect argument");
        Ok(Some(Fade::new(
            arg(i)?,
            if arg(i)?.starts_with('@') && a.len() > i + 1 {
                arg(i + 1)?.parse::<i32>()? as u32
            } else {
                ms(i + 1)?
            },
            if a.len() > i + 2 {
                num(i + 2)?
            } else {
                u32::MAX
            },
        )?))
    };
    let path = |i| -> Result<String> {
        let p = asset(arg(i)?)?;
        ensure!(!p.is_empty(), "missing asset path");
        Ok(p)
    };
    let op = match cmd.as_str() {
        ".NEXTPAGE" => Op::Page,
        ".WAIT" => Op::Wait(num(1)?),
        ".GRAPHLOAD" => Op::Graph(path(1)?, fade(2)?),
        ".GRAPHFILL" => {
            let mut c = col()?;
            if a.len() > 4 {
                c[3] = ((num(4)?.min(100) * 255 + 50) / 100) as u8;
            }
            Op::Fill(c, fade(5)?)
        }
        ".CHARSET" => Op::Character(
            arg(1)?.to_ascii_lowercase(),
            path(2)?,
            alignment(arg(3)?, ["TOP", "MIDDLE", "BOTTOM"])?,
            alignment(arg(4)?, ["LEFT", "CENTER", "RIGHT"])?,
        ),
        ".CHARDELETE" => Op::Delete(arg(1)?.to_ascii_lowercase()),
        ".CHARCLEAR" => Op::Clear,
        ".MIDIPLAY" => Op::Music(0, path(1)?, 0),
        ".MIDISTOP" => Op::Stop(0, 0),
        ".MIDIFADEOUT" => Op::Stop(0, num(1)?),
        ".SOUNDPLAY" => Op::Music(1, path(1)?, 0),
        ".SOUNDSTOP" => Op::Stop(1, 0),
        ".WINDOWSET" if version == 9 => Op::Window(Some(arg(1)?.into())),
        ".WINDOWHIDE" if version == 9 => Op::Window(None),
        ".LINKWINDOWSET" if version == 9 => Op::LinkWindow(Some(arg(1)?.into())),
        ".LINKWINDOWDEFAULT" if version == 9 => Op::LinkWindow(None),
        ".BGMPLAY" if version >= 8 => Op::Music(2, path(1)?, ms(2)?),
        ".BGMSTOP" if version >= 8 => Op::Stop(2, 0),
        ".BGMFADEOUT" if version >= 8 => Op::Stop(2, num(1)?),
        ".CDPLAY" if version == 7 => Op::Disc(num(1)?),
        ".CDSTOP" if version == 7 => Op::Stop(3, 0),
        ".COUNTERSET" | ".COUNTERPLUS" | ".COUNTERRNDSET" | ".COUNTERRNDPLUS" => Op::Counter(
            arg(1)?.into(),
            cmd.ends_with("PLUS"),
            arg(2)?.parse()?,
            if cmd.contains("RND") {
                Some(arg(3)?.parse()?)
            } else {
                None
            },
        ),
        ".FONTTYPE" => Op::Serif(match arg(1)?.to_ascii_uppercase().as_str() {
            "MINCHO" => true,
            "GOTHIC" => false,
            s => bail!("unknown font type {s}"),
        }),
        ".FONTSIZE" => Op::Size(num(1)?.clamp(1, 256)),
        ".FONTCOLOR" => Op::Color(col()?),
        ".FONTDEFAULT" => Op::DefaultFont,
        _ => bail!("unsupported Yuuki!Novel v{version} command {cmd}"),
    };
    Ok(op)
}
pub fn compile(body: &str, version: u8) -> Result<Vec<Op>> {
    let mut ops = vec![];
    for (i, line) in body.lines().enumerate() {
        ensure!(ops.len() < 131072, "node program limit");
        if line.is_empty() {
            continue;
        }
        if line.starts_with('.') {
            ops.push(parse(line, version).with_context(|| format!("line {}", i + 1))?);
            continue;
        }
        let text = line.strip_suffix(';').unwrap_or(line);
        for (j, chunk) in text.split('@').enumerate() {
            ensure!(ops.len() < 131072, "node program limit");
            if j != 0 {
                ops.push(Op::Advance)
            }
            if !chunk.is_empty() {
                ops.push(Op::Text(chunk.to_owned()))
            }
        }
        if !line.ends_with(';') {
            ops.push(Op::Line)
        }
    }
    Ok(ops)
}
