// SPDX-License-Identifier: MPL-2.0
//! Object archives of the relic Unified Game Platform (`.rio`). A game is one
//! tree of named objects that an MFC archive wrote; each object lies as a
//! stream of its own elsewhere in the file and refers to others by their
//! place in the tree. See crysirror-rugp/SOURCE.json for what was read.
//!
//! Later versions keep the tree out of sight: an index file (`.ici`) says
//! where it is, names of classes are packed into bits, objects have places in
//! the place of names, and scripts are ciphered. The keys are constants of
//! the engine, the same for every game.
pub mod vorbis;

use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, sync::Arc};

const PLAIN: u32 = 0x596E_32CD;
const HIDDEN: u32 = 0x1EDB_927C;
/// What begins an object in the versions with a plain tree.
const OBJECTS: [u32; 2] = [0x29F6_CBA4, 0x032D_49E0];
const INDEX: u32 = 0x673C_E92A;
const INDEX_KEY: u32 = 0xB29D_5A0C;
/// Scripts and the settings of the project.
pub const DATA_KEY: u32 = 0x7E6B_8CE2;
const NODES: usize = 1 << 20;

/// A class as it was when the object was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Class {
    pub name: Arc<str>,
    pub schema: u16,
}
impl Class {
    pub fn new(name: &str, schema: u16) -> Self {
        Self { name: name.into(), schema }
    }
}

/// Where the stream of an object lies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Place {
    pub at: u64,
    pub size: u32,
}

/// What an object refers to: another one in the tree, or one that is written
/// out on the spot.
pub struct Refer<O> {
    pub class: Class,
    pub name: Arc<str>,
    pub flags: u16,
    /// Known where names are not kept.
    pub place: Option<Place>,
    pub up: Option<Arc<Refer<O>>>,
    /// The object, when it has no place in the tree.
    pub inner: std::sync::OnceLock<O>,
}
impl<O: std::fmt::Debug> std::fmt::Debug for Refer<O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.inner.get() {
            Some(inner) => write!(f, "{}({inner:?})", self.class.name),
            None => write!(f, "<{} {}>", self.class.name, self.path().join("/")),
        }
    }
}
impl<O> Refer<O> {
    /// Names from the top of the tree on.
    pub fn path(&self) -> Vec<&str> {
        let mut path = vec![];
        let mut at = Some(self);
        while let Some(own) = at {
            if !own.name.is_empty() {
                path.push(&*own.name);
            }
            at = own.up.as_deref();
        }
        path.reverse();
        path
    }
}
pub type Link<O> = Option<Arc<Refer<O>>>;

/// Reads objects of the classes that a caller knows.
pub trait Model: Sized {
    type Object;
    fn read(class: &Class, reader: &mut Reader<Self>) -> Result<Self::Object>;
}

#[derive(Debug)]
enum Loaded<O> {
    Null,
    Class(Class),
    Refer(Arc<Refer<O>>),
    Member(Arc<str>),
}
impl<O> Clone for Loaded<O> {
    fn clone(&self) -> Self {
        match self {
            Self::Null => Self::Null,
            Self::Class(class) => Self::Class(class.clone()),
            Self::Refer(refer) => Self::Refer(refer.clone()),
            Self::Member(name) => Self::Member(name.clone()),
        }
    }
}

/// How the archive that an object belongs to is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// Schema of the archive; nothing in the first version.
    pub schema: u16,
    /// Names of classes are packed and objects have places for names.
    pub hidden: bool,
}

pub struct Reader<'a, M: Model> {
    data: &'a [u8],
    at: usize,
    pub style: Style,
    loaded: Vec<Loaded<M::Object>>,
    depth: u32,
    /// What the object lies in, until the first link of a newer archive
    /// counts that as seen.
    above: Link<M::Object>,
    linked: bool,
    /// What the head of the object names, such as the data of a sound.
    pub before: Vec<Link<M::Object>>,
}

const SIXTEEN: [&[u8; 16]; 2] = [b"eaitrosducmnSglR", b"\x01COFLfBMxphyAVbI"];
const THIRTY: &[u8; 32] = b"EHTDPWXkqvNjwGz02U_K15JQZ467839\0";

/// Letters take five to seven bits, the lowest of a byte first.
fn unpack_name(packed: &[u8]) -> Result<String> {
    let mut at = 0;
    let mut bits = |count: usize| -> Option<usize> {
        if at + count > packed.len() * 8 {
            return None;
        }
        let value = (0..count).fold(0, |v, i| v | usize::from(packed[(at + i) / 8] >> ((at + i) % 8) & 1) << i);
        at += count;
        Some(value)
    };
    let mut out = String::new();
    if bits(1).context("empty rUGP class name")? == 0 {
        out.push('C');
    }
    let mut letter = || -> Option<u8> {
        Some(if bits(1)? == 0 {
            SIXTEEN[0][bits(4)?]
        } else if bits(1)? == 1 {
            THIRTY[bits(5)?]
        } else {
            match SIXTEEN[1][bits(4)?] {
                1 => bits(8)? as u8,
                c => c,
            }
        })
    };
    while let Some(c) = letter() {
        if c == 0 {
            break;
        }
        ensure!(c.is_ascii_graphic(), "damaged rUGP class name");
        out.push(char::from(c));
    }
    Ok(out)
}

