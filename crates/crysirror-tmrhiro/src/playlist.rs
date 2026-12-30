// SPDX-License-Identifier: MPL-2.0
//! 410DE0 / 410DF0. Ten 25-entry lists, with no header or count fields.
use super::*;
use crate::slots::{field, put};

#[derive(Default)]
pub struct Lists {
    pub selected: usize,
    pub entries: [Vec<(String, String)>; 10],
}
impl Lists {
    pub const SIZE: usize = 0x4650;
    pub fn path() -> Result<VfsPath> {
        Ok(VfsPath::new(Mount::Save, "save/savedata.201")?)
    }
    pub fn read(data: &[u8]) -> Result<Self> {
        ensure!(data.len() == Self::SIZE, "invalid savedata.201 length");
        let mut lists = Self::default();
        for (i, record) in data.as_chunks::<72>().0.iter().enumerate() {
            let title = field(&record[..40])?;
            let script = field(&record[40..])?;
            if title.is_empty() && script.is_empty() {
                continue;
            }
            ensure!(
                !title.is_empty() && !script.is_empty(),
                "incomplete playlist record"
            );
            lists.entries[i / 25].push((text(title)?, key(script)?));
        }
        Ok(lists)
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut data = vec![0; Self::SIZE];
        for (list, records) in self
            .entries
            .iter()
            .zip(data.as_chunks_mut::<1800>().0.iter_mut())
        {
            ensure!(list.len() <= 25, "too many playlist entries");
            for ((title, script), row) in
                list.iter().zip(records.as_chunks_mut::<72>().0.iter_mut())
            {
                put(title, &mut row[..40])?;
                put(script, &mut row[40..])?;
            }
        }
        Ok(data)
    }
    pub fn current(&self) -> &[(String, String)] {
        &self.entries[self.selected]
    }
}
