// SPDX-License-Identifier: MPL-2.0
//! 2017 CGameSelectScene. The chart writes a descriptor at +76684,
//! but the concrete scene at 40FA62 builds exactly two five-state buttons.
//! It does not iterate the descriptor to decide which buttons to draw.
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Selection {
    // CSelection 45ECB7..45EDFE, CViewSelection 45F153..45F241.
    columns: i32,
    cells: Vec<[i32; 2]>,
    atlas: String,
    size: [i32; 2],
    canvas: [u32; 2],
    pointer: Option<[i32; 2]>,
    focus: Option<usize>,
    // Native hover counter: -50 to +50 per mille over eight ticks.
    zoom: i32,
    from: i32,
    ticks: u32,
    confirmed: Option<u32>,
    #[serde(default)]
    frame: Option<Frame>,
}

impl ContextState {
    pub(crate) fn bind_choice(
        &mut self,
        path: String,
        size: [i32; 2],
        canvas: [u32; 2],
    ) -> Result<()> {
        let Some(Modal::Select(menu)) = &mut self.flags.modal else {
            anyhow::bail!("Neko selection atlas without pending flow choice")
        };
        ensure!(menu.atlas.is_empty(), "duplicate Neko selection atlas");
        ensure!(
            valid_size(size, canvas),
            "invalid Neko two-by-five choice atlas {size:?}"
        );
        VfsPath::new(Mount::Asset, &path)?;
        menu.atlas = path;
        menu.size = size;
        menu.canvas = canvas;
        Ok(())
    }
}

fn valid_size([w, h]: [i32; 2], canvas: [u32; 2]) -> bool {
    canvas.iter().all(|n| (200..=8192).contains(n))
        && (2..=16384).contains(&w)
        && w % 2 == 0
        && (5..=16384).contains(&h)
        && h % 5 == 0
}

impl Selection {
    pub(super) fn new(a: &[i32; 32]) -> Result<Self> {
        ensure!(
            (0..=3).contains(&a[0]) && a[1] > 0,
            "invalid Neko choice descriptor"
        );
        let count = a[0] as usize + 1;
        let cells = (0..count).map(|i| [a[2 + 2 * i], a[3 + 2 * i]]).collect();
        Ok(Self {
            columns: a[1],
            cells,
            ..Self::default()
        })
    }

    pub(super) fn view(bits: i32) -> Self {
        let cells = match bits & 3 {
            1 => vec![[0, 0]],
            2 => vec![[1, 0]],
            _ => vec![[0, 0], [1, 0]],
        };
        Self {
            columns: 2,
            cells,
            ..Self::default()
        }
    }

    pub(super) fn valid(&self, scene: &Scene, canvas: [u32; 2]) -> bool {
        self.frame.as_ref().is_none_or(Frame::valid)
            && scene.choosing
            && scene.choices.len() == 2
            && scene.selected < 2
            && self.canvas == canvas
            && valid_size(self.size, canvas)
            && VfsPath::new(Mount::Asset, &self.atlas).is_ok()
            && (1..=4).contains(&self.cells.len())
            && self.columns > 0
            && self.focus.is_none_or(|i| i < 2)
            && self
                .confirmed
                .is_none_or(|t| t <= EXIT && self.focus == Some(scene.selected))
            && self.ticks <= 8
            && self.from.abs_diff(0) <= 50
            && self.zoom.abs_diff(0) <= 50
    }

    fn rect(&self, i: usize) -> [i32; 4] {
        // The source and the hit boxes share the width/1280 scale.
        // 40FA20..40FB0A, 4A41F2. Hit boxes do not grow on hover.
        let scale = |n| n * self.canvas[0] as i32 / 1280;
        [
            scale(281),
            scale([160, 312][i]),
            scale(self.size[0] / 2),
            scale(self.size[1] / 5),
        ]
    }

