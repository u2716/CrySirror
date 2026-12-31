// SPDX-License-Identifier: MPL-2.0
//! Scene 4 in the 2007 executable. Two clocks drive the horizontal strip
//! and the individual cards. Neither advances during the scene transition.
use super::*;

const TRANSITION: u32 = 120;
const LAST: u32 = 9 * 700 + 640;
const END: u32 = TRANSITION + LAST + TRANSITION;

#[derive(Clone, Serialize, Deserialize)]
struct Image {
    path: String,
    size: [i32; 2],
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Assets {
    images: Vec<Image>,
    bgm: String,
}
impl Assets {
    pub(super) fn read(c: &episodes::Cases<'_>, episode: usize) -> Option<Self> {
        let word_at = |off| word(c.text, c.a.checked_sub(off)?).ok();
        let path = |off| Some((c.string)(word_at(off)?)?.replace('\\', "/"));
        // 61B570 maps the episode number to a 4100x216 strip. The two
        // adjacent state entries share a strip; the default pushes zero.
        let init = c.a.checked_sub(0x1eeb)?;
        let table = c.a.checked_sub(0x1c5b)?;
        let slot = *c.text.get(table + episode.checked_sub(12)?)? as usize;
        if slot > 5
            || episode > 24
            || c.text.get(init + 0x22..init + 0x25)? != [0x83, 0xc0, 0xf4]
            || word_at(0x205e)? != 700
            || word_at(0x204d)? != 640
            || word_at(0x1f27)? != 364
            || word_at(0x1f1a)? != 324
            || word_at(0x1c92)? != 4500
        {
            return None;
        }
        let offset = init + 0x3b + 4 * slot;
        let index = match c.text.get(offset..offset + 2)? {
            [0x6a, value] if *value <= 5 => *value,
            [0x53, 0x56] => 0,
            _ => return None,
        };
        let mut images = Vec::new();
        let mut image = |path: String| -> Option<()> {
            if !path.starts_with("obj/") || !path.ends_with(".bmp") {
                return None;
            }
            VfsPath::new(Mount::Asset, &path).ok()?;
            images.push(Image { path, size: [0; 2] });
            Some(())
        };
        for off in [0x1e8c, 0x1e35, 0x1dde] {
            image(path(off)?)?;
        }
        let strip = path(0x22c9)?;
        let card = path(0x222e)?;
        if !strip.ends_with("%03d.bmp") || !card.ends_with("%03d.bmp") {
            return None;
        }
        image(strip.replace("%03d", &format!("{index:03}")))?;
        for i in 0..=LAST / 364 {
            image(card.replace("%03d", &format!("{i:03}")))?;
        }
        let bgm = path(0x1d3a)?;
        if !bgm.starts_with("bgm/") || !bgm.ends_with(".ogg") {
            return None;
        }
        VfsPath::new(Mount::Asset, &bgm).ok()?;
        Some(Self { images, bgm })
    }
    pub(super) fn resolve(&mut self, fs: &dyn ClientStorage) -> Result<()> {
        for image in &mut self.images {
            if !fs.exists(&VfsPath::new(Mount::Asset, &image.path)?) {
                image.path = format!("__neko/{}", image.path);
            }
            image.size = crate::neko::size(fs, &image.path)?;
            image.path = ContextState::flow_image(fs, std::mem::take(&mut image.path))?;
        }
        ensure!(self.valid(), "invalid 2007 staff roll images");
        Ok(())
    }
    fn valid(&self) -> bool {
        self.images.len() == 24
            && self.images[3].size[0] >= 4100
            && self.images[3].size[1] >= 216
            && self.images.iter().all(|im| {
                im.size.iter().all(|x| (1..=16384).contains(x))
                    && VfsPath::new(Mount::Asset, &im.path).is_ok()
            })
            && VfsPath::new(Mount::Asset, &self.bgm).is_ok()
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Roll {
    assets: Assets,
    phase: u8,
    ticks: u32,
    scroll: f32,
}
impl Roll {
    pub(super) fn start(assets: &Assets) -> Result<Self> {
        ensure!(assets.valid(), "unbound 2007 staff roll");
        Ok(Self {
            assets: assets.clone(),
            phase: 0,
            ticks: 0,
            scroll: 0.0,
        })
    }
    pub(super) fn valid(&self) -> bool {
        self.assets.valid()
            && self.scroll.is_finite()
            && (0.0..=600.0).contains(&self.scroll)
            && match self.phase {
                0..=4 => self.ticks == 0,
                5 => self.ticks <= TRANSITION + LAST,
                6..=7 => self.ticks == TRANSITION + LAST,
                8 => (TRANSITION + LAST..=END).contains(&self.ticks),
                _ => false,
            }
    }
    pub(super) fn tick(&mut self, scene: &mut Scene) -> bool {
        if self.phase == 5 && self.ticks < TRANSITION + LAST || self.phase == 8 && self.ticks < END
        {
            self.scroll += 0.0792;
            self.ticks += 1;
            scene.dirty = true;
            return false;
        }
        true
    }
    pub(super) fn step(&mut self) -> Result<Option<Output>> {
        // 61B6DD and 61B4B8 fade the three buses in order. The playback
        // request at 61B7D1 uses music channel 11 and a 4500ms fade-in.
        let buses = [256, 768, 512];
        let output = match self.phase {
            0..=2 => Output::StopGroup(buses[self.phase as usize], 3000),
            3 => Output::Sound(267, self.assets.bgm.clone(), false, 100, 0, 4500),
            4 => Output::Frame,
            5..=7 if self.ticks == TRANSITION + LAST => {
                Output::StopGroup(buses[self.phase as usize - 5], 2000)
            }
            8 if self.ticks == END => return Ok(None),
            _ => anyhow::bail!("premature Neko scene 4 reentry"),
        };
        self.phase += 1;
        Ok(Some(output))
    }
    pub(super) fn draw(&self, layers: &mut Layers, canvas: [u32; 2]) {
        layers.clear();
        let t = self.ticks.saturating_sub(TRANSITION).min(LAST);
        let mut image = |index: usize, x: i32, y: i32, alpha: u32, cell: Option<u32>| {
            let id = 92520 + index as u32;
            let im = &self.assets.images[index];
            let [w, h] = im.size;
            let mut entry = json!({"id":id,"order":[9000,id],"rect":[x,y,w,h],
            "paint":{"kind":"image","asset":im.path,"tint":[255,255,255,alpha]}});
            if let Some(i) = cell {
                let step = 410.0 / w as f32;
                entry["uv"] = json!([
                    i as f32 * step,
                    0.0,
                    (i + 1) as f32 * step,
                    216.0 / h as f32
                ]);
                entry["rect"] = json!([x, y, 410, 216]);
            }
            entry["order"] = json!([
                9000,
                match index {
                    2 => 0,
                    0 => 1,
                    1 => 2,
                    _ => index,
                }
            ]);
            layers.insert(id, entry);
        };
        // 61B0C0 background order, then 61AC50 strip and 61AD50 label.
        image(2, (40.0 - self.scroll) as i32, 0, 255, None);
        image(0, 0, 0, 255, None);
        image(1, 248, 0, 255, None);
        let phase = t % 700;
        if phase >= 10 {
            let a = if t / 700 == 9 { 60 } else { 700 - phase };
            image(
                3,
                196,
                30,
                255 * (phase - 10).min(60).min(a) / 60,
                Some(t / 700),
            );
        }
        let phase = t % 364;
        if phase >= 10 {
            let age = (phase - 10).min(40);
            let out = phase.saturating_sub(324);
            let y = 248 + 60 * ((40 - age) as i32).pow(2) / 1600 - 60 * (out as i32).pow(2) / 1600;
            image(
                4 + (t / 364) as usize,
                296,
                y,
                255 * age.min(40 - out) / 40,
                None,
            );
        }
        if self.ticks < TRANSITION {
            blackout(layers, canvas, TRANSITION - self.ticks, TRANSITION);
        }
        if self.ticks > TRANSITION + LAST {
            blackout(layers, canvas, self.ticks - TRANSITION - LAST, TRANSITION);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credits_hold_script_until_both_clocks_and_exit_complete() -> Result<()> {
        let mut images: Vec<_> = (0..24)
            .map(|i| Image {
                path: format!("obj/test_{i}.bmp"),
                size: [800, 600],
            })
            .collect();
        images[3].size = [4100, 216];
        let route = Route::Credits(
            Assets {
                images,
                bgm: "bgm/test.ogg".into(),
            },
            "scr/next.txt".into(),
        );
        let mut s = State::default();
        s.neko.script = Some("scr/from.txt".into());
        for expected in [256, 768, 512] {
            assert!(matches!(route.finish(&mut s)?,Output::StopGroup(n,3000) if n==expected));
        }
        assert!(
            matches!(route.finish(&mut s)?,Output::Sound(267,ref name,false,100,0,4500) if name=="bgm/test.ogg")
        );
        assert!(matches!(route.finish(&mut s)?, Output::Frame));
        let mut layers = Layers::new();
        for t in 1..=TRANSITION + LAST {
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &InputFrame::default(), buttons::ENTER)
            );
            if t == TRANSITION + 70 {
                s.neko.chapter.draw(&mut layers, [800, 600]);
                assert_eq!(layers[&92523]["rect"], json!([196, 30, 410, 216]));
                assert_eq!(layers[&92524]["rect"], json!([296, 248, 800, 600]));
                assert_eq!(layers[&92524]["paint"]["tint"][3], 255);
                s.neko.chapter = serde_json::from_slice(&serde_json::to_vec(&s.neko.chapter)?)?;
                assert!(s.neko.chapter.valid());
            }
            if t == TRANSITION + 770 {
                s.neko.chapter.draw(&mut layers, [800, 600]);
                assert_eq!(layers[&92523]["uv"], json!([0.1f32, 0.0, 0.2f32, 1.0]));
                assert!(!layers.contains_key(&92524));
                assert_eq!(layers[&92526]["paint"]["asset"], "obj/test_6.bmp");
            }
        }
        for expected in [256, 768, 512] {
            assert!(matches!(route.finish(&mut s)?,Output::StopGroup(n,2000) if n==expected));
        }
        for _ in 0..TRANSITION {
            assert!(!s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        }
        assert_eq!(s.neko.script.as_deref(), Some("scr/from.txt"));
        assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        assert!(matches!(route.finish(&mut s)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("scr/next.txt"));
        assert!(s.neko.chapter.valid());
        Ok(())
    }
    #[test]
    #[ignore = "requires the local 2007 player"]
    fn mounted_six_staff_rolls_and_reentry_scripts() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2007")?)?;
        let routes = opening(&PeData::parse(&exe)?)?
            .context("missing dispatch")?
            .chapter
            .context("missing chapter")?
            .episode;
        let mut strips = Vec::new();
        for route in routes.values() {
            if let Route::Credits(assets, name) = route {
                strips.push(assets.images[3].path.clone());
                assert_eq!(assets.bgm, "bgm/m_020.ogg");
                assert_eq!(assets.images[23].path, "obj/p_001_019.bmp");
                assert!(routes.contains_key(&name.to_ascii_lowercase()));
            }
        }
        strips.sort();
        assert_eq!(
            strips,
            (0..6)
                .map(|i| format!("obj/p_002_{i:03}.bmp"))
                .collect::<Vec<_>>()
        );
        Ok(())
    }
}
