// SPDX-License-Identifier: MPL-2.0
//! SCR 5.1 command sprites carry their own canvas placement. Hit masks
//! are independent images, frequently larger than the label above them.
use super::*;
use crysirror_core::service::ClientStorage;
use crysirror_image::{DecoderRegistry, ImageDecodeContext};
use crysirror_resource::io::{read_all, read_exact_at};

type Rect = [i32; 4];
struct Sprite {
    path: String,
    rect: Rect,
}
struct Region {
    rect: Rect,
    alpha: Vec<u8>,
}
impl Region {
    fn hit(&self, x: i32, y: i32) -> bool {
        let [a, b, w, h] = self.rect;
        let x = x.saturating_sub(a);
        let y = y.saturating_sub(b);
        (0..w).contains(&x)
            && (0..h).contains(&y)
            && (self.alpha.is_empty() || self.alpha[(y * w + x) as usize] != 0)
    }
}
#[derive(Default)]
pub(crate) struct Skin {
    sprites: BTreeMap<String, Sprite>,
    areas: BTreeMap<Command, Region>,
    pub(super) title: bool,
    pub(super) slots: [bool; SLOTS + 1],
}
impl Skin {
    pub(crate) fn read(store: &dyn ClientStorage, canvas: [i32; 2]) -> Result<Self> {
        let mut skin = Self::default();
        let decoder = DecoderRegistry::default();
        for (i, slot) in skin.slots.iter_mut().enumerate() {
            *slot = store.exists(&slot::path(i)?)
        }
        skin.title = store.exists(&VfsPath::new(
            Mount::Asset,
            "__kaguya/vrm/タイトル画面.bmp",
        )?);
        let mut names = vec![
            ("メッセ枠".to_owned(), None),
            ("メッセ枠2".to_owned(), None),
        ];
        for (i, cmd) in ALL.into_iter().enumerate() {
            skin.areas.insert(
                cmd,
                Region {
                    rect: fallback(canvas, i),
                    alpha: vec![],
                },
            );
            names.push((format!("コマンド範囲{}", cmd.name()), Some(cmd)));
            for kind in ["オフ", "オン", "ターゲット", "クリック", "プレイ"] {
                names.push((cmd.sprite(kind), None));
            }
        }
        for (name, cmd) in names {
            let path = format!("__kaguya/vrm/{name}.alp");
            let p = VfsPath::new(Mount::Asset, &path)?;
            if !store.exists(&p) {
                continue;
            }
            let file = store.open_asset(&p)?;
            let mut header = [0; 24];
            read_exact_at(file.as_ref(), 0, &mut header)?;
            if &header[..4] != b"AP-2" {
                continue;
            }
            let rect = [
                long(&header, 4)?,
                long(&header, 8)?,
                long(&header, 12)?,
                long(&header, 16)?,
            ];
            let [x, y, w, h] = rect;
            ensure!(
                (1..=8192).contains(&w)
                    && (1..=8192).contains(&h)
                    && (-8192..=8192).contains(&x)
                    && (-8192..=8192).contains(&y)
                    && file.len()? >= 24 + 4 * (w * h) as u64,
                "invalid UI sprite {name}"
            );
            if let Some(cmd) = cmd {
                let data = read_all(file.as_ref(), 1 << 20)?;
                let image = crysirror_formats_arc::images_a::decode(
                    "kaguya/ap2",
                    &data,
                    &ImageDecodeContext::new(&path, &decoder),
                )?;
                let alpha = image.rgba.chunks_exact(4).map(|px| px[3]).collect();
                skin.areas.insert(cmd, Region { rect, alpha });
            } else {
                skin.sprites.insert(name, Sprite { path, rect });
            }
        }
        Ok(skin)
    }
    fn sprite(&self, stage: &mut Stage, key: &str, alpha: u8) -> Result<Option<Rect>> {
        let Some(sprite) = self.sprites.get(key) else {
            return Ok(None);
        };
        stage.put(
            -2,
            sprite.rect,
            json!({"kind":"image","asset":sprite.path,"alpha":alpha}),
            false,
        )?;
        Ok(Some(sprite.rect))
    }
    pub(super) fn hit(&self, commands: &[Command], input: InputFrame) -> Option<Command> {
        commands
            .iter()
            .copied()
            .find(|c| self.areas[c].hit(input.pointer_x, input.pointer_y))
    }
}
fn fallback([w, h]: [i32; 2], i: usize) -> Rect {
    let i = match i {
        11 => 8,
        12 => 9,
        _ => i,
    } as i32;
    let bar = (h / 20).clamp(1, 40);
    [
        w * i / 11,
        h - bar,
        (w * (i + 1) / 11 - w * i / 11).max(1),
        bar,
    ]
}
impl Command {
    fn name(self) -> &'static str {
        match self {
            QuickLoad => "クイックロード",
            QuickSave => "クイックセーブ",
            Load => "ロード",
            Save => "セーブ",
            Auto => "オート",
            Skip => "スキップ",
            Voice => "ボイス",
            Opacity => "透明度",
            Affinity => "好感度",
            Title => "タイトル",
            Hide => "非表示",
            Back => "バック",
            Stop => "ストップ",
        }
    }
    fn sprite(self, kind: &str) -> String {
        if self == Back {
            format!("コマンドバック{kind}")
        } else {
            format!("コマンド{kind}{}", self.name())
        }
    }
}
impl Player {
    pub(super) fn paint_message(&mut self) -> Result<()> {
        let [w, h] = self.config.canvas.context("missing message canvas")?;
        let ui = &self.ui;
        self.stage.clear(-2)?;
        self.stage.visible(-2, !ui.hidden)?;
        if ui.hidden {
            return Ok(());
        }
        let alpha = [255, 192, 128, 64][ui.opacity];
        let frame = if self.modern.get(26) != 0 && ui.skin.sprites.contains_key("メッセ枠2") {
            "メッセ枠2"
        } else {
            "メッセ枠"
        };
        let top = match ui.skin.sprite(&mut self.stage, frame, alpha)? {
            Some([_, y, _, _]) => y,
            None => {
                let y = h * 27 / 40;
                self.stage.put(
                    -2,
                    [0, y, w, h - y],
                    json!({"kind":"solid","color":[14,22,44,210],"alpha":alpha}),
                    false,
                )?;
                y
            }
        };
        let margin = w / 20;
        let bar = ui.skin.areas[&Auto].rect[1];
        let y = top + (h / 26).max(1);
        let size = (h / 27).clamp(12, 32);
        let text = if let Some(i) = ui.log {
            self.modern.messages.get(ui.history[i])?
        } else {
            self.message.clone()
        };
        self.stage.put(-2,[margin,y,(w-2*margin).max(1),(bar-y-2).max(1)],
            json!({"kind":"text","font":"default","size":size,"text":text,"color":[255,255,255,255]}),false)?;
        for c in self.commands() {
            let enabled = self.enabled(c);
            let active =
                (c == Auto && self.modern.auto_mode) || (c == Skip && self.modern.skip_mode);
            let hot = enabled && ui.hover == Some(c);
            let pressed = hot && ui.held == Some(c);
            let kind = if !enabled {
                "オフ"
            } else if pressed {
                "クリック"
            } else if hot {
                "ターゲット"
            } else if active {
                "プレイ"
            } else {
                "オン"
            };
            if ui
                .skin
                .sprite(&mut self.stage, &c.sprite(kind), 255)?
                .is_some()
            {
                continue;
            }
            if kind != "オン"
                && ui
                    .skin
                    .sprite(
                        &mut self.stage,
                        &c.sprite("オン"),
                        if enabled { 255 } else { 100 },
                    )?
                    .is_some()
            {
                continue;
            }
            let [x, y, cw, ch] = ui.skin.areas[&c].rect;
            let color = if !enabled {
                [32, 36, 45, 210]
            } else if pressed || active {
                [124, 68, 93, 250]
            } else if hot {
                [71, 105, 142, 250]
            } else {
                [34, 51, 80, 235]
            };
            self.stage.put(
                -2,
                [x, y, (cw - 1).max(1), ch],
                json!({"kind":"solid","color":color}),
                false,
            )?;
            let label = match c {
                QuickSave => "Q.SAVE",
                QuickLoad => "Q.LOAD",
                _ => c.name(),
            };
            let font = ((cw - 4) / label.chars().count() as i32)
                .clamp(8, 16)
                .min(ch);
            self.stage.put(-2,[x+2,y+(ch-font)/2,cw,ch],json!({"kind":"text","text":label,"font":"default","size":font,"color":if enabled{[255;4]}else{[148,148,148,255]}}),false)?;
        }
        if let Some((notice, _)) = &ui.notice {
            self.stage.put(
                -2,
                [margin, (top - 38).max(0), w - 2 * margin, 36],
                json!({"kind":"solid","color":[16,23,48,238]}),
                false,
            )?;
            self.stage
                .overlay_text(margin + 8, (top - 32).max(0), notice)?;
        }
        if ui.log.is_some() {
            self.stage
                .overlay_text(margin, (top - 36).max(0), "履歴    ↑  ↓    Esc")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_mask_hit_ignores_transparent_pixels_and_outside_coordinates() {
        let area = Region {
            rect: [890, 550, 2, 2],
            alpha: vec![0, 255, 255, 0],
        };
        assert!(!area.hit(890, 550));
        assert!(area.hit(891, 550));
        assert!(area.hit(890, 551));
        assert!(!area.hit(892, 550));
        assert!(!area.hit(i32::MIN, i32::MAX));
    }
    #[test]
    fn alternate_commands_share_one_position_in_each_mode() {
        for canvas in [[1024, 600], [1280, 720], [640, 480]] {
            assert_eq!(fallback(canvas, 11), fallback(canvas, 8));
            assert_eq!(fallback(canvas, 12), fallback(canvas, 9));
            for x in 0..canvas[0] {
                let hit = (0..11)
                    .filter(|&i| {
                        Region {
                            rect: fallback(canvas, i),
                            alpha: vec![],
                        }
                        .hit(x, canvas[1] - 1)
                    })
                    .count();
                assert_eq!(hit, 1);
            }
        }
    }
}