    pub(super) fn tick(&mut self) -> bool {
        if let Some(frame) = &mut self.frame
            && frame.time < ENTRY
        {
            frame.time += 1;
            return true;
        }
        if let Some(t) = &mut self.confirmed {
            *t = (*t + 1).min(EXIT);
            return true;
        }
        if self.ticks == 0 {
            return false;
        }
        self.ticks -= 1;
        let dest = match self.focus {
            Some(0) => 50,
            Some(_) => -50,
            None => 0,
        };
        self.zoom = dest + (self.from - dest) * self.ticks as i32 / 8;
        true
    }

    pub(super) fn input(&mut self, scene: &mut Scene, f: &InputFrame, keys: u64) -> Result<bool> {
        if self.frame.as_ref().is_some_and(|frame| frame.time < ENTRY) {
            return Ok(false);
        }
        if let Some(t) = self.confirmed {
            return Ok(t == EXIT);
        }
        ensure!(!self.atlas.is_empty(), "Neko selection image not bound");
        let point = [f.pointer_x, f.pointer_y];
        let hit = (0..2).find(|&i| {
            let [x, y, w, h] = self.rect(i);
            (x..x + w).contains(&point[0]) && (y..y + h).contains(&point[1])
        });
        let click = keys & buttons::MOUSE_LEFT != 0;
        let previous = self.focus;
        if click || self.pointer != Some(point) {
            self.focus = hit;
            self.pointer = Some(point);
        }
        // Keep the shared ADV keyboard fallback on the same focus/commit path.
        if !click && keys & (buttons::UP | buttons::DOWN) != 0 {
            self.focus = Some(1 - self.focus.unwrap_or(scene.selected));
        }
        let confirm =
            click && hit.is_some() || !click && keys & (buttons::ENTER | buttons::SPACE) != 0;
        if confirm {
            self.focus.get_or_insert(scene.selected);
            self.confirmed = Some(0);
            scene.dirty = true;
        }
        if let Some(i) = self.focus {
            scene.selected = i;
        }
        if previous != self.focus {
            self.from = self.zoom;
            self.ticks = 8;
            scene.dirty = true;
        }
        Ok(false)
    }

    pub(super) fn draw(&self, layers: &mut Layers) {
        // Replace the shared text-choice rows with the original atlas.
        for id in 1600..1604 {
            layers.remove(&id);
        }
        if self.atlas.is_empty() {
            return;
        }
        let alpha = self
            .confirmed
            .map_or(255, |t| (EXIT - t).min(30) * 255 / 30);
        if let Some(frame) = &self.frame {
            frame.draw(layers, self.canvas[0], alpha);
        }
        for i in 0..2 {
            let [x, y, w, h] = self.rect(i);
            let progress = self.frame.as_ref().map_or(15, |frame| {
                frame.time.saturating_sub(15 + i as u32 * 5).min(15)
            });
            if progress == 0 {
                continue;
            }
            let alpha = alpha * progress / 15;
            let z = if progress < 15 {
                (15 - progress) as i32 * 100 / 15
            } else if i == 0 {
                self.zoom
            } else {
                -self.zoom
            };
            let (dw, dh) = (w * z / 1000, h * z / 1000);
            let id = 91000 + i as u32;
            // Button vtable +48 at 4A3E81: row = checked*2 + hover.
            let row = if self.focus == Some(i) {
                if self.confirmed.is_some() { 2 } else { 1 }
            } else {
                0
            };
            let u = i as f32 / 2.;
            let v = row as f32 / 5.;
            layers.insert(
                id,
                json!({"id":id, "order":[90000,id],
                "rect":[x-dw/2,y-dh/2,w+dw,h+dh],
                "uv":[u,v,u+0.5,(row+1) as f32/5.],
                "paint":{"kind":"image","asset":self.atlas,"tint":[255,255,255,alpha]}}),
            );
        }
    }
}

// 4108A6 schedules two 40-tick counters, the second starts after one third
// of the first (4107D7). A 30-tick fade follows before 410A3F resumes FLOW.
const EXIT: u32 = 40 + 40 / 3 + 30;