fn place(at: u32, size: u32) -> Place {
    let at = at.wrapping_sub(0xA2FB_6AD1);
    let a = size.wrapping_sub(0xE7B5_D9F8);
    let b = a >> 13;
    Place { at: u64::from(at) << 2, size: a.wrapping_sub(b & 0xFFF) << 19 | b }
}

impl<'a, M: Model> Reader<'a, M> {
    /// `own` is what the object itself is called by others.
    pub fn new(data: &'a [u8], style: Style, own: Link<M::Object>) -> Self {
        let own = own.map_or(Loaded::Null, Loaded::Refer);
        Self { data, at: 0, style, loaded: vec![Loaded::Null, Loaded::Null, own], depth: 0, above: None, linked: true, before: vec![] }
    }
    /// A stream inside of another one, which counts for itself.
    pub fn inside(data: &'a [u8], style: Style) -> Self {
        Self { data, at: 0, style, loaded: vec![Loaded::Null, Loaded::Null], depth: 0, above: None, linked: true, before: vec![] }
    }
    /// One that belongs to the same object, for what `sealed` gave.
    pub fn within<'b>(&self, data: &'b [u8]) -> Reader<'b, M> {
        let linked = self.style.schema < 0x13 || !self.style.hidden;
        Reader { above: self.above.clone(), linked, ..Reader::inside(data, self.style) }
    }
    /// Whether what is read now lies within another object.
    pub fn nested(&self) -> bool {
        self.depth > 0
    }
    pub fn at(&self) -> usize {
        self.at
    }
    pub fn left(&self) -> usize {
        self.data.len() - self.at
    }
    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let bytes = self.data.get(self.at..).and_then(|rest| rest.get(..count));
        let bytes = bytes.with_context(|| format!("rUGP object ends early at {:#x}", self.at))?;
        self.at += count;
        Ok(bytes)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into()?)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.array()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }
    pub fn count(&mut self) -> Result<usize> {
        let count = match self.u16()? {
            u16::MAX => self.u32()? as usize,
            count => count.into(),
        };
        ensure!(count <= NODES, "too many rUGP objects");
        Ok(count)
    }
    /// How long a text is, and whether it is of wide characters.
    fn length(&mut self) -> Result<(usize, bool)> {
        let mut wide = false;
        loop {
            let count = self.u8()?;
            if count != u8::MAX {
                return Ok((count.into(), wide));
            }
            match self.u16()? {
                0xFFFE if !wide => wide = true,
                u16::MAX => return Ok((self.u32()? as usize, wide)),
                count => return Ok((count.into(), wide)),
            }
        }
    }
    pub fn text(&mut self) -> Result<String> {
        let (count, wide) = self.length()?;
        if wide {
            let units = self.bytes(count.checked_mul(2).context("text")?)?;
            let units = units.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
            return Ok(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect());
        }
        // Single bytes below a space steer the message window.
        Ok(encoding_rs::SHIFT_JIS.decode_without_bom_handling(self.bytes(count)?).0.into_owned())
    }
    /// A number of bytes and the bytes.
    pub fn heap(&mut self) -> Result<&'a [u8]> {
        let count = self.u32()? as usize;
        self.bytes(count)
    }

    /// A class that is new here, or the number of something seen before.
    fn tag(&mut self) -> Result<std::result::Result<Class, usize>> {
        const NEW: u16 = 0xFFFF;
        let tag = self.u16()?;
        let big = if tag == 0x7FFF { self.u32()? } else { u32::from(tag & 0x8000) << 16 | u32::from(tag & 0x7FFF) };
        let index = (big & 0x7FFF_FFFF) as usize;
        if big & 0x8000_0000 == 0 {
            return Ok(Err(index));
        }
        if tag == NEW {
            let schema = self.u16()?;
            let name = if self.style.hidden {
                let (count, _) = self.length()?;
                unpack_name(self.bytes(count)?)?
            } else {
                let count = self.u16()?;
                // The types that scripts declare have Japanese names.
                encoding_rs::SHIFT_JIS.decode_without_bom_handling(self.bytes(count.into())?).0.into_owned()
            };
            let class = Class::new(&name, schema);
            self.loaded.push(Loaded::Class(class.clone()));
            return Ok(Ok(class));
        }
        match self.loaded.get(index) {
            Some(Loaded::Class(class)) => Ok(Ok(class.clone())),
            _ => bail!("rUGP archive has no class {index} at {:#x}", self.at),
        }
    }
    /// A class whose version is all that is told of it here.
    pub fn declared(&mut self, name: &str) -> Result<()> {
        let schema = self.u16()?;
        self.loaded.push(Loaded::Class(Class::new(name, schema)));
        Ok(())
    }
    pub fn class(&mut self) -> Result<Class> {
        self.tag()?.map_err(|index| anyhow::anyhow!("rUGP class expected, not object {index}"))
    }
    /// Type of a variable that is declared by it alone.
    pub fn kind(&mut self) -> Result<Class> {
        match self.u16()? {
            0x1E57 => match self.tag()? {
                Ok(class) => Ok(Class::new(&format!("*{}", class.name), class.schema)),
                Err(_) => Ok(Class::new("*", 0)),
            },
            0x2D6B | 0x2F1A => {
                self.u16()?;
                let count = self.u16()?;
                let name = encoding_rs::SHIFT_JIS.decode_without_bom_handling(self.bytes(count.into())?).0;
                Ok(Class::new(&name, 0))
            }
            // A message, by its name.
            0x369E if self.style.schema > 0x13 => {
                self.message()?.map_err(|index| anyhow::anyhow!("rUGP message expected, not object {index}"))
            }
            0x369E => {
                self.u16()?;
                let count = self.u16()?;
                let name = encoding_rs::SHIFT_JIS.decode_without_bom_handling(self.bytes(count.into())?).0;
                Ok(Class::new(name.trim_start_matches(|c: char| !c.is_ascii_uppercase()), 0))
            }
            other => bail!("unknown rUGP type {other:#06x} at {:#x}", self.at),
        }
    }
    /// The class of an object that is no object of the tree; its content
    /// follows. Its name is never packed.
    pub fn foreign(&mut self) -> Result<Option<Class>> {
        let hidden = std::mem::take(&mut self.style.hidden);
        let class = self.tag();
        self.style.hidden = hidden;
        match class? {
            Ok(class) => {
                self.loaded.push(Loaded::Null);
                Ok(Some(class))
            }
            Err(0) => Ok(None),
            Err(index) => bail!("rUGP object {index} is used again at {:#x}", self.at),
        }
    }
    /// The class of a message, or the number of something seen before.
    pub fn message(&mut self) -> Result<std::result::Result<Class, usize>> {
        let tag = self.u16()?;
        let big = if tag == 0x7FFF { self.u32()? } else { u32::from(tag & 0x8000) << 16 | u32::from(tag & 0x7FFF) };
        let index = (big & 0x7FFF_FFFF) as usize;
        if big & 0x8000_0000 == 0 {
            return Ok(Err(index));
        }
        if tag == u16::MAX {
            let schema = self.u8()?.into();
            let mut count = 0;
            loop {
                let byte = self.u8()?;
                count = count << 7 | usize::from(byte & 0x7F);
                ensure!(count < 0x400, "damaged rUGP message name");
                if byte & 0x80 == 0 {
                    break;
                }
            }
            let name = encoding_rs::SHIFT_JIS.decode_without_bom_handling(self.bytes(count)?).0;
            let class = Class::new(&name, schema);
            self.loaded.push(Loaded::Class(class.clone()));
            return Ok(Ok(class));
        }
        match self.loaded.get(index) {
            Some(Loaded::Class(class)) => Ok(Ok(class.clone())),
            _ => bail!("rUGP archive has no message {index} at {:#x}", self.at),
        }
    }
    /// A message that begins here counts among what was seen; gives its number.
    pub fn enter(&mut self) -> usize {
        self.loaded.push(Loaded::Null);
        self.loaded.len() - 1
    }
    /// The name of a value in a message, behind the type of that value. Newer
    /// ones have the name of the type and the number of the member.
    pub fn member(&mut self) -> Result<Arc<str>> {
        let kind = self.kind()?;
        let tag = match self.u16()? {
            u16::MAX if self.style.hidden => {
                let name: Arc<str> = format!("{} {:x}", kind.name, self.u32()?).into();
                self.loaded.push(Loaded::Member(name.clone()));
                return Ok(name);
            }
            u16::MAX => {
                let count = usize::from(self.u16()?);
                ensure!((1..0x100).contains(&count), "damaged rUGP member name");
                let name = &self.bytes(count)?[1..];
                let name: Arc<str> = encoding_rs::SHIFT_JIS.decode_without_bom_handling(name).0.into();
                self.loaded.push(Loaded::Member(name.clone()));
                return Ok(name);
            }
            0x7FFF => self.u32()?,
            tag => (tag & 0x7FFF).into(),
        };
        match self.loaded.get((tag & 0x7FFF_FFFF) as usize) {
            Some(Loaded::Member(name)) => Ok(name.clone()),
            _ => bail!("rUGP archive has no member {tag:#x} at {:#x}", self.at),
        }
    }
    fn inner(&mut self, class: Class, flags: u16) -> Result<Arc<Refer<M::Object>>> {
        ensure!(self.depth < 64, "rUGP objects are nested too deep");
        let refer = Arc::new(Refer { class, name: "".into(), flags, place: None, up: None, inner: Default::default() });
        self.loaded.push(Loaded::Refer(refer.clone()));
        self.depth += 1;
        let object = M::read(&refer.class, self).with_context(|| refer.class.name.to_string())?;
        self.depth -= 1;
        let _ = refer.inner.set(object);
        Ok(refer)
    }
    fn seen(&self, index: usize) -> Result<Link<M::Object>> {
        match self.loaded.get(index) {
            Some(Loaded::Null) => Ok(None),
            Some(Loaded::Refer(refer)) => Ok(Some(refer.clone())),
            _ => bail!("rUGP archive has no object {index} at {:#x}", self.at),
        }
    }
    /// An object that is written here, or was before.
    pub fn object(&mut self) -> Result<Link<M::Object>> {
        match self.tag()? {
            Ok(class) => Ok(Some(self.inner(class, 0)?)),
            Err(index) => self.seen(index),
        }
    }
    /// A reference to an object of the tree.
    pub fn link(&mut self) -> Result<Link<M::Object>> {
        if !self.linked {
            self.linked = true;
            let count = match self.u8()? {
                u8::MAX => self.u16()?,
                count => count.into(),
            };
            let mut above = self.above.clone();
            for _ in 0..count {
                self.loaded.push(above.clone().map_or(Loaded::Null, Loaded::Refer));
                above = above.and_then(|own| own.up.clone());
            }
        }
        let class = match self.tag()? {
            Ok(class) => class,
            Err(index) => return self.seen(index),
        };
        let flags = self.u16()?;
        // The first version marks them in one of two ways.
        let inline = if self.style.schema < 0x10 { 0x42 } else { 0x40 };
        if flags & inline != 0 {
            return Ok(Some(self.inner(class, flags)?));
        }
        let (mut name, at) = if self.style.hidden || flags & 0x108 == 0x108 {
            (String::new(), Some(place(self.u32()?, self.u32()?)))
        } else {
            (self.text()?, None)
        };
        ensure!(self.depth < 64, "rUGP references are nested too deep");
        self.depth += 1;
        let up = self.link()?;
        self.depth -= 1;
        let index = self.prior(flags)?;
        if self.style.hidden {
            name = unnamed(&class, flags, index, at);
        }
        let refer = Refer { class, name: name.into(), flags, place: at, up, inner: Default::default() };
        let refer = Arc::new(refer);
        self.loaded.push(Loaded::Refer(refer.clone()));
        Ok(Some(refer))
    }
    fn prior(&mut self, flags: u16) -> Result<u32> {
        match flags & 7 {
            0 if flags & 0x8000 != 0 || self.style.hidden => self.u8().map(u32::from),
            0 => self.u16().map(u32::from),
            1 => self.u32(),
            other => bail!("unknown rUGP reference kind {other} at {:#x}", self.at),
        }
    }

    /// Takes the cipher from a run of bytes that knows its length.
    pub fn sealed(&mut self, mut key: u32) -> Result<Vec<u8>> {
        let size = !(self.u32()? ^ 0xC92E_568B);
        ensure!(size == (self.u32()? ^ 0xC92E_568F) >> 3, "rUGP data does not have the expected cipher");
        let size = size as usize;
        ensure!(size <= self.left(), "rUGP data ends early");
        let mut out = Vec::with_capacity(size);
        while out.len() < size {
            let count = (size - out.len()).min(32);
            let mut sum = 0u32;
            for (i, byte) in self.bytes(count)?.iter().enumerate() {
                let byte = byte ^ key as u8;
                sum = sum.wrapping_add(u32::from(byte) * (count - i) as u32);
                key = !((key >> 15 & 1).wrapping_add(key.wrapping_mul(2)).wrapping_add(0xA3B3_76C9));
                out.push(byte);
            }
            ensure!(self.u16()? == sum as u16, "damaged rUGP data");
        }
        Ok(out)
    }

    fn head(&mut self) -> Result<u32> {
        let mark = self.u32()?;
        self.style.hidden = mark == HIDDEN;
        let from = self.at;
        match self.u16()? {
            schema @ 0x10..=0x3FFF => {
                self.style.schema = schema;
                if schema > 0x10 {
                    self.u16()?;
                }
            }
            _ => self.at = from,
        }
        Ok(mark)
    }
}

