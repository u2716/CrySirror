//! A save contains a receipt for a real wait, never a writable MES address.
//! Re-evaluate the bounded input history with the recorded branch decisions,
//! then compare the complete machine and presentation state before publishing.
use super::flow::{Command, Flow, Scripts};
use crate::{fuyukuru as spec, settings::Settings};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const LEGACY: &str = "silky-fuyukuru-101-v1.json";
const PREVIOUS: &str = "silky-fuyukuru-101-v2.json";
const FILE: &str = "silky-fuyukuru-101-v3.json";
// Eight 128x72 RGBA previews as JSON bytes plus the bounded receipt bank.
const LIMIT: usize = 2 << 20;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Preview {
    pub caption: String,
    pub date: String,
    pub rgba: std::sync::Arc<[u8]>,
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    pub module: String,
    pub label: i32,
    pub selecting: bool,
    #[serde(default)]
    pub chapter: bool,
    inputs: Vec<i32>,
    elapsed: u64,
    snow: Option<u32>,
    voice_frame: Option<u64>,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    seed: u32,
    movies: bool,
    outcomes: Vec<i32>,
    pub page: u32,
    digest: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
}
impl Flow {
    /// Prepare the complete wait on the loader before replacing the live session.
    pub(super) fn check_assets(&self, s: &dyn ClientStorage) -> Result<()> {
        let mut layers = vec![&self.bg.path];
        layers.extend(
            self.bg
                .overlay
                .iter()
                .chain(&self.bg.overlay2)
                .chain(&self.bg.alpha_patch),
        );
        layers.extend(self.portrait.iter().flatten());
        for actor in self.planes.values() {
            layers.push(&actor.body);
            layers.extend(actor.face.iter());
        }
        for path in layers {
            let size = crate::profile::dimensions(s, path)?;
            ensure!(
                size.into_iter().all(|v| (1..=8192).contains(&v)),
                "invalid saved layer"
            );
        }
        for path in self.voice.iter().chain(self.music.iter()) {
            let asset = s.open_asset(&VfsPath::new(Mount::Asset, path)?)?;
            ensure!(asset.len()? > 0, "empty saved sound");
        }
        if self.snow.is_some() {
            ensure!(
                crate::profile::dimensions(s, "silky/layer/SNOWBALL.AKB")? == [64, 64],
                "snow texture"
            );
        }
        Ok(())
    }
}
impl Receipt {
    pub(super) fn on_path(&self, path: &[i32]) -> bool {
        self.route
            .as_ref()
            .is_none_or(|r| r.inputs.starts_with(path) || path.starts_with(&r.inputs))
    }
    fn valid(&self) -> bool {
        self.outcomes.iter().all(|o| matches!(o, 0 | 1))
            && self.outcomes.len() <= if self.movies { 6 } else { 0 }
            && match &self.route {
                None => (1..=134).contains(&self.page) && self.outcomes.len() <= 2,
                Some(r) => {
                    (1..=23000).contains(&self.page)
                        && r.inputs.len() <= 3
                        && r.inputs.iter().all(|i| matches!(i, 1 | 2))
                        && spec::MODULES.iter().any(|(name, _)| *name == r.module)
                        && r.label >= 0
                        && (!r.chapter
                            || (!r.selecting
                                && (r.label == 0 || (r.label == 304 && r.module == "FK019.MES"))))
                        && r.elapsed <= 86_400_000
                        && r.snow.is_none_or(|t| t < super::snow::PERIOD)
                        && r.voice_frame.is_none_or(|n| n <= 192_000 * 600)
                }
            }
    }
    pub fn capture(flow: &Flow) -> Result<Self> {
        ensure!(
            (!flow.text.is_empty()
                || flow.archiving
                || flow.vm.arguments() == [crate::mes::machine::Value::Int(3)])
                && flow.vm.label.is_some()
                && flow.pending.is_none(),
            "not a stable checkpoint"
        );
        let result = Self {
            seed: flow.vm.random_seed.context("no session seed")?,
            movies: flow.movies,
            outcomes: flow.results.clone(),
            page: flow.pages,
            digest: Sha256::digest(serde_json::to_vec(flow)?).into(),
            route: (!flow.legacy).then(|| Route {
                module: flow.module.clone(),
                label: flow.vm.label.unwrap(),
                selecting: !flow.choices.is_empty(),
                chapter: flow.archiving,
                inputs: flow.history.clone(),
                snow: flow.snow,
                voice_frame: flow.track.as_ref().and_then(|c| c.voice_frame),
                elapsed: flow.track.as_ref().map_or(0, |c| c.elapsed),
            }),
        };
        ensure!(result.valid(), "invalid receipt");
        Ok(result)
    }
    pub fn restore(&self, scripts: &Scripts) -> Result<Flow> {
        self.restore_in(scripts, None)
    }
    // The current session, never a save file, supplies the recall identity.
    pub(super) fn restore_in(&self, scripts: &Scripts, scene: Option<u8>) -> Result<Flow> {
        ensure!(self.valid(), "invalid checkpoint");
        if let Some(id) = scene {
            ensure!(
                id < 9
                    && self
                        .route
                        .as_ref()
                        .is_some_and(|r| r.module == format!("FK_SCENE_{:02}.MES", id + 1)),
                "wrong recall"
            );
        }
        let legacy = self.route.is_none();
        let flow = self.replay(scripts, legacy, scene)?;
        ensure!(
            Self::capture(&flow)? == *self,
            "checkpoint does not match script and input history"
        );
        // Verify old bytes using the old presenter first. Re-evaluate the
        // very same wait with the independent voice latch when upgrading.
        if legacy {
            return self.replay(scripts, false, None);
        }
        Ok(flow)
    }
    fn replay(&self, scripts: &Scripts, legacy: bool, scene: Option<u8>) -> Result<Flow> {
        let mut flow = if let Some(id) = scene {
            Flow::recall(scripts, self.seed, self.movies, id)?
        } else {
            Flow::new(self.seed, self.movies)
        };
        flow.legacy = legacy;
        let mut started = false;
        let target = match &self.route {
            Some(r) if r.chapter => Command::Archive,
            Some(r) if r.selecting => Command::Choice,
            _ => Command::Message,
        };
        for _ in 0..65000 {
            let cmd = flow.drive(scripts)?;
            let reply = match cmd {
                Command::Message | Command::Choice | Command::Archive
                    if self.page == flow.pages && cmd == target =>
                {
                    if let Some(r) = &self.route {
                        ensure!(
                            flow.history == r.inputs
                                && flow.module == r.module
                                && flow.vm.label == Some(r.label),
                            "wrong route"
                        );
                        ensure!(
                            flow.snow.is_some() == r.snow.is_some(),
                            "wrong effect state"
                        );
                        flow.snow = r.snow;
                        if let Some(cur) = &mut flow.track {
                            cur.voice_frame = r.voice_frame;
                        }
                        flow.tick_track(&scripts.tracks, r.elapsed, false)?;
                    }
                    return Ok(flow);
                }
                Command::Message => {
                    ensure!(flow.pages <= self.page, "past target");
                    flow.turn(scripts)?;
                    continue;
                }
                Command::Choice => {
                    let id = *self
                        .route
                        .as_ref()
                        .and_then(|r| r.inputs.get(flow.history.len()))
                        .context("missing choice history")?;
                    flow.select(id)?;
                    continue;
                }
                Command::Movie => {
                    let answer = *self
                        .outcomes
                        .get(flow.results.len())
                        .context("incomplete movie history")?;
                    flow.movie_result(answer)?;
                    continue;
                }
                Command::Title if !started => {
                    started = true;
                    Some(1)
                }
                Command::Title | Command::Gallery(_) => break,
                Command::Staff => bail!("past final staff presentation"),
                Command::VoiceBusy
                | Command::EffectBusy(_)
                | Command::MusicBusy
                | Command::Poll(_) => Some(0),
                Command::Cover { reveal, .. } => {
                    flow.covered = !reveal;
                    None
                }
                Command::Blend(_) => {
                    flow.previous = None;
                    None
                }
                Command::ReverseSpin(_) => {
                    flow.white = false;
                    None
                }
                Command::Spin(_, reveal) => {
                    flow.white = !reveal;
                    None
                }
                Command::Join(_) => {
                    flow.finish_join()?;
                    None
                }
                Command::Surface(..) => {
                    flow.finish_surface()?;
                    None
                }
                Command::Archive
                | Command::Open(_)
                | Command::Close
                | Command::Loop(_)
                | Command::Frame
                | Command::StopAux(..)
                | Command::Delay(_)
                | Command::Effect(..)
                | Command::Music(_)
                | Command::Fade(..)
                | Command::Flash(..)
                | Command::Slash(_)
                | Command::FadeIn(..)
                | Command::Pulse
                | Command::Impact => None,
            };
            flow.reply(reply)?;
        }
        bail!("checkpoint not reachable")
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Data {
    #[serde(skip)]
    pub progress: super::progress::Bank,
    profile: String,
    version: u32,
    script: String,
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "super::options::Speakers::is_default")]
    pub speakers: super::options::Speakers,
    pub slots: [Option<Receipt>; 8],
    #[serde(default)]
    pub automatic: Vec<Receipt>,
    #[serde(default)]
    pub previews: [Option<Preview>; 8],
    pub last: Option<usize>,
    read: u32,
    #[serde(default)]
    branch_read: [u32; 2],
}
impl Default for Data {
    fn default() -> Self {
        Self {
            progress: Default::default(),
            profile: spec::PROFILE.into(),
            version: 3,
            script: spec::PATCH.into(),
            settings: super::options::defaults(),
            speakers: Default::default(),
            slots: Default::default(),
            automatic: vec![],
            previews: Default::default(),
            last: None,
            read: 0,
            branch_read: [0; 2],
        }
    }
}
impl Data {
    pub fn rotate(&mut self, flow: &Flow) -> Result<()> {
        ensure!(
            flow.archiving || !flow.choices.is_empty(),
            "unrequested automatic slot"
        );
        self.automatic.insert(0, Receipt::capture(flow)?);
        self.automatic.truncate(100);
        Ok(())
    }
    fn frontier(&self, flow: &Flow) -> u32 {
        match flow.history.as_slice() {
            [] => self.read,
            [1] => self.branch_read[0],
            [2] => self.branch_read[1],
            [1, 1] => self.progress.read[0],
            [1, 2] => self.progress.read[1],
            [1, 2, 1] => self.progress.read[2],
            [1, 2, 2] => self.progress.read[3],
            _ => 0,
        }
    }
    pub fn has_read(&self, flow: &Flow) -> bool {
        flow.pages <= self.frontier(flow)
    }
    pub fn mark_read(&mut self, flow: &Flow) {
        let limit = self.frontier(flow).max(flow.pages);
        match flow.history.as_slice() {
            [] => self.read = limit,
            [1] => self.branch_read[0] = limit,
            [2] => self.branch_read[1] = limit,
            [1, 1] => self.progress.read[0] = limit,
            [1, 2] => self.progress.read[1] = limit,
            [1, 2, 1] => self.progress.read[2] = limit,
            [1, 2, 2] => self.progress.read[3] = limit,
            _ => {}
        }
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut data: Self = serde_json::from_slice(bytes)?;
        ensure!(
            data.slots.iter().flatten().chain(&data.automatic).all(|r| r
                .route
                .as_ref()
                .is_none_or(|v| !v.module.starts_with("FK_SCENE_")
                    && !matches!(v.module.as_str(), "OMAKE.MES" | "SCMODE.MES"))),
            "collection cannot be a main story save"
        );
        ensure!(
            data.profile == spec::PROFILE
                && matches!(data.version, 1..=3)
                && data
                    .previews
                    .iter()
                    .zip(&data.slots)
                    .all(
                        |(preview, slot)| preview.as_ref().is_none_or(|p| data.version == 3
                            && slot.is_some()
                            && p.date.len() <= 32
                            && p.caption.len() <= 256
                            && (p.rgba.is_empty() || p.rgba.len() == 128 * 72 * 4))
                    )
                && data.script == spec::PATCH
                && data.settings.valid()
                && data.speakers.volume.iter().all(|&v| v <= 100)
                && data.automatic.len() <= 100
                && data.automatic.iter().all(|r| data.version >= 2
                    && r.valid()
                    && r.route
                        .as_ref()
                        .is_some_and(|route| route.chapter || route.selecting))
                && data
                    .slots
                    .iter()
                    .flatten()
                    .all(|r| !r.route.as_ref().is_some_and(|v| v.chapter))
                && data
                    .branch_read
                    .iter()
                    .all(|&p| p == 0 || (data.version >= 2 && p <= 23000))
                && data.read <= if data.version == 1 { 134 } else { 4096 }
                && data
                    .last
                    .is_none_or(|i| data.slots.get(i).is_some_and(Option::is_some))
                && data
                    .slots
                    .iter()
                    .flatten()
                    .all(|r| r.valid() && (data.version >= 2 || r.route.is_none())),
            "wrong Silky game, script revision or save format"
        );
        data.version = 3;
        Ok(data)
    }
    pub fn load(storage: &dyn ClientStorage) -> Result<Self> {
        let mut data = Self::load_slots(storage)?;
        data.progress = super::progress::Bank::load(storage)?;
        Ok(data)
    }
    fn load_slots(storage: &dyn ClientStorage) -> Result<Self> {
        let file = if storage.metadata(Mount::Save, FILE)?.is_some() {
            FILE
        } else if storage.metadata(Mount::Save, PREVIOUS)?.is_some() {
            PREVIOUS
        } else {
            LEGACY
        };
        if storage.metadata(Mount::Save, file)?.is_none() {
            return Ok(Self::default());
        }
        let source = storage.open_read(&VfsPath::new(Mount::Save, file)?)?;
        Self::decode(&crysirror_resource::read_all(
            source.as_ref(),
            LIMIT as u64,
        )?)
    }
    pub fn store(&self, storage: &dyn ClientStorage) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() <= LIMIT, "save exceeds storage budget");
        Self::decode(&bytes)?;
        self.progress.store(storage)?;
        storage.write_atomic(&VfsPath::new(Mount::Save, FILE)?, &bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_voice_defaults_and_invalid_mixer_records() -> Result<()> {
        let mut old = serde_json::to_value(Data::default())?;
        old.as_object_mut().unwrap().remove("speakers");
        let data = Data::decode(&serde_json::to_vec(&old)?)?;
        assert_eq!(
            data.speakers.volume,
            [100, 95, 90, 100, 100, 90, 90, 90, 90, 100]
        );
        old["speakers"] = serde_json::to_value(&data.speakers)?;
        old["speakers"]["volume"][9] = serde_json::json!(101);
        assert!(Data::decode(&serde_json::to_vec(&old)?).is_err());
        Ok(())
    }

    #[test]
    fn collection_receipts_stay_out_of_story_slots_and_chapter_saves() -> Result<()> {
        let mut flow = Flow::new(1, false);
        flow.vm.random_seed = Some(1);
        flow.vm.label = Some(0);
        flow.pages = 1;
        flow.text = "sample".into();
        for module in ["FK001.MES", "OMAKE.MES", "SCMODE.MES", "FK_SCENE_09.MES"] {
            flow.module = module.into();
            for chapter in [false, true] {
                flow.archiving = chapter;
                let receipt = Receipt::capture(&flow)?;
                let mut data = Data::default();
                if chapter {
                    data.automatic.push(receipt);
                } else {
                    data.slots[0] = Some(receipt);
                }
                let restored = Data::decode(&serde_json::to_vec(&data)?);
                if module == "FK001.MES" {
                    restored?;
                } else {
                    assert_eq!(
                        restored.err().unwrap().to_string(),
                        "collection cannot be a main story save"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn upgrade_and_validate_preview_bank_without_replacing_receipts() -> Result<()> {
        let mut old = serde_json::to_value(Data::default())?;
        old.as_object_mut().unwrap().remove("previews");
        for version in [1, 2] {
            old["version"] = version.into();
            assert_eq!(Data::decode(&serde_json::to_vec(&old)?)?.version, 3);
        }
        let mut f = Flow::new(1, false);
        f.vm.random_seed = Some(1);
        f.vm.label = Some(1);
        f.pages = 1;
        f.module = "FK001.MES".into();
        f.text = "sample".into();
        let mut d = Data::default();
        d.previews.fill(Some(Preview {
            caption: f.text.clone(),
            date: String::new(),
            rgba: vec![255; 128 * 72 * 4].into(),
        }));
        assert!(Data::decode(&serde_json::to_vec(&d)?).is_err());
        d.slots.fill(Some(Receipt::capture(&f)?));
        let bytes = serde_json::to_vec(&d)?;
        assert!(bytes.len() < LIMIT);
        assert_eq!(Data::decode(&bytes)?.slots, d.slots);
        d.previews[6].as_mut().unwrap().rgba = vec![0; 3].into();
        assert!(Data::decode(&serde_json::to_vec(&d)?).is_err());
        Ok(())
    }

    #[test]
    fn rolling_saves_rotate_without_overwriting_manual_progress() -> Result<()> {
        let mut d = Data::default();
        let mut f = Flow::new(1, false);
        assert!(d.rotate(&f).is_err());
        f.vm.random_seed = Some(1);
        f.archiving = true;
        f.module = "FK002.MES".into();
        f.vm.label = Some(0);
        for n in 1..=101 {
            f.pages = n;
            d.rotate(&f)?;
        }
        let d = Data::decode(&serde_json::to_vec(&d)?)?;
        assert_eq!(
            (d.automatic.len(), d.automatic[0].page, d.automatic[99].page),
            (100, 101, 2)
        );
        assert!(d.last.is_none() && d.slots.iter().all(Option::is_none));
        Ok(())
    }

    #[test]
    fn later_read_frontiers_survive_reload_without_crediting_a_sibling() -> Result<()> {
        let mut data = Data::default();
        let mut f = Flow::new(7, true);
        for (inputs, page) in [
            (&[1, 1][..], 10853),
            (&[1, 2], 17860),
            (&[1, 2, 1], 22115),
            (&[1, 2, 2], 22125),
        ] {
            f.history = inputs.to_vec();
            f.pages = if inputs.len() == 2 { 10790 } else { 17861 };
            assert!(!data.has_read(&f));
            f.pages = page;
            data.mark_read(&f);
            f.pages -= 10;
            data.mark_read(&f);
            let bank = serde_json::to_vec(&data.progress)?;
            data = Data::decode(&serde_json::to_vec(&data)?)?;
            data.progress = serde_json::from_slice(&bank)?;
            f.pages = page;
            assert!(data.has_read(&f));
            f.pages += 1;
            assert!(!data.has_read(&f));
        }
        assert_eq!(data.progress.read, [10853, 17860, 22115, 22125]);
        Ok(())
    }

    #[test]
    fn equal_page_numbers_do_not_unlock_read_skip_on_another_route() -> Result<()> {
        let mut data = Data::default();
        let mut f = Flow::new(1, false);
        f.pages = 2309;
        data.mark_read(&f);
        f.pages += 1;
        f.history.push(1);
        data.mark_read(&f);
        let saved = Data::decode(&serde_json::to_vec(&data)?)?;
        assert!(saved.has_read(&f));
        f.history[0] = 2;
        assert!(!saved.has_read(&f));
        f.history.clear();
        assert!(!saved.has_read(&f));
        f.pages -= 1;
        assert!(saved.has_read(&f));
        Ok(())
    }
    #[test]
    fn isolated_receipts_refuse_different_game_revision_or_unbound_slot() -> Result<()> {
        let mut v = serde_json::to_value(Data::default())?;
        Data::decode(&serde_json::to_vec(&v)?)?;
        for (key, value) in [
            ("profile", serde_json::json!("kimaten-patch-title")),
            ("version", 0.into()),
            ("script", "other".into()),
            ("last", 0.into()),
        ] {
            let old = v[key].take();
            v[key] = value;
            assert!(Data::decode(&serde_json::to_vec(&v)?).is_err());
            v[key] = old;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires external installed script corpus"]
    fn script_boot_and_every_opening_message_restore() -> Result<()> {
        let dir = std::path::PathBuf::from(std::env::var("FUYUKURU_SCRIPTS")?);
        let s = Scripts::load(|n| Ok(std::fs::read(dir.join(n))?))?;
        for outcome in [None, Some(0), Some(1)] {
            let mut f = Flow::new(5489, outcome.is_some());
            let mut title = false;
            let mut polls = Vec::new();
            let mut labels = Vec::new();
            loop {
                let reply = match f.drive(&s)? {
                    Command::Title => {
                        assert!(!title);
                        assert_eq!(
                            (f.module.as_str(), f.vm.pc, f.bg.path.as_str()),
                            ("MAIN.MES", 0x6bf, "silky/layer/TITLE_BG_01.AKB")
                        );
                        assert_eq!(f.music.as_deref(), Some("silky/music/SACRIFICE_INST.WAV"));
                        title = true;
                        Some(1)
                    }
                    Command::Movie => {
                        f.movie_result(outcome.unwrap())?;
                        continue;
                    }
                    Command::Message => {
                        assert!(title);
                        assert_eq!(f.module, "FK001.MES");
                        labels.push(f.vm.label.unwrap());
                        if f.pages == 18 {
                            assert!(f.portrait.is_some() && f.bg.path.ends_with("/BG02.AKB"));
                        }
                        let mut rec = Receipt::capture(&f)?;
                        assert_eq!(
                            serde_json::to_vec(&rec.restore(&s)?)?,
                            serde_json::to_vec(&f)?
                        );
                        if f.pages == 18 {
                            rec.page += 1;
                            assert!(rec.restore(&s).is_err());
                        }
                        f.turn(&s)?;
                        continue;
                    }
                    Command::EffectBusy(_) => Some(i32::from(polls.is_empty())),
                    Command::Poll(key) => {
                        polls.push(key);
                        Some(0)
                    }
                    Command::Cover { reveal, .. } => {
                        f.covered = !reveal;
                        None
                    }
                    Command::Blend(_) => {
                        f.previous = None;
                        None
                    }
                    Command::Spin(64, false) => break,
                    _ => None,
                };
                f.reply(reply)?;
            }
            assert_eq!(polls, [0x100, 0x101, 0x103, 0x102]);
            assert_eq!(f.results, outcome.map_or(vec![], |v| vec![v, v]));
            assert_eq!(
                (f.module.as_str(), f.vm.pc, f.pages),
                ("FK002.MES", 0x13c, 134)
            );
            assert_eq!(labels, (0..134).collect::<Vec<_>>());
        }
        Ok(())
    }
}
