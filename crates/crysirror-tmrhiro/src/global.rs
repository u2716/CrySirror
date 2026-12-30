// SPDX-License-Identifier: MPL-2.0
//! The .000 record is global to the game, independent of numbered saves.
//! Preserve the unmodelled preferences and update only known fields.
use super::*;
use crysirror_resource::io::read_all_checked;
const READ: usize = 4608;
const PREF: usize = READ + 0xfa000;
const NAMES: usize = PREF + 23;
const SIZE: usize = NAMES + 80 + 8 + 10;
const BANKS: [(&str, usize, usize); 4] = [
    ("$sys", 0, 256),
    ("$sta", 256, 256),
    ("$hsc", 512, 2048),
    ("$cgv", 2560, 2048),
];

pub struct Global {
    pub lists: playlist::Lists,
    bytes: Vec<u8>,
    cg: Vec<String>,
    scenes: Vec<String>,
}
pub fn path() -> Result<VfsPath> {
    Ok(VfsPath::new(Mount::Save, "save/savedata.000")?)
}
impl Default for Global {
    fn default() -> Self {
        let mut bytes = vec![0; SIZE];
        bytes[PREF + 2] = 2;
        bytes[PREF + 6] = 2;
        for (i, v) in [4, 8, 9, 9].into_iter().enumerate() {
            bytes[PREF + 8 + 4 * i] = v;
        }
        Self {
            lists: Default::default(),
            bytes,
            cg: vec![],
            scenes: vec![],
        }
    }
}
impl Global {
    // 41A51F indexes lines, including blank lines between the two sections.
    fn index(&mut self, raw: &[u8]) -> Result<()> {
        let mut group = None;
        for line in raw.strip_suffix(b"\n").unwrap_or(raw).split(|&v| v == 10) {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.eq_ignore_ascii_case(b"[CG]") {
                group = Some(false);
                continue;
            }
            if line.eq_ignore_ascii_case(b"[HSC]") {
                group = Some(true);
                continue;
            }
            let Some(scene) = group else { continue };
            let items = if scene {
                &mut self.scenes
            } else {
                &mut self.cg
            };
            ensure!(items.len() < 2048 && line.len() < 128, "invalid VAR index");
            items.push(text(line)?.to_ascii_lowercase());
        }
        Ok(())
    }
    pub fn tick_line(&mut self, script: i32, pc: usize) -> bool {
        if !(0..2000).contains(&script) || pc >= 4096 {
            return false;
        }
        let byte = &mut self.bytes[READ + 512 * script as usize + pc / 8];
        let mask = 1 << (pc % 8);
        let new = *byte & mask == 0;
        *byte |= mask;
        new
    }
}
impl Player {
    pub fn start_global(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let store = h.storage(self.id)?;
        let src = VfsPath::new(Mount::Asset, &format!("{}/srp/var", self.stage.root))?;
        self.wait = Wait::Global(self.pool.spawn(move |cancel| {
            let mut global = Global::default();
            cancel.check()?;
            if store.exists(&src) {
                let r = store.open_asset(&src)?;
                global.index(&read_all_checked(r.as_ref(), 1 << 20, &|| cancel.check())?)?;
            }
            let p = path()?;
            if store.metadata(Mount::Save, p.relative())?.is_some() {
                let r = store.open_read(&p)?;
                ensure!(r.len()? == SIZE as u64, "unsupported savedata.000 layout");
                global.bytes = read_all_checked(r.as_ref(), SIZE as u64, &|| cancel.check())?;
            }
            cancel.check()?;
            let path = playlist::Lists::path()?;
            if store.metadata(Mount::Save, path.relative())?.is_some() {
                let r = store.open_read(&path)?;
                global.lists = playlist::Lists::read(&read_all_checked(
                    r.as_ref(),
                    playlist::Lists::SIZE as u64,
                    &|| cancel.check(),
                )?)?;
            }
            Ok(global)
        })?);
        Ok(())
    }
    pub fn apply_global(&mut self, global: Global) -> Result<()> {
        let src = &global.bytes;
        for (bank, offset, count) in BANKS {
            for (i, &v) in src[offset..offset + count].iter().enumerate() {
                if v != 0 {
                    self.vars.0.insert((bank.into(), i), v);
                }
            }
        }
        for (offset, names, seen) in [
            (512, &global.scenes, &mut self.played),
            (2560, &global.cg, &mut self.stage.seen),
        ] {
            for (i, name) in names.iter().enumerate() {
                if src[offset + i] != 0 && !name.is_empty() {
                    seen.insert(name.clone());
                }
            }
        }
        for (i, name) in self.names.iter_mut().enumerate() {
            let at = NAMES + i * 20;
            let b = src[at..at + 20].split(|&v| v == 0).next().unwrap();
            if !b.is_empty() {
                *name = text(b)?;
            }
        }
        self.global = global;
        Ok(())
    }
    pub fn global_bytes(&self) -> Result<Vec<u8>> {
        let mut data = self.global.bytes.clone();
        for (bank, offset, count) in BANKS {
            data[offset..offset + count].fill(0);
            for ((key, i), value) in &self.vars.0 {
                if key == bank && *i < count {
                    data[offset + i] = *value;
                }
            }
        }
        for (offset, names, seen) in [
            (512, &self.global.scenes, &self.played),
            (2560, &self.global.cg, &self.stage.seen),
        ] {
            for (i, name) in names.iter().enumerate() {
                if seen.contains(name) {
                    data[offset + i] = 1;
                }
            }
        }
        for (i, name) in self.names.iter().enumerate() {
            let at = NAMES + 20 * i;
            let (s, _, bad) = encoding_rs::SHIFT_JIS.encode(name);
            ensure!(!bad && s.len() < 20, "invalid global name");
            data[at..at + 20].fill(0);
            data[at..at + s.len()].copy_from_slice(&s);
            data[NAMES + 81 + 2 * i] = u8::from(name != &self.defaults[i]);
        }
        Ok(data)
    }
    pub fn quit(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let lists = self.global.lists.encode()?;
        let data = self.global_bytes()?;
        let store = h.storage(self.id)?;
        self.wait = Wait::Closing(self.pool.spawn(move |cancel| {
            cancel.check()?;
            store.write_atomic(&path()?, &data)?;
            store.write_atomic(&playlist::Lists::path()?, &lists)?;
            Ok(())
        })?);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indexes_and_read_bits_are_bounded() -> Result<()> {
        let mut state = Global::default();
        state.index(b"[CG]\r\nOne\r\n\r\n[HSC]\r\nPart\r\n")?;
        assert_eq!(state.cg, ["one", ""]);
        assert_eq!(state.scenes, ["part"]);
        assert_eq!(state.bytes.len(), 1_028_729);
        assert!(state.tick_line(1999, 4095));
        assert!(!state.tick_line(1999, 4095));
        assert!(!state.tick_line(2000, 0));
        assert_eq!(state.bytes[PREF - 1], 128);
        assert_eq!(state.bytes[PREF], 0);
        Ok(())
    }
}
