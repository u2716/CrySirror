// SPDX-License-Identifier: MPL-2.0
//! `SOB0` scripts, the `SOB2` function library and `SOB1` user variables.
use anyhow::{Context, Result, bail, ensure};

/// `(offset, value)` pairs that link a module into the address space.
pub(crate) type Links = Vec<(u32, u32)>;

pub(crate) struct Module {
    pub data: Vec<u8>,
    /// Addresses of user variables, by index.
    pub variables: Links,
    /// Native functions, by registration index.
    pub functions: Links,
    /// Addresses of the three interpreter variables.
    pub library_variables: Links,
    /// Offsets into the function library.
    pub library: Links,
    /// Offsets into this module.
    pub own: Links,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Variable {
    /// 0 a value, 1 a pointer to its data, 2 an array.
    pub kind: u8,
    /// 0, 1 or 2: which group of the save functions it belongs to.
    pub class: u8,
    pub offset: u32,
    pub size: u32,
}

pub(crate) struct Variables {
    pub data: Vec<u8>,
    pub list: Vec<Variable>,
    /// Words that point to another place of the data.
    pub own: Links,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(length).context("truncated SOB")?;
        self.0 = rest;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn word(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn links(&mut self, size: usize) -> Result<Links> {
        let count = self.word()? as usize;
        ensure!(count <= self.0.len() / 8, "SOB link count");
        let links = (0..count)
            .map(|_| Ok((self.word()?, self.word()?)))
            .collect::<Result<Links>>()?;
        if size > 0 {
            ensure!(
                links.iter().all(|(at, _)| *at as usize + 4 <= size),
                "SOB link outside its data"
            );
        }
        Ok(links)
    }
}

impl Module {
    pub fn parse(bytes: &[u8], library: bool) -> Result<Self> {
        let mut reader = Reader(bytes);
        let magic = if library { b"SOB2" } else { b"SOB0" };
        ensure!(reader.take(4)? == magic, "not a Lucifen SOB script");
        let length = reader.word()? as usize;
        let mut links = Reader(reader.take(length)?);
        let code = reader.word()?;
        let size = reader.word()? as usize;
        let data = reader.take(size)?.to_vec();
        ensure!(code as usize <= size, "SOB code length");
        let mut next = || links.links(size);
        let module = Self {
            variables: next()?,
            functions: next()?,
            library_variables: next()?,
            library: next()?,
            own: next()?,
            data,
        };
        ensure!(links.word()? == 0, "unknown SOB link table");
        Ok(module)
    }
}

impl Variables {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader(bytes);
        ensure!(reader.take(4)? == b"SOB1", "not Lucifen user variables");
        let size = reader.word()? as usize;
        let data = reader.take(size)?.to_vec();
        let count = reader.word()? as usize;
        ensure!(count <= reader.0.len() / 10, "SOB variable count");
        let mut list = Vec::with_capacity(count);
        for _ in 0..count {
            let variable = Variable {
                kind: reader.byte()?,
                class: reader.byte()?,
                offset: reader.word()?,
                size: reader.word()?,
            };
            if variable.kind > 2 || variable.class > 2 {
                bail!("unknown SOB variable {variable:?}");
            }
            ensure!(
                variable.offset as usize + variable.size as usize <= size,
                "SOB variable outside its data"
            );
            list.push(variable);
        }
        let own = reader.links(size)?;
        ensure!(reader.word()? == 0, "unknown SOB variable table");
        Ok(Self { data, list, own })
    }
}