// CGameSelectScene::init at 40FFB0..41009B reads these three NUL-terminated
// image names next to the message-window key. The same key also appears in
// the settings registry, where the following strings are not image names.
fn table(data: &[u8]) -> Result<Option<Vec<String>>> {
    let marker = b"MsgWinSquareFilename\0";
    let mut found = None;
    for (i, _) in data
        .windows(marker.len())
        .enumerate()
        .filter(|(_, s)| *s == marker)
    {
        let mut at = (i + marker.len()).next_multiple_of(4);
        let mut files = Vec::new();
        for _ in 0..3 {
            let Some(rest) = data.get(at..) else { break };
            let Some(n) = rest.iter().take(260).position(|b| *b == 0) else {
                break;
            };
            if !rest[..n].ends_with(b".bmp") {
                break;
            }
            let path = sjis(&rest[..n])?.replace('\\', "/");
            VfsPath::new(Mount::Asset, &path)?;
            files.push(path);
            at = (at + n + 1).next_multiple_of(4);
        }
        if files.len() == 3 {
            ensure!(found.is_none(), "ambiguous Neko choice resource table");
            found = Some(files);
        }
    }
    Ok(found)
}

impl ContextState {
    pub(crate) fn choice_names(fs: &dyn ClientStorage) -> Result<Vec<String>> {
        Ok(player_table(fs, table)?.unwrap_or_default())
    }

