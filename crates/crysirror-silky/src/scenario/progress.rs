//! Profile-local, monotone unlock bank. A replay can compute earned bits in
//! private, but only an accepted live Flow can publish them. The Log, read
//! frontiers, movie results and manual slots are independent of these bits.
use super::{Flow, flow::Picture};
use anyhow::{Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const FILE: &str = "silky-fuyukuru-101-progress-v1.json";
pub(super) type Catalogue = super::spec::CgIndex;

#[derive(Default, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bank {
    pub cg: BTreeSet<u16>,
    pub music: u32,
    pub scenes: u16,
    pub menu: u8,
    pub read: [u32; 4],
}

impl Bank {
    // 4662f0 compares the base and the contiguous list of nonempty
    // differences. A lone slot 1 therefore occupies the first table column.
    pub fn publish(&mut self, index: &Catalogue, image: &Picture) {
        let key = std::iter::once(&image.path)
            .chain(&image.overlay)
            .chain(&image.overlay2)
            .chain(&image.alpha_patch)
            .cloned()
            .collect::<Vec<_>>();
        if let Some(&id) = index.get(&key) {
            self.cg.insert(id);
        }
    }
    pub fn merge(&mut self, earned: &Self) {
        self.cg.extend(earned.cg.iter().copied());
        self.scenes |= earned.scenes;
        self.music |= earned.music;
        self.menu |= earned.menu;
    }
    pub fn summary(&self) -> String {
        format!(
            "CG {}/520   Scene {}/9   Music {}/23",
            self.cg.len(),
            self.scenes.count_ones(),
            self.music.count_ones()
        )
    }
    pub fn load(storage: &dyn ClientStorage) -> Result<Self> {
        if storage.metadata(Mount::Save, FILE)?.is_none() {
            return Ok(Self::default());
        }
        let source = storage.open_read(&VfsPath::new(Mount::Save, FILE)?)?;
        let bytes = crysirror_resource::read_all(source.as_ref(), 8192)?;
        Self::decode(&bytes)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let data: Self = serde_json::from_slice(bytes)?;
        ensure!(
            data.cg.iter().all(|&n| n < 520)
                && data.menu < 1 << 6
                && data.scenes < 1 << 9
                && data.music < 1 << 23
                && data.read.iter().all(|&v| v <= 23000),
            "invalid Fuyukuru permanent state"
        );
        Ok(data)
    }
    pub fn store(&self, storage: &dyn ClientStorage) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        Self::decode(&bytes)?;
        storage.write_atomic(&VfsPath::new(Mount::Save, FILE)?, &bytes)?;
        Ok(())
    }
}
impl Flow {
    // MAIN clears the volatile VM bank at 0xb9. Collect script writes
    // before the transfer and at externally visible waits.
    pub(super) fn collect_flags(&mut self) {
        let bits = |start: usize, count: usize| {
            (0..count).fold(0u32, |bits, n| {
                bits | ((self.vm.vars.byte(start + n) != 0) as u32) << n
            })
        };
        self.earned.menu |= bits(3001, 6) as u8;
        self.earned.music |= bits(3051, 23);
        self.earned.scenes |= bits(3101, 9) as u16;
    }
}
#[test]
fn published_variants_and_earned_flags_are_monotone() -> Result<()> {
    let mut b = Bank::default();
    let mut p = Picture {
        path: "base".into(),
        overlay2: Some("b".into()),
        ..Default::default()
    };
    let index = Catalogue::from([
        (vec!["base".into(), "b".into()], 19),
        (vec!["base".into(), "a".into(), "b".into()], 57),
    ]);
    b.publish(&index, &p);
    p.overlay = Some("a".into());
    b.publish(&index, &p);
    b.music = 1 << 22;
    let mut reload = Bank::decode(&serde_json::to_vec(&b)?)?;
    reload.merge(&Bank::default());
    assert_eq!(reload.cg, BTreeSet::from([19, 57]));
    assert_eq!(reload.music, 1 << 22);
    reload.cg.insert(520);
    assert!(Bank::decode(&serde_json::to_vec(&reload)?).is_err());
    Ok(())
}