/// Reads the head of an object's stream, and gives the class and a reader for
/// what follows.
pub fn open<'a, M: Model>(data: &'a [u8], class: &Class, own: Refer<M::Object>, style: Style) -> Result<(Class, Reader<'a, M>)> {
    let own = Arc::new(own);
    if style.hidden {
        let mut reader = Reader::new(data, style, None);
        reader.loaded = vec![Loaded::Null, Loaded::Null, Loaded::Null, Loaded::Refer(own.clone()), Loaded::Null];
        (reader.above, reader.linked) = (own.up.clone(), style.schema < 0x13);
        let kind = reader.u8()?;
        let schema = if kind & 4 != 0 { reader.u16()? } else { reader.u8()?.into() };
        match kind & 3 {
            2 => drop(reader.u16()?),
            3 => drop(reader.u32()?),
            _ => {}
        }
        // Things that belong to it but are named before it.
        if kind & 0x80 != 0 {
            for _ in 0..reader.u8()? & 3 {
                let own = reader.link()?;
                reader.before.push(own);
            }
        }
        return Ok((Class { name: class.name.clone(), schema }, reader));
    }
    let mut reader = Reader::<M>::new(data, Style::default(), None);
    reader.loaded.truncate(2);
    let mark = reader.head()?;
    ensure!(OBJECTS.contains(&mark), "not a rUGP object");
    let class = reader.class()?;
    reader.loaded.push(Loaded::Refer(own));
    Ok((class, reader))
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: Arc<str>,
    pub class: Class,
    /// It is a variable that is known by its type only.
    pub typed: bool,
    /// Its place among the arguments of its function, for such a variable.
    pub index: u32,
    pub flags: u16,
    pub place: Option<Place>,
    pub up: Option<usize>,
    pub kids: Vec<usize>,
}

