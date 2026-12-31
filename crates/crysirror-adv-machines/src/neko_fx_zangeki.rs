// SPDX-License-Identifier: MPL-2.0
//! Zangeki class selection at 4A61FC (2007) / 4F4DC2 (2017).
//! Only presentation ticks advance the manager. Its +2c completion query
//! tests phase == 0, not whether slot 100001 is still drawable.
use super::*;

fn single() -> u8 {
    1
}

#[derive(Serialize, Deserialize)]
pub(super) struct Slash {
    // Old snapshots contain the single-stroke object only.
    #[serde(default = "single")]
    kind: u8,
    #[serde(default)]
    alternate: bool,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    flare_size: [[i32; 2]; 2],
    #[serde(default)]
    sizes: [[i32; 2]; 3],
    #[serde(default)]
    wide_selected: bool,
    variant: u8,
    tick: u8,
    pub(super) waiting: bool,
}

fn bitmap(variant: u8) -> String {
    let (group, index) = if variant < 10 {
        (0, variant)
    } else {
        (4, variant - 10)
    };
    format!("zan/zan{group:03}-{index:03}.bmp")
}
impl Slash {
    pub(super) fn new(a: &[i32; 32]) -> Result<(Self, Output)> {
        ensure!(matches!(a[0], 0..=4), "unsupported Zangeki type {}", a[0]);
        let variant = if matches!(a[0], 0 | 3) {
            0
        } else if a[0] == 2 {
            3
        } else {
            ensure!((0..12).contains(&a[4]), "invalid Zangeki image {}", a[4]);
            a[4] as u8
        };
        let effect = Self {
            kind: a[0] as u8,
            alternate: a[1] != 0,
            paths: Vec::new(),
            flare_size: [[0; 2]; 2],
            sizes: [[0; 2]; 3],
            wide_selected: a[0] == 0 && Random::default().0.next_u32() & 1 != 0,
            variant,
            tick: 0,
            waiting: false,
        };
        if effect.kind == 0 {
            return Ok((
                effect,
                Output::NekoSlash("zanobj/zan005-002.bmp".into(), String::new()),
            ));
        }
        if effect.kind == 3 {
            return Ok((
                effect,
                Output::NekoSlash("zanobj/zan007-000.bmp".into(), "se/se_bun02.ogg".into()),
            ));
        }
        let sound = if effect.kind == 4 {
            "se/se_bun01.ogg"
        } else {
            effect.swish()
        };
        Ok((effect, Output::NekoSlash(bitmap(variant), sound.into())))
    }
    fn swish(&self) -> &'static str {
        if self.alternate {
            "se/se_nuke25.ogg"
        } else {
            "se/se_bun02.ogg"
        }
    }
    fn extras(&self) -> Vec<String> {
        if self.kind == 0 {
            [
                "005-000", "005-001", "007-000", "003-000", "006-000", "006-001",
            ]
            .map(|name| format!("zanobj/zan{name}.bmp"))
            .into()
        } else if self.kind == 2 {
            vec![bitmap(4), bitmap(2)]
        } else if self.kind == 3 {
            (0..4)
                .map(|n| format!("zanobj/zan002-{n:03}.bmp"))
                .chain(std::iter::once("zanobj/zan001-003.bmp".into()))
                .collect()
        } else {
            vec![]
        }
    }
    pub(super) fn valid(&self) -> bool {
        self.kind <= 4
            && (self.kind != 0
                || self
                    .sizes
                    .iter()
                    .chain(self.flare_size.iter())
                    .flatten()
                    .all(|n| (1..=16384).contains(n)))
            && self.variant < 12
            && (self.kind != 2 || self.variant == 3)
            && self.tick <= self.end().max(31)
            && self.paths.len() == self.extras().len()
            && self
                .paths
                .iter()
                .all(|p| VfsPath::new(Mount::Asset, p).is_ok())
    }
    fn end(&self) -> u8 {
        match self.kind {
            0 => 140,
            2 => 101,
            3 => 169,
            4 => 57,
            _ => 18,
        }
    }
    pub(super) fn active(&self) -> bool {
        self.tick < self.end()
    }
    pub(super) fn advance(&mut self, cues: &mut Vec<Output>) -> bool {
        if self.tick >= self.end().max(31) {
            return false;
        }
        self.tick += 1;
        if !self.active() {
            self.waiting = false;
        }
        // 4A7F1E/4A7F75, 4A838B. Reuse the swish voice; the break
        // sound is a separate native buffer (offset 2 * sizeof(SE)).
        match (self.kind, self.tick) {
            (0, 9 | 32 | 53) => cues.push(Output::Sound(
                1024,
                "se/se_kin01.ogg".into(),
                false,
                50,
                0,
                0,
            )),
            (0, 68) => cues.push(Output::Sound(
                1026,
                "se/se_bun01.ogg".into(),
                false,
                100,
                0,
                0,
            )),
            (0, 96) => cues.push(Output::Sound(
                1025,
                "se/se_kin02.ogg".into(),
                false,
                100,
                0,
                0,
            )),
            (2, 24 | 47) => cues.push(Output::Sound(1024, self.swish().into(), false, 100, 0, 0)),
            (3, 30) => cues.push(Output::Sound(
                1025,
                "se/se_gusya.ogg".into(),
                false,
                100,
                0,
                0,
            )),
            (4, 18) => cues.push(Output::Sound(
                1026,
                "se/se_bakin.ogg".into(),
                false,
                100,
                0,
                0,
            )),
            _ => {}
        }
        true
    }
    // 4A6B90 / 4F5926: three separate impacts and the outward zoom.
    // Unlike the other classes this is an overlay, not a black screen.
    fn draw_clash(&self, out: &mut Layers, base: &str, t: i32) {
        let [second, third, _cut, finish, wide, narrow] = self.paths.as_slice() else {
            return;
        };
        let flash = matches!(t,2|25|46|83..=84|96..=98);
        if flash || (109..=139).contains(&t) {
            out.insert(240001,json!({"id":240001,"order":[100001,0],"rect":[0,0,800,600],"paint":{"kind":"solid","color":[255,255,255,255]}}));
        }
        if flash || t == 0 || t >= 139 {
            return;
        }
        let mut put = |layer: u32, path: &str, rect: [i32; 4], alpha: i32| {
            let id = 240001 + layer;
            out.insert(
                id,
                json!({"id":id,"order":[100001,layer],"rect":rect,
                "paint":{"kind":"image","asset":path,"tint":[255,255,255,alpha]}}),
            );
        };
        if t >= 109 {
            let i = t - 109;
            let (x, y) = (800 * i / 30, 600 * i / 30);
            // 4A6B34 and 4F58E7 add 800 (not 600) to the bottom.
            let h = if i == 0 { 600 } else { 800 + 2 * y };
            put(
                5,
                finish,
                [shake(i, true) - x, -y, 800 + 2 * x, h],
                255 - 255 * i / 30,
            );
            return;
        }
        let phase = match t {
            0..=9 => 0,
            10..=32 => t - 9,
            33..=53 => t - 32,
            54..=68 => t - 53,
            _ => 0,
        };
        let dx = shake(phase, false);
        if t < 68 {
            let n = if t < 24 {
                0
            } else if t < 45 {
                1
            } else {
                2
            };
            let [x, y] = [[39, -11], [139, 339], [513, 49]][n];
            let [w, h] = self.sizes[n];
            put(1, [base, second, third][n], [x + dx, y, w, h], 255);
        }
        // 5BCB40 / 5B46A8 creates a fresh RNG per impact. Match the
        // existing deterministic session seed in place of Win32 time.
        // The 006 bitmap is centred by integer half sizes, fading over
        // thirty draws. Flash ticks bypass the draw and its interpolator.
        let wide_selected = self.wide_selected;
        let path = if wide_selected { wide } else { narrow };
        let [hw, hh] = self.flare_size[usize::from(!wide_selected)].map(|v| v / 2);
        for (i, (start, x, y)) in [(9, 200, 150), (32, 300, 500), (53, 650, 200)]
            .into_iter()
            .enumerate()
        {
            let draws = t - start + 1
                - [25, 46]
                    .into_iter()
                    .filter(|f| (start..=t).contains(f))
                    .count() as i32;
            if (1..30).contains(&draws) {
                put(
                    2 + i as u32,
                    path,
                    [x + dx - hw, y - hh, 2 * hw, 2 * hh],
                    256 - 256 * draws / 30,
                );
            }
        }
        // 4F548D initializes the 007 sprite at zero opacity. Its ten
        // source-rectangle ticks run at 68..77 without raising that alpha.
    }
    // 4A77EC / 4F6EC7. The second sprite overlaps the first on the
    // exchange tick. The final two tweens keep the lower edge fixed.
    fn draw_split(&self, out: &mut Layers, base: &str, t: i32) {
        let white = matches!(t,16..=18|23..=25|30..=40|64..=147);
        let color = if white { [255; 4] } else { [0, 0, 0, 255] };
        out.insert(240001,json!({"id":240001,"order":[100001,0],"rect":[0,0,800,600],"paint":{"kind":"solid","color":color}}));
        let mut put = |layer: u32, path: &str, rect: [i32; 4], height: i32, alpha: i32| {
            if alpha == 0 {
                return;
            }
            let id = 240001 + layer;
            out.insert(
                id,
                json!({"id":id,"order":[100001,layer],"rect":rect,
                "uv":[0.,0.,1.,height as f32/600.],
                "paint":{"kind":"image","asset":path,"tint":[255,255,255,alpha]}}),
            );
        };
        if (1..=10).contains(&t) {
            put(1, base, [0, 0, 800, t * 60], t * 60, 255);
            return;
        }
        let [a, b, c, d, e] = self.paths.as_slice() else {
            return;
        };
        match t {
            30..=62 => {
                let hit = (t - 30) / 11;
                let age = (t - 30) % 11;
                let dx = shake(if age == 0 && hit != 0 { 11 } else { age }, false);
                put(1, [a, b, c][hit as usize], [dx, 0, 800, 600], 600, 255);
            }
            63 => {
                let dx = shake(11, false);
                put(1, d, [dx, 0, 800, 600], 600, 255);
                put(2, e, [dx, 0, 800, 600], 600, 255);
            }
            64..=148 => {
                let x = 50 * (t - 64) / 84;
                let y = 75 * (t - 64) / 84;
                put(1, d, [-x, -y, 800 + 2 * x, 600 + y], 600, 255);
            }
            149..=168 => {
                let i = t - 148;
                let x = 50 + 160 * i / 20;
                let y = 75 + 125 * i / 20;
                put(
                    2,
                    e,
                    [-x, -y, 800 + 2 * x, 600 + y],
                    600,
                    256 - 256 * i / 20,
                );
            }
            _ => {}
        }
    }
    pub(super) fn draw(&self, out: &mut Layers, base: &str) {
        let t = i32::from(self.tick);
        if self.kind == 0 {
            self.draw_clash(out, base, t);
            return;
        }
        if self.kind == 3 {
            self.draw_split(out, base, t);
            return;
        }
        // 4A8188/4F6450: three 10-step cuts, each followed by the
        // flash trigger and twelve held ticks. 4A84E4/4F7350: the broken
        // blade goes invisible for two six-tick holds. 4F4FDE decrements
        // the flash in its triggering frame, the hold on subsequent ticks.
        let (stroke, flash, white, zoom) = match self.kind {
            2 => (
                if t < 24 {
                    0
                } else if t < 47 {
                    1
                } else {
                    2
                },
                matches!(t,11..=13|34..=36|57..=59),
                (57..100).contains(&t),
                Some(70),
            ),
            4 => (
                0,
                matches!(t,11..=13|25..=35),
                (26..56).contains(&t),
                Some(26),
            ),
            _ => (0, (11..14).contains(&t), false, None),
        };
        let id = 240001u32;
        let color = if white || flash {
            [255; 4]
        } else {
            [0, 0, 0, 255]
        };
        out.insert(id,json!({"id":id,"order":[100001,0],"rect":[0,0,800,600],"paint":{"kind":"solid","color":color}}));
        if flash || t == 0 || (self.kind == 4 && (11..26).contains(&t)) {
            return;
        }
        let (variant, path) = match stroke {
            1 | 2 => {
                let Some(p) = self.paths.get(stroke - 1) else {
                    return;
                };
                (if stroke == 1 { 4 } else { 2 }, p.as_str())
            }
            _ => (self.variant, base),
        };
        let local = t - stroke as i32 * 23;
        let n = local.min(10);
        let [x, y, w, h] = match variant {
            0..=3 | 6 | 7 => [0, 0, 800, n * 60],
            4 | 5 => [0, 600 - n * 60, 800, n * 60],
            8 | 10 => [0, 0, n * 80, 600],
            _ => [800 - n * 80, 0, n * 80, 600],
        };
        // 4F5F90 copies the previous displacement before 4F5079 advances
        // the phase. A new oscillator advances once during setup, too.
        let dx = if self.kind == 4 && t > 26 {
            shake(t - 26, true)
        } else if local == 1 && stroke > 0 {
            shake(23, false)
        } else {
            shake(local - 1, stroke == 2)
        };
        // Signed integer interpolator 47212D: start+(end-start)*i/count.
        // The source rectangle stays full size as only destination expands.
        let i = zoom.map_or(0, |start| (t - start).clamp(0, 30));
        let (zx, zy, alpha) = (400 * i / 30, 300 * i / 30, 255 - 255 * i / 30);
        if alpha == 0 {
            return;
        }
        let uv = [
            x as f32 / 800.,
            y as f32 / 600.,
            (x + w) as f32 / 800.,
            (y + h) as f32 / 600.,
        ];
        out.insert(
            id + 1,
            json!({"id":id+1,"order":[100001,1],"rect":[x+dx-zx,y-zy,w+2*zx,h+2*zy],"uv":uv,
            "paint":{"kind":"image","asset":path,"tint":[255,255,255,alpha]}}),
        );
    }
}

