// SPDX-License-Identifier: MPL-2.0
//! Scripts of the third version, whose messages carry the values of their
//! members. Which ones a message has is known by the program only.
use crate::model::{Pointer, Read};
use anyhow::{Context, Result, bail, ensure};
use crysirror_formats_arc::rugp::{Class, DATA_KEY};
use std::{collections::HashMap, sync::{Arc, LazyLock}};

/// One member: its number, the kind of its value and its name.
#[derive(Clone, Copy, Debug)]
struct Member {
    id: u32,
    kind: &'static str,
    name: &'static str,
}
/// All messages by the first part of their names.
static MESSAGES: LazyLock<HashMap<&str, Vec<Member>>> = LazyLock::new(|| {
    let mut out = HashMap::<&str, Vec<Member>>::new();
    let mut last = "";
    for line in include_str!("messages.txt").lines() {
        let Some(member) = line.strip_prefix("  ") else {
            last = line.split('/').next().unwrap_or(line);
            out.entry(last).or_default();
            continue;
        };
        let mut parts = member.splitn(3, ' ');
        let mut part = || parts.next().unwrap_or_default();
        let id = u32::from_str_radix(part(), 16).unwrap_or(u32::MAX);
        let own = Member { id, kind: part(), name: part() };
        out.entry(last).or_default().push(own);
    }
    out
});