/// All objects of one file. The first one is the top.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    pub style: Style,
    names: HashMap<(usize, Arc<str>), usize>,
    places: HashMap<u64, usize>,
}

/// Stands for objects while the tree is read; it holds none itself.
enum Nothing {}
impl Model for Nothing {
    type Object = ();
    fn read(class: &Class, _: &mut Reader<Self>) -> Result<()> {
        bail!("unexpected {} in a rUGP tree", class.name)
    }
}

/// What an object is called that has no name: its number among the variables
/// of its function, or the place where it lies.
fn unnamed(class: &Class, flags: u16, index: u32, at: Option<Place>) -> String {
    let at = at.unwrap_or_default();
    if flags & 7 == 1 { format!("#{index:x}:{}", class.name) } else { format!("@{:x}:{:x}:{}", at.at, at.size, class.name) }
}
/// The class and the place that such a name tells.
pub fn placed(name: &str) -> Option<(&str, Place)> {
    let mut parts = name.strip_prefix('@')?.split(':');
    let at = u64::from_str_radix(parts.next()?, 16).ok()?;
    let size = u32::from_str_radix(parts.next()?, 16).ok()?;
    Some((parts.next()?, Place { at, size }))
}

/// An object that only its path tells of, as [`Refer::path`] gives it.
pub fn refer<O>(path: &str) -> Option<Refer<O>> {
    let mut up = None;
    for name in path.split('/') {
        let (class, place) = match placed(name) {
            Some((class, place)) => (class, Some(place)),
            None => (name.strip_prefix('#')?.split_once(':')?.1, None),
        };
        // Known by their place, or by their number.
        let flags = if place.is_some() { 8 } else { 1 };
        let own = Refer { class: Class::new(class, 0), name: name.into(), flags, place, up, inner: Default::default() };
        up = Some(Arc::new(own));
    }
    Arc::into_inner(up?)
}

