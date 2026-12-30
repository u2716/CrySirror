// SPDX-License-Identifier: MPL-2.0
//! Objects of the third version that lie in a room of three dimensions.
use crate::model::{Pointer, Read};
use anyhow::{Result, bail, ensure};

pub(crate) type Point = [f32; 3];
pub(crate) fn point(r: &mut Read) -> Result<Point> {
    Ok([r.f32()?, r.f32()?, r.f32()?])
}

/// A move to a place, by up to three curves.
#[derive(Debug)]
pub(crate) struct Move {
    pub flags: u8,
    pub kind: u8,
    pub time: u32,
    pub curves: [Pointer; 3],
    pub at: Point,
    pub angles: [i16; 3],
    pub more: [u32; 3],
    pub name: String,
    pub last: u32,
}
impl Move {
    pub fn read(schema: u16, r: &mut Read) -> Result<Self> {
        let flags = r.u8()?;
        let version = r.u8()?;
        let kind = r.u8()?;
        ensure!(schema >= 3 && (9..=11).contains(&version), "unknown move {schema} {version}");
        let time = if version >= 11 { r.u32()? } else { 0 };
        Ok(Self {
            flags,
            kind,
            time,
            curves: [r.link()?, r.link()?, r.link()?],
            at: point(r)?,
            angles: [r.i16()?, r.i16()?, r.i16()?],
            more: [r.u32()?, r.u32()?, r.u32()?],
            name: r.text()?,
            last: if version >= 10 { r.u32()? } else { 0 },
        })
    }
}

/// Triangles with the pictures on them.
#[derive(Debug)]
pub(crate) struct Mesh {
    pub flags: u32,
    pub middle: Point,
    pub corners: Vec<u8>,
    pub order: Vec<u8>,
    pub parts: Vec<Part>,
    pub picture: Pointer,
    pub size: [u32; 2],
}
#[derive(Debug)]
pub(crate) struct Part {
    pub picture: Pointer,
    pub colour: u32,
    pub counts: [u32; 2],
    /// Where its corners and their order begin.
    pub from: [u32; 2],
}
impl Mesh {
    pub fn read(schema: u16, r: &mut Read) -> Result<Self> {
        let version = r.u8()?;
        let flags = r.u32()?;
        let middle = if version != 0 { point(r)? } else { [0.0; 3] };
        let (corners, order) = (r.heap()?.to_vec(), r.heap()?.to_vec());
        let parts = (0..r.count()?)
            .map(|_| {
                Ok(Part {
                    picture: r.link()?,
                    colour: r.u32()?,
                    counts: [r.u32()?, r.u32()?],
                    from: [r.u32()?, r.u32()?],
                })
            })
            .collect::<Result<_>>()?;
        let picture = r.link()?;
        let size = if schema >= 2 { [r.u32()?, r.u32()?] } else { [0; 2] };
        Ok(Self { flags, middle, corners, order, parts, picture, size })
    }
}

/// How the time of a part of a way goes.
#[derive(Debug)]
pub(crate) enum Pace {
    Even,
    /// Slower in the end, or in the beginning.
    Square { slowing: bool },
    /// Points with what lies before and behind them.
    Curve(Vec<[f32; 6]>),
}
impl Pace {
    fn read(r: &mut Read) -> Result<Self> {
        let Some(class) = r.foreign()? else { return Ok(Self::Even) };
        Ok(match &*class.name {
            "CMN_Time_2G" => Self::Square { slowing: r.u32()? == 1 },
            "CMN_Time_Bezier" => {
                let count = r.u16()?;
                Self::Curve((0..count).map(|_| Ok([r.f32()?, r.f32()?, r.f32()?, r.f32()?, r.f32()?, r.f32()?])).collect::<Result<_>>()?)
            }
            other => bail!("unknown pace {other}"),
        })
    }
}

/// A way through a room, part by part.
#[derive(Debug)]
pub(crate) struct Way {
    pub from: [i32; 3],
    pub parts: Vec<Stretch>,
    pub loops: [i32; 2],
    pub scale: f32,
    pub kind: u8,
    pub flags: u16,
}
#[derive(Debug)]
pub(crate) struct Stretch {
    pub time: i32,
    pub to: [i32; 3],
    /// What it bends to between.
    pub bends: Vec<[i32; 3]>,
    pub pace: Pace,
}
impl Way {
    pub fn read(schema: u16, r: &mut Read) -> Result<Self> {
        let mut out = Self {
            from: [r.i32()?, r.i32()?, r.i32()?],
            parts: vec![],
            loops: [0, -1],
            scale: 1.0,
            kind: 0,
            flags: 0,
        };
        loop {
            let kind = r.u8()?;
            let flags = match kind {
                b'p' => break,
                2 | 3 => r.u8()?,
                other => bail!("unknown part of a way {other}"),
            };
            let high = if kind == 2 { flags != 0 } else { flags & 1 != 0 };
            let place = |r: &mut Read| {
                let x = r.i32()?;
                let y = if high { r.i32()? } else { 0 };
                Ok([x, y, r.i32()?])
            };
            let time = r.i32()?;
            let to = place(r)?;
            let bends = if kind == 3 { (0..r.u16()?).map(|_| place(r)).collect::<Result<_>>()? } else { vec![] };
            let pace = if kind == 2 || flags & 2 != 0 { Pace::read(r)? } else { Pace::Even };
            out.parts.push(Stretch { time, to, bends, pace });
        }
        if schema >= 2 {
            out.loops = [r.i32()?, r.i32()?];
        }
        if schema >= 3 {
            (out.scale, out.kind, out.flags) = (r.f32()?, r.u8()?, r.u16()?);
        }
        Ok(out)
    }
}