#[derive(Clone, Debug)]
pub(crate) enum Value {
    Number(i32),
    Float(f32),
    Text(String),
    Link(Pointer),
    /// A number of a certain type, as its bytes.
    Typed(Arc<str>, Vec<u8>),
    /// A place among what the function was called with; nothing is the target.
    Argument(u32),
    Message(Option<Arc<Message>>),
}
/// What is sent, with the values of its members, and what takes their place.
#[derive(Debug)]
pub(crate) struct Message {
    pub name: Arc<str>,
    pub values: Vec<(&'static str, Value)>,
}

/// What a text of the window has with it.
#[derive(Debug, Default)]
pub(crate) struct Aside {
    pub voice: Pointer,
    pub flags: u16,
    pub texts: [String; 2],
    pub time: u32,
    pub links: Vec<(u16, Pointer, Pointer)>,
}
#[derive(Debug)]
pub(crate) enum Order {
    Say { place: Pointer, text: String, voice: Pointer, aside: Option<Box<Aside>> },
    /// Parts of what was said, by numbers.
    Parts { head: [u16; 2], times: Vec<[u32; 3]>, marks: Vec<([u16; 4], [u8; 2])> },
    Return,
    Jump(Pointer),
    Call { to: Pointer, values: Vec<Value>, named: Vec<(u16, Result<String, Pointer>)> },
    Label(Pointer),
    Show { at: [i16; 2], now: bool, mode: u8, picture: Value, place: Value },
    Fade { fade: Pointer, time: u16, modal: bool, mode: u8, values: [Value; 4] },
    Send { to: Value, message: Option<Arc<Message>>, instead: Vec<(&'static str, Value)> },
    Compute { from: Value, to: Value, label: Pointer, operation: u16, block: bool, other: u32 },
    Wait { media: Pointer, kind: u8, time: u32 },
    Play { sound: Pointer, operation: u8, flags: u8, more: [u16; 3], other: Pointer, face: Pointer, mouth: Vec<u16> },
    Together { flags: u32, media: Vec<Pointer>, more: Option<(u32, Value)> },
}

#[derive(Debug, Default)]
pub(crate) struct Script {
    pub id: u32,
    pub flags: u16,
    pub lines: Vec<Line>,
    /// What is said, one text after the other.
    pub words: Vec<u16>,
    /// Voices and the like that go with it.
    pub links: Vec<Pointer>,
}
#[derive(Debug)]
pub(crate) struct Line {
    pub order: Order,
    /// Where the next one lies in the memory of the original.
    pub next: u32,
    pub flags: u32,
}

fn many<T>(count: usize, mut read: impl FnMut() -> Result<T>) -> Result<Vec<T>> {
    (0..count).map(|_| read()).collect()
}

/// What was read so far of messages, by the numbers of their stream.
struct Orders<'a> {
    r: Read<'a>,
    messages: HashMap<usize, Arc<Message>>,
}

fn basic(r: &mut Read, kind: &str) -> Result<Value> {
    Ok(match kind {
        "b" | "o" => Value::Number(r.u8()?.into()),
        "h" => Value::Number(r.i16()?.into()),
        "w" => Value::Number(r.u16()?.into()),
        "i" | "u" | "c" => Value::Number(r.i32()?),
        "f" => Value::Float(r.f32()?),
        "s" => Value::Text(r.text()?),
        "r" => Value::Link(r.link()?),
        "p" => Value::Link(r.object()?),
        "v" => value(r, false)?,
        "v64" => value(r, true)?,
        _ => bail!("a value of the kind {kind} is never written"),
    })
}
fn value(r: &mut Read, wide: bool) -> Result<Value> {
    let tag = r.i32()?;
    if wide && tag == 4 {
        let kind = r.kind()?;
        let size = match &*kind.name {
            "_BYTE" | "_bool" | "_char" => 1,
            "_WORD" | "_short" => 2,
            "_int" | "_UINT" | "_DWORD" | "_float" | "_long" | "_VCOLOR" | "_BOOL" => 4,
            "_double" | "_int64" | "___int64" => 8,
            other => bail!("a value of the type {other} within another one"),
        };
        return Ok(Value::Typed(kind.name, r.bytes(size)?.to_vec()));
    }
    Ok(match tag & 3 {
        0 => {
            Value::Link(r.link()?)
        }
        1 => Value::Text(r.text()?),
        2 => Value::Number(tag >> 2),
        _ => match r.u32()? {
            311 => Value::Argument(r.u32()?),
            312 => Value::Argument(0),
            other => bail!("unknown kind of variable {other}"),
        },
    })
}

impl Orders<'_> {
    fn message(&mut self) -> Result<Option<Arc<Message>>> {
        let class = match self.r.message()? {
            Err(0) => return Ok(None),
            Err(index) => return Ok(Some(self.messages.get(&index).context("no such message")?.clone())),
            Ok(class) => class,
        };
        let index = self.r.enter();
        let name: Arc<str> = class.name.trim_start_matches(|c: char| !c.is_ascii_uppercase()).into();
        let members = MESSAGES.get(&*name).with_context(|| format!("unknown message {}", class.name))?;
        let mut values = vec![];
        for own in members {
            let value = match own.kind {
                "m" => Value::Message(self.message()?),
                kind => basic(&mut self.r, kind).with_context(|| format!("{} {}", class.name, own.name))?,
            };
            values.push((own.name, value));
        }
        let own = Arc::new(Message { name, values });
        self.messages.insert(index, own.clone());
        Ok(Some(own))
    }
    fn order(&mut self, class: &Class, flags: &mut u32) -> Result<Order> {
        let schema = class.schema;
        let r = &mut self.r;
        Ok(match class.name.strip_prefix("CVm").unwrap_or_default() {
            "Msg" => {
                let (long, voiced) = (*flags & 0x20_0000 != 0, *flags & 0x400_0000 != 0);
                let (place, text, voice) = (r.link()?, r.text()?, r.link()?);
                let mut aside = Aside::default();
                if voiced && schema >= 0xD {
                    aside.voice = r.link()?;
                }
                if long && schema >= 0xF {
                    aside.flags = r.u16()?;
                    if aside.flags & 4 != 0 {
                        aside.texts[0] = r.text()?;
                    }
                    if aside.flags & 0x40 != 0 {
                        aside.texts[1] = r.text()?;
                    }
                    if aside.flags & 0x20 != 0 {
                        aside.time = r.u32()?;
                    }
                    let kind = aside.flags & 3;
                    if kind != 0 {
                        let count = r.u16()?;
                        aside.links = many(count.into(), || {
                            let id = if aside.flags & 8 != 0 { r.u16()? } else { 0 };
                            Ok((id, r.link()?, if kind == 3 { r.link()? } else { None }))
                        })?;
                    }
                }
                Order::Say { place, text, voice, aside: (long || voiced).then(|| aside.into()) }
            }
            "Msg3" => {
                let head = [r.u16()?, r.u16()?];
                let (a, b) = (r.u8()?, r.u8()?);
                let times = many(a.into(), || Ok([r.u32()?, r.u32()?, r.u32()?]))?;
                let marks = many(b.into(), || Ok(([r.u16()?, r.u16()?, r.u16()?, r.u16()?], [r.u8()?, r.u8()?])))?;
                Order::Parts { head, times, marks }
            }
            "Ret" | "Return" => Order::Return,
            "Jump" => Order::Jump(r.link()?),
            "Label" => Order::Label(r.link()?),
            "Call" => {
                let to = r.link()?;
                let count = if schema >= 0x11 { r.u16()? } else { 0 };
                let values = many(count.into(), || value(r, true))?;
                let mut named = vec![];
                if schema >= 0x13 {
                    let count = match r.u8()? {
                        u8::MAX => r.u16()?,
                        count => count.into(),
                    };
                    named = many(count.into(), || {
                        let id = r.u16()?;
                        Ok((id & 0x7FFF, if id & 0x8000 != 0 { Ok(r.text()?) } else { Err(r.link()?) }))
                    })?;
                }
                Order::Call { to, values, named }
            }
            "Image" => Order::Show {
                at: [r.i16()?, r.i16()?],
                now: r.u8()? != 0,
                mode: r.u8()?,
                picture: value(r, false)?,
                place: value(r, false)?,
            },
            "Blt" => Order::Fade {
                fade: r.object()?,
                time: r.u16()?,
                modal: r.u8()? != 0,
                mode: r.u8()?,
                values: if schema >= 0x12 {
                    [value(r, false)?, value(r, false)?, value(r, false)?, value(r, false)?]
                } else {
                    [value(r, false)?, Value::Number(0), Value::Number(0), Value::Number(0)]
                },
            },
            "GenericMsg" => {
                let to = if schema >= 0xB { value(r, false)? } else { Value::Link(r.link()?) };
                let message = self.message()?;
                let r = &mut self.r;
                r.u16()?;
                let count = r.count()?;
                let known = message.as_ref().and_then(|own| MESSAGES.get(&*own.name)).map_or(&[][..], |own| own);
                let instead = many(count, || {
                    let member = r.member()?;
                    let id = member.rsplit(' ').next().and_then(|id| u32::from_str_radix(id, 16).ok());
                    let own = known.iter().find(|own| Some(own.id) == id).with_context(|| format!("no member {member}"))?;
                    Ok((own.name, value(r, false)?))
                })?;
                Order::Send { to, message, instead }
            }
            "FlagOp" => Order::Compute {
                from: value(r, false)?,
                to: value(r, false)?,
                label: r.link()?,
                operation: r.u16()?,
                block: r.u8()? != 0,
                other: r.u32()?,
            },
            "Sync" => Order::Wait { media: r.link()?, kind: if schema >= 0xC { r.u8()? } else { r.u32()? as u8 }, time: r.u32()? },
            "Sound" => {
                let sound = r.link()?;
                let operation = r.u8()?;
                let flags = r.u8()?;
                let more = [r.u16()?, r.u16()?, r.u16()?];
                let other = if schema >= 0x13 && matches!(operation, 2 | 4) { r.link()? } else { None };
                let (mut face, mut mouth) = (None, vec![]);
                if flags & 4 != 0 && schema >= 0xE {
                    if flags & 8 != 0 {
                        face = r.link()?;
                    } else {
                        mouth = many(if flags & 0x10 == 0 { 7 } else { 4 }, || r.u16())?;
                    }
                }
                Order::Play { sound, operation, flags, more, other, face, mouth }
            }
            "DirectionSync" => {
                let flags = r.u32()?;
                let count = if schema >= 0x14 { r.u16()? } else { 0 };
                let media = many(count.into(), || r.link())?;
                let more = if flags & 0x8000 != 0 && schema >= 0x15 { Some((r.u32()?, value(r, false)?)) } else { None };
                Order::Together { flags, media, more }
            }
            _ => bail!("unknown command {} of version {schema}", class.name),
        })
    }
}

impl Script {
    /// Reads what stands behind the head that all objects have.
    pub fn read(r: &mut Read) -> Result<Self> {
        r.u16()?;
        let flags = r.u16()?;
        r.u8()?;
        let id = r.u32()?;
        let data = r.sealed(DATA_KEY)?;
        let mut out = Self { id, flags, ..Self::default() };
        if data.is_empty() {
            return Ok(out);
        }
        let mut own = Orders { r: r.within(&data), messages: HashMap::new() };
        ensure!(own.r.u32()? == 0x10030 && own.r.u32()? == 0xFFFF_0000, "unknown script");
        own.lines(&mut out)?;
        Ok(out)
    }
}
impl Orders<'_> {
    fn lines(&mut self, out: &mut Script) -> Result<()> {
        // Its version, the room it takes in the original.
        let version = self.r.u32()?;
        self.r.u32()?;
        let count = self.r.u32()?;
        self.r.u32()?;
        let lines = &mut out.lines;
        for _ in 0..count {
            let class = self.r.class()?;
            let (next, mut flags) = (self.r.u32()?, self.r.u32()?);
            let order = self.order(&class, &mut flags).with_context(|| format!("line {} at {:#x} {} {flags:#x}", lines.len(), self.r.at(), class.name))?;
            lines.push(Line { order, next, flags });
        }
        if version >= 0x12 {
            let count = self.r.u32()? as usize;
            let words = self.r.bytes(count.checked_mul(2).context("texts")?)?;
            out.words = words.chunks_exact(2).map(|own| u16::from_le_bytes([own[0], own[1]])).collect();
            out.links = many(self.r.u16()?.into(), || self.r.link())?;
        }
        ensure!(self.r.left() == 0, "a script goes on after its end");
        Ok(())
    }
}