impl Tree {
    /// Whether a file that begins so may be an archive.
    pub fn known(head: &[u8; 4]) -> bool {
        matches!(u32::from_le_bytes(*head), PLAIN | HIDDEN)
    }
    /// Reads the tree of a file, and gives the project's settings behind it
    /// where they are with it.
    pub fn parse(data: &[u8]) -> Result<(Self, Vec<u8>)> {
        let mut reader = Reader::<Nothing>::inside(data, Style::default());
        let mark = reader.head()?;
        ensure!(matches!(mark, PLAIN | HIDDEN), "not a rUGP archive");
        let class = reader.class()?;
        let mut tree = Self { style: reader.style, ..Self::default() };
        reader.loaded.push(Loaded::Null);
        tree.nodes.push(Node {
            name: "".into(), class, typed: false, index: 0, flags: 0, place: None, up: None, kids: vec![],
        });
        tree.kids(&mut reader, 0, 0)?;
        let rest = if tree.style.hidden { reader.sealed(DATA_KEY)? } else { reader.data[reader.at..].to_vec() };
        Ok((tree, rest))
    }
    fn kids(&mut self, reader: &mut Reader<Nothing>, up: usize, depth: usize) -> Result<()> {
        // Those of a hidden tree that are read with their object.
        if self.style.hidden && self.nodes[up].flags & 0x200 != 0 {
            return Ok(());
        }
        ensure!(depth < 64, "rUGP tree is too deep");
        for _ in 0..reader.count()? {
            ensure!(self.nodes.len() < NODES, "rUGP tree is too large");
            let mut name: Arc<str> = if self.style.hidden { "".into() } else { reader.text()?.into() };
            if !self.style.hidden {
                reader.loaded.push(Loaded::Null);
            }
            let flags = reader.u16()?;
            let index = reader.prior(flags)?;
            let typed = flags & 7 == 1;
            let class = if typed { reader.kind()? } else { reader.class()? };
            let own = self.nodes.len();
            let at = if flags & 8 != 0 {
                let (at, size) = (reader.u32()?, reader.u32()?);
                Some(if self.style.hidden { place(at, size) } else { Place { at: at.into(), size } })
            } else {
                None
            };
            if self.style.hidden {
                name = unnamed(&class, flags, index, at).into();
            }
            if let Some(at) = at {
                self.places.entry(at.at).or_insert(own);
            }
            if !name.is_empty() {
                self.names.entry((up, name.clone())).or_insert(own);
            }
            self.nodes.push(Node { name, class, typed, index, flags, place: at, up: Some(up), kids: vec![] });
            self.nodes[up].kids.push(own);
            self.kids(reader, own, depth + 1)?;
        }
        Ok(())
    }
    pub fn child(&self, up: usize, name: &str) -> Option<usize> {
        self.names.get(&(up, Arc::from(name))).copied()
    }
    pub fn find<'n>(&self, path: impl IntoIterator<Item = &'n str>) -> Option<usize> {
        path.into_iter().try_fold(0, |up, name| self.child(up, name))
    }
    pub fn at(&self, place: Place) -> Option<usize> {
        self.places.get(&place.at).copied()
    }
    pub fn path(&self, node: usize) -> String {
        let mut path = vec![];
        let mut at = Some(node);
        while let Some(own) = at.filter(|own| *own != 0) {
            path.push(&*self.nodes[own].name);
            at = self.nodes[own].up;
        }
        path.reverse();
        path.join("/")
    }
    /// What the object of a node is to itself.
    pub fn own<O>(&self, node: usize) -> Refer<O> {
        let own = &self.nodes[node];
        Refer {
            class: own.class.clone(),
            name: own.name.clone(),
            flags: own.flags,
            place: own.place,
            up: own.up.filter(|up| *up != 0).map(|up| Arc::new(self.own(up))),
            inner: Default::default(),
        }
    }
}

