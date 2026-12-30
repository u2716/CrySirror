// SPDX-License-Identifier: MPL-2.0
//! Adv05 4130B0. Probe and load populate a separate 400-word bank.
// Only command 5 copies that bank into the active game. Use a separate
//! player format so native files are never overwritten or misidentified.
use super::*;
use crysirror_core::service::ClientStorage;
const HEADER: &[u8] = b"CrySirror/Adv05/1\0";
#[derive(Clone)]
pub(super) struct Bank {
    pub words: [i32; 400],
    pub names: [String; 2],
}
impl Bank {
    fn bytes(&self) -> Result<Vec<u8>> {
        let mut b = HEADER.to_vec();
        for v in self.words {
            b.extend(v.to_le_bytes())
        }
        for name in &self.names {
            let (raw, _, bad) = encoding_rs::SHIFT_JIS.encode(name);
            ensure!(!bad && raw.len() <= 255, "invalid saved name");
            b.push(raw.len() as u8);
            b.extend_from_slice(&raw);
        }
        Ok(b)
    }
    fn parse(bytes: &[u8]) -> Result<Self> {
        let mut b = bytes
            .strip_prefix(HEADER)
            .context("unrecognized player slot")?;
        let mut words = [0; 400];
        for v in &mut words {
            *v = long(b, 0)?;
            b = &b[4..];
        }
        let mut names: [String; 2] = Default::default();
        for name in &mut names {
            let n = *b.first().context("missing name length")? as usize;
            *name = script::sjis(b.get(1..1 + n).context("truncated name")?)?;
            b = &b[1 + n..];
        }
        ensure!(b.is_empty(), "trailing data in slot");
        Ok(Self { words, names })
    }
}
pub(super) enum Completion {
    Loaded(i32, Option<Bank>, bool),
    Overwrite(i32, bool),
    Written(i32, bool),
    Profile,
}
pub(super) fn path(name: &str) -> Result<VfsPath> {
    ensure!(
        !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != "..",
        "invalid slot name"
    );
    Ok(VfsPath::new(
        Mount::Save,
        &format!("kaguya/{}.slot", name.to_ascii_lowercase()),
    )?)
}
fn read(store: &dyn ClientStorage, path: &VfsPath) -> Result<Option<Bank>> {
    if !store.exists(path) {
        return Ok(None);
    }
    let r = store.open_read(path)?;
    let data = crysirror_resource::io::read_all(r.as_ref(), 4096)?;
    Ok(Some(Bank::parse(&data)?))
}
impl Player {
    pub(super) fn slot(&mut self, h: &mut dyn HostServices, b: &[u8]) -> Result<()> {
        let cmd = b[4];
        let dst = i32::from(word(b, 6)?);
        let index = i32::from(word(b, 8)?);
        match cmd {
            1 => self.vars.set(
                dst,
                *self
                    .bank
                    .words
                    .get(index as usize)
                    .context("invalid preview index")?,
            ),
            5 => {
                self.vars.global = self.bank.words;
                self.names = self.bank.names.clone();
            }
            0 | 2..=4 => {
                let key = self.name(index, b[5] & 1 != 0)?;
                let path = path(&key)?;
                let store = h.storage(self.id)?;
                let snapshot = Bank {
                    words: self.vars.global,
                    names: self.names.clone(),
                };
                self.wait = Wait::Storage(self.pool.spawn(move |cancel| {
                    cancel.check()?;
                    match cmd {
                        2 => Ok(Completion::Overwrite(dst, store.exists(&path))),
                        3 => Ok(Completion::Written(
                            dst,
                            store.write_atomic(&path, &snapshot.bytes()?).is_ok(),
                        )),
                        _ => Ok(Completion::Loaded(
                            dst,
                            read(store.as_ref(), &path)?,
                            cmd == 4,
                        )),
                    }
                })?);
            }
            _ => bail!("invalid save subcommand {cmd}"),
        }
        Ok(())
    }
    pub(super) fn apply_storage(&mut self, item: Completion) -> Result<()> {
        self.wait = Wait::Run;
        match item {
            Completion::Loaded(dst, bank, full) => {
                self.vars.set(dst, i32::from(bank.is_some()));
                if let Some(v) = bank {
                    self.bank.words = v.words;
                    if full {
                        self.bank.names = v.names;
                    }
                }
            }
            Completion::Overwrite(dst, true) => {
                self.stage.edit = Some("上書きしますか？  Enter / Esc".into());
                self.stage.dirty = true;
                self.wait = Wait::Confirm(dst);
            }
            Completion::Overwrite(dst, false) => self.vars.set(dst, 1),
            Completion::Written(dst, ok) => self.vars.set(dst, ok.into()),
            Completion::Profile => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bank_owns_globals_and_both_names() {
        let mut a = Bank {
            words: [0; 400],
            names: ["山".into(), "川".into()],
        };
        a.words[399] = -33;
        let b = a.bytes().unwrap();
        a.words[399] = 0;
        let read = Bank::parse(&b).unwrap();
        assert_eq!(read.words[399], -33);
        assert_eq!(read.names, a.names);
        for n in [0, 20, 300, b.len() - 1] {
            assert!(Bank::parse(&b[..n]).is_err());
        }
        assert!(path("../record.dat").is_err());
        assert_eq!(path("SAVE01.DAT").unwrap(), path("save01.dat").unwrap());
    }
}

// Adv05 4034C0 and 403590 select independent SCR/CGD lists by extension
// then compare the entire filename. Global unlocks outlive a slot restore.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Profile {
    seen: std::collections::BTreeSet<String>,
    pub persistent: [u16; 32],
    pub scenes: std::collections::BTreeSet<u16>,
    pub switches: std::collections::BTreeSet<u16>,
}
impl Profile {
    pub fn read(store: &dyn ClientStorage) -> Result<Self> {
        let path = VfsPath::new(Mount::Save, "kaguya/profile.json")?;
        if !store.exists(&path) {
            return Ok(Self::default());
        }
        let r = store.open_read(&path)?;
        let b = crysirror_resource::io::read_all(r.as_ref(), 4 << 20)?;
        Ok(serde_json::from_slice(&b)?)
    }
    fn gallery(&mut self, name: &str, mark: bool) -> Result<bool> {
        ensure!(
            name.rsplit_once('.').is_some_and(
                |(_, e)| e.eq_ignore_ascii_case("scr") || e.eq_ignore_ascii_case("cgd")
            ),
            "unknown gallery type {name}"
        );
        Ok(if mark {
            self.seen.insert(name.to_owned())
        } else {
            self.seen.contains(name)
        })
    }
}
impl Player {
    pub(super) fn persist(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let store = h.storage(self.id)?;
        let data = serde_json::to_vec(&self.profile)?;
        ensure!(data.len() <= 4 << 20, "profile size limit");
        self.wait = Wait::Storage(self.pool.spawn(move |cancel| {
            cancel.check()?;
            store.write_atomic(&VfsPath::new(Mount::Save, "kaguya/profile.json")?, &data)?;
            Ok(Completion::Profile)
        })?);
        Ok(())
    }
    pub(super) fn gallery(&mut self, h: &mut dyn HostServices, b: &[u8]) -> Result<()> {
        let flags = b[5];
        let key = self.name(i32::from(word(b, 6)?), flags & 32 != 0)?;
        if flags & 1 != 0 {
            if self.profile.gallery(&key, true)? {
                self.persist(h)?;
            }
        } else {
            ensure!(flags & 0x16 == 0x14, "invalid gallery flags {flags}");
            self.vars
                .set(long(b, 8)?, i32::from(self.profile.gallery(&key, false)?));
        }
        Ok(())
    }
}
#[test]
fn gallery_is_keyed_by_full_name_and_survives_serialization() {
    let mut p = Profile::default();
    assert!(!p.gallery("a.cgd", false).unwrap());
    assert!(p.gallery("a.cgd", true).unwrap());
    assert!(!p.gallery("a.cgd", true).unwrap());
    let mut q: Profile = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
    assert!(q.gallery("a.cgd", false).unwrap());
    assert!(!q.gallery("a.scr", false).unwrap());
    assert!(!q.gallery("A.cgd", false).unwrap());
    assert!(q.gallery("x.bmp", false).is_err());
}