fn shake(phase: i32, constant: bool) -> i32 {
    if phase <= 0 {
        return 0;
    }
    let (bias, amp) = if constant {
        (2, 20)
    } else {
        (3, (30 - phase).max(0))
    };
    (sine((phase + bias) * 64) as i32 * amp) >> 16
}

impl Effects {
    pub(crate) fn slash_sizes(
        &mut self,
        fs: &dyn ClientStorage,
        base: &str,
        paths: &[String],
    ) -> Result<()> {
        let z = self.slash.as_mut().context("missing Zangeki object")?;
        ensure!(
            z.kind == 0 && paths.len() == 6,
            "invalid Zangeki clash textures"
        );
        z.sizes = [
            crate::neko::size(fs, base)?,
            crate::neko::size(fs, &paths[0])?,
            crate::neko::size(fs, &paths[1])?,
        ];
        Ok(())
    }
    pub(crate) fn slash_flare_size(&mut self, sizes: [[i32; 2]; 2]) -> Result<()> {
        let z = self.slash.as_mut().context("missing Zangeki object")?;
        ensure!(
            z.kind == 0 && sizes.iter().flatten().all(|n| (1..=16384).contains(n)),
            "invalid Zangeki flare dimensions"
        );
        z.flare_size = sizes;
        Ok(())
    }
    pub(crate) fn slash_assets(&self) -> Vec<String> {
        self.slash.as_ref().map(Slash::extras).unwrap_or_default()
    }
    pub(crate) fn bind_slash_assets(&mut self, paths: Vec<String>) -> Result<()> {
        let z = self.slash.as_mut().context("missing Zangeki object")?;
        ensure!(
            paths.len() == z.extras().len()
                && paths.iter().all(|p| VfsPath::new(Mount::Asset, p).is_ok()),
            "invalid Zangeki image list"
        );
        z.paths = paths;
        Ok(())
    }
}