/// One file of a game that is cut into several.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub at: u64,
    pub size: u64,
}

/// Contents of an index file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub title: String,
    /// Where the tree lies.
    pub tree: Place,
    pub parts: Vec<Part>,
}

fn lanes(data: &[u8], count: usize) -> Vec<u8> {
    let each = data.len() / count;
    let mut out = data.to_vec();
    for lane in 0..count {
        for i in 0..each {
            out[i * count + lane] = data[lane * each + i];
        }
    }
    out
}

fn unseal(data: &[u8]) -> Vec<u8> {
    let mut out = lanes(data, 6);
    let mut sum = 0u8;
    for byte in &mut out {
        *byte = byte.wrapping_sub(sum);
        sum = sum.wrapping_add(*byte);
        *byte ^= 0xA5;
    }
    let mut out = lanes(&out, 5);
    sum = 0;
    for byte in out.iter_mut().rev() {
        *byte = byte.wrapping_sub(sum);
        sum = sum.wrapping_add(*byte);
    }
    let mut out = lanes(&out, 3);
    for three in out.chunks_exact_mut(3) {
        three.iter_mut().zip([0x18, 0x3F, 0xE2]).for_each(|(byte, key)| *byte ^= key);
    }
    out
}

impl Index {
    pub fn parse(file: &[u8]) -> Result<Self> {
        let sealed = Reader::<Nothing>::inside(file, Style::default()).sealed(INDEX_KEY)?;
        let data = unseal(&sealed);
        let mut r = Reader::<Nothing>::inside(&data, Style::default());
        ensure!(r.head()? == INDEX, "not a rUGP index");
        ensure!(&*r.class()?.name == "CObjectArcMan", "not a rUGP index");
        ensure!(r.count()? == 0, "objects in a rUGP index");
        let version = r.u32()?;
        ensure!((6..=10).contains(&version), "unknown rUGP index version {version}");
        r.bytes(6)?;
        if version >= 10 {
            r.bytes(8)?;
        }
        r.bytes(12)?;
        let (at, size) = (r.u32()?, r.u32()?);
        r.u32()?;
        if version >= 8 {
            r.u32()?;
        }
        let mut title = r.text()?;
        r.u32()?;
        r.text()?;
        r.u32()?;
        // A key, the path in the registry, and the name that the window shows.
        r.text()?;
        r.text()?;
        let own = r.text()?;
        if title.is_empty() {
            title = own;
        }
        r.u32()?;
        r.text()?;
        for _ in 0..r.count()? {
            r.text()?;
        }
        r.u32()?;
        if version >= 9 {
            r.text()?;
        }
        if version >= 7 {
            r.text()?;
        }
        if version >= 5 {
            r.u32()?;
        }
        let mut parts = vec![];
        for _ in 0..r.count()? {
            if r.u8()? != 0 {
                parts.push(part(&mut r)?);
            }
        }
        Ok(Self { title, tree: Place { at: u64::from(at) << 2, size: size << 2 }, parts })
    }
}