    pub(crate) fn bind_choice_frame(
        &mut self,
        files: Vec<String>,
        sizes: [[i32; 2]; 3],
    ) -> Result<()> {
        let Some(Modal::Select(menu)) = &mut self.flags.modal else {
            anyhow::bail!("Neko selection frame without pending choice")
        };
        let frame = Frame {
            files: files
                .try_into()
                .map_err(|_| anyhow::anyhow!("incomplete Neko choice frame"))?,
            sizes,
            time: 0,
        };
        ensure!(
            menu.frame.is_none() && frame.valid(),
            "invalid Neko selection frame"
        );
        menu.frame = Some(frame);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Frame {
    files: [String; 3],
    sizes: [[i32; 2]; 3],
    time: u32,
}
const ENTRY: u32 = 15 + 15 + 5;
impl Frame {
    fn valid(&self) -> bool {
        self.time <= ENTRY
            && self
                .files
                .iter()
                .all(|p| VfsPath::new(Mount::Asset, p).is_ok())
            && self.sizes.iter().flatten().all(|n| (1..=16384).contains(n))
    }

    fn draw(&self, layers: &mut Layers, width: u32, alpha: u32) {
        // 4100CC..41013F: two rules meet at 204, then open to reveal
        // the panel (4111BE). The buttons enter five ticks apart.
        let t = self.time as i32;
        let (top, bottom) = if t < 15 {
            (465 - 261 * t / 15, 41 + 163 * t / 15)
        } else {
            (
                204 - 163 * (t - 15).min(15) / 15,
                204 + 261 * (t - 15).min(15) / 15,
            )
        };
        let scale = |v: i32| v * width as i32 / 1280;
        let mut put = |id: u32, i: usize, x: i32, y: i32, clipped: bool| {
            let [w, h] = self.sizes[i];
            let lo = if clipped { top.max(y) } else { y };
            let hi = if clipped { bottom.min(y + h) } else { y + h };
            if lo >= hi {
                return;
            }
            let rect = [scale(x), scale(lo), scale(w).max(1), scale(hi - lo).max(1)];
            let uv = [
                0.,
                (lo - y) as f32 / h as f32,
                1.,
                (hi - y) as f32 / h as f32,
            ];
            layers.insert(
                id,
                json!({"id":id,"order":[89999,id],"rect":rect,"uv":uv,
                "paint":{"kind":"image","asset":self.files[i],"tint":[255,255,255,alpha]}}),
            );
        };
        if t >= 15 {
            put(90996, 1, 0, 41, true);
            put(90997, 2, 387, 54, true);
        }
        put(90998, 0, 0, top, false);
        put(90999, 0, 0, bottom, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorated_choice_clips_frame_staggers_buttons_and_gates_input() -> Result<()> {
        let mut fields = Vec::new();
        for value in [
            "MsgWinSquareFilename",
            "MsgWinSquarePosX",
            "MsgWinSquareFilename",
            "obj\\rule.bmp",
            "obj\\panel.bmp",
            "obj\\head.bmp",
        ] {
            fields.extend_from_slice(value.as_bytes());
            fields.push(0);
            fields.resize(fields.len().next_multiple_of(4), 0);
        }
        let files = table(&fields)?.unwrap();
        assert_eq!(files, ["obj/rule.bmp", "obj/panel.bmp", "obj/head.bmp"]);
        let mut chart = ContextState {
            flow: true,
            ..Default::default()
        };
        chart.flags.modal = Some(Modal::Select(Selection::view(0)));
        let mut scene = Scene::default();
        scene.choices = vec![("a".into(), 3), ("b".into(), 3)];
        scene.choose()?;
        let size = [640, 360];
        chart.bind_choice("obj/menu.alp".into(), [1436, 600], size)?;
        chart.bind_choice_frame(files, [[1280, 1], [1280, 424], [505, 75]])?;
        assert!(chart.valid_flow(&scene, size));
        let mut layers = Layers::new();
        for i in 1..=ENTRY {
            chart.advance_flow(&mut scene, 16);
            if i < ENTRY {
                assert!(!chart.flow_input(&mut scene, &InputFrame::default(), buttons::ENTER)?);
            }
            layers.clear();
            chart.draw_flow(&mut layers, size);
            if i == 18 {
                assert_eq!(layers[&90996]["rect"], json!([0, 86, 640, 42]));
                assert!(layers.contains_key(&91000));
                assert!(!layers.contains_key(&91001));
            }
        }
        assert_eq!(layers[&90996]["rect"], json!([0, 20, 640, 212]));
        assert_eq!(layers[&91001]["rect"], json!([140, 156, 359, 60]));
        assert_eq!(layers[&91001]["paint"]["asset"], "obj/menu.alp");
        let f = InputFrame {
            pointer_x: 141,
            pointer_y: 157,
            ..Default::default()
        };
        assert!(!chart.flow_input(&mut scene, &f, buttons::MOUSE_LEFT)?);
        assert_eq!(scene.selected, 1);
        Ok(())
    }

    #[test]
    fn descriptor_uses_only_the_active_pairs_and_keeps_view_history() -> Result<()> {
        let mut args = [0; 32];
        args[..10].copy_from_slice(&[3, 8, 2, 3, 5, 6, 1, 0, 8, 9]);
        for count in 1..=4 {
            args[0] = count as i32 - 1;
            let menu = Selection::new(&args)?;
            assert_eq!(menu.cells, [[2, 3], [5, 6], [1, 0], [8, 9]][..count]);
        }
        assert_eq!(Selection::view(0x11).cells, [[0, 0]]);
        assert_eq!(Selection::view(0x12).cells, [[1, 0]]);
        assert_eq!(Selection::view(0x13).cells, [[0, 0], [1, 0]]);
        Ok(())
    }

    #[test]
    #[ignore = "requires the local 2017 player"]
    fn mounted_player_selection_table() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2017")?)?;
        let pe = crysirror_resource::pe::PeData::parse(&exe)?;
        let section = pe
            .sections()
            .iter()
            .find(|s| s.name.starts_with(b".rdata\0"))
            .unwrap();
        let names = table(pe.rva_slice(section.rva, section.file_size as usize)?)?.unwrap();
        assert_eq!(names.len(), 3);
        assert_ne!(names[1], names[2]);
        Ok(())
    }
}