fn part(r: &mut Reader<Nothing>) -> Result<Part> {
    let version = r.u16()?;
    if version >= 7 {
        r.bytes(9)?;
        r.text()?;
    }
    for _ in 0..5 {
        r.text()?;
    }
    r.bytes(16)?;
    r.bytes(if version < 6 { 8 } else { 4 })?;
    let name = r.text()?;
    let (at, size) = (r.i64()?, r.i64()?);
    if version < 6 {
        r.i64()?;
    }
    r.u32()?;
    r.text()?;
    r.bytes(20)?;
    r.text()?;
    let count = r.count()?;
    r.bytes(count * 4)?;
    let size = u64::try_from(size)?;
    r.bytes(size.div_ceil(1 << 16).div_ceil(8) as usize)?;
    Ok(Part { name, at: u64::try_from(at)? << 2, size })
}

const RATES: [i32; 9] = [44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000];
const BITS: [[i32; 15]; 2] = [
    [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
];

/// Length of a layer 3 frame behind its header.
fn frame_length(header: u32) -> Option<usize> {
    let rate = (header >> 10 & 3) as usize;
    if rate == 3 {
        return None;
    }
    let (low, rate) = if header & 1 << 20 == 0 {
        (1, rate + 6)
    } else {
        let low = (!(header >> 19) & 1) as usize;
        (low, rate + low * 3)
    };
    let bits = *BITS[low].get((header >> 12 & 15) as usize).filter(|bits| **bits > 0)?;
    let length = bits * 144_000 / (RATES[rate] << low) + (header >> 9 & 1) as i32 - 4;
    usize::try_from(length).ok()
}

/// Puts the headers back into a sound whose layer 3 frames were shortened.
pub fn rha_to_mp3(data: &[u8]) -> Result<Vec<u8>> {
    let short = |at: usize| data.get(at..at + 2).map(|p| u16::from_be_bytes([p[0], p[1]]));
    let schema = short(0).context("empty sound")?;
    let plain = schema & 0x10F == 4;
    ensure!(plain || schema == 0x10B, "unknown sound schema {schema:#x}");
    let mut at = if plain { 0 } else { 2 };
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    while let Some(own) = short(at) {
        at += 2;
        let own = u32::from(own);
        let (mut added, mut with) = (0, 0);
        let header = if plain {
            0xFFFB_0000 | own
        } else {
            if own & 0x3000 != 0 {
                added = usize::from(short(at).context("the sound ends in a frame head")?.swap_bytes());
                with = if own & 0x1000 != 0 { 0 } else { 0xFF };
                at += 2;
            }
            (own & 0xF) << 4 | (own & 0x7F0) << 5 | (own & 0x800) << 8 | 0xFFF3_0004
        };
        let length = frame_length(header).filter(|length| added <= *length);
        let length = length.with_context(|| format!("bad sound frame {header:#x} at {at:#x}"))?;
        // The last frame may be cut.
        let Some(body) = data.get(at..at + length - added) else { break };
        out.extend(header.to_be_bytes());
        out.extend(body);
        out.resize(out.len() + added, with);
        at += length - added;
        if header & 1 << 16 == 0 {
            let Some(check) = data.get(at..at + 2) else { break };
            out.extend(check);
            at += 2;
        }
    }
    ensure!(!out.is_empty(), "the sound has no frames");
    Ok(out)
}

/// Whether bytes begin like a file with a plain tree.
pub fn is_rio(head: &[u8]) -> bool {
    head.starts_with(&PLAIN.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Texts;
    impl Model for Texts {
        type Object = String;
        fn read(_: &Class, r: &mut Reader<Self>) -> Result<String> {
            r.text()
        }
    }
    fn class(out: &mut Vec<u8>, name: &str, schema: u16) {
        out.extend([0xFF, 0xFF]);
        out.extend(schema.to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(name.as_bytes());
    }
    fn text(out: &mut Vec<u8>, text: &str) {
        out.push(text.len() as u8);
        out.extend(text.as_bytes());
    }

    #[test]
    fn shortened_sounds_get_their_heads_back() -> Result<()> {
        // 128 kbit/s at 44100 Hz: 417 bytes with the head.
        let own: u32 = 0xFFFB_9004;
        let own = (own >> 4 & 0xF) | (own >> 5 & 0x7F0) | (own >> 8 & 0x800);
        let mut data = vec![1, 0x0B];
        data.extend((own as u16 | 0x1000).to_be_bytes());
        data.extend(400u16.to_le_bytes());
        data.extend([7; 13]);
        let out = rha_to_mp3(&data)?;
        assert_eq!((out.len(), &out[..4], &out[4..18]), (417, &[0xFF, 0xFB, 0x90, 4][..], &[&[7; 13][..], &[0]].concat()[..]));
        assert!(rha_to_mp3(&[9, 9]).is_err());
        Ok(())
    }

    #[test]
    fn a_plain_tree_and_an_object_are_read() -> Result<()> {
        let mut file = PLAIN.to_le_bytes().to_vec();
        class(&mut file, "CProject", 2);
        file.extend(1u16.to_le_bytes());
        text(&mut file, "a");
        file.extend([8, 0, 0, 0]);
        class(&mut file, "CBox", 3);
        file.extend(0x100u32.to_le_bytes());
        file.extend(7u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        text(&mut file, "b");
        // The same class again, by its number.
        file.extend([0, 0, 0, 0, 5, 0x80, 0, 0]);
        let (tree, rest) = Tree::parse(&file)?;
        assert!(rest.is_empty());
        let b = tree.find(["a", "b"]).unwrap();
        assert_eq!((tree.path(b).as_str(), &tree.nodes[b].class), ("a/b", &Class::new("CBox", 3)));
        assert_eq!(tree.nodes[1].place, Some(Place { at: 0x100, size: 7 }));

        let mut own = OBJECTS[0].to_le_bytes().to_vec();
        class(&mut own, "CBox", 3);
        // Itself, then one written on the spot, then that one again.
        own.extend([3, 0]);
        class(&mut own, "CStr", 0);
        own.extend([0x40, 0]);
        text(&mut own, "hi");
        own.extend([5, 0]);
        // One by name, below this one.
        class(&mut own, "CInt", 0);
        own.extend([0, 0]);
        text(&mut own, "c");
        own.extend([3, 0, 0, 0]);
        let (found, mut r) = open::<Texts>(&own, &tree.nodes[b].class, tree.own(b), tree.style)?;
        assert_eq!(found, Class::new("CBox", 3));
        assert_eq!(r.link()?.unwrap().path(), ["a", "b"]);
        assert_eq!(r.link()?.unwrap().inner.get().unwrap(), "hi");
        assert_eq!(r.link()?.unwrap().inner.get().unwrap(), "hi");
        assert_eq!(r.link()?.unwrap().path(), ["a", "b", "c"]);
        assert_eq!(r.left(), 0);
        Ok(())
    }

    #[test]
    fn texts_have_three_lengths_and_two_widths() -> Result<()> {
        let data = [1, 0x82, 0xFF, 2, 0, 0x82, 0xA0, 0xFF, 0xFE, 0xFF, 1, 0x42, 0x30];
        let mut r = Reader::<Texts>::inside(&data[2..], Style::default());
        assert_eq!((r.text()?, r.text()?, r.left()), ("あ".into(), "あ".into(), 0));
        Ok(())
    }

    #[test]
    fn packed_names_have_a_common_first_letter() -> Result<()> {
        let mut bits = vec![0u8];
        for c in b"Rsa" {
            bits.push(0);
            let own = SIXTEEN[0].iter().position(|own| own == c).unwrap();
            bits.extend((0..4).map(|i| (own >> i & 1) as u8));
        }
        let packed: Vec<u8> = bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |v, (i, b)| v | b << i)).collect();
        assert_eq!(unpack_name(&packed)?, "CRsa");
        Ok(())
    }

    #[test]
    fn places_are_undone() {
        assert_eq!(place(0xA2FB_6AD1 + 3, 0xE7B5_D9F8).at, 12);
        let size = 0x12_3456u32;
        let a = size << 13 | (size >> 19).wrapping_add(size & 0xFFF) & 0x1FFF;
        assert_eq!(place(0, a.wrapping_add(0xE7B5_D9F8)).size & 0x7_FFFF, size & 0x7_FFFF);
    }

    #[test]
    fn a_cipher_is_checked() {
        let data = [0u8; 16];
        assert!(Reader::<Texts>::inside(&data, Style::default()).sealed(DATA_KEY).is_err());
    }
}
