// SPDX-License-Identifier: MPL-2.0
//! Outer scene 5 (2007). The game supplies two separate 1x3 button
//! strips, unlike the later, shared 2x5 selection atlas.
use super::*;

#[derive(Clone)]
pub(crate) struct Branch {
    pub(super) buttons: [String; 2],
    pub(super) scripts: [String; 2],
    pub(super) effects: [Effects; 2],
    pub(super) layout: Option<Layout>,
}

#[derive(Default, Clone)]
pub(super) struct Effects {
    pub(super) increment: Vec<u32>,
    pub(super) set: Option<u32>,
}
impl Effects {
    pub(super) fn apply(&self, flags: &mut BTreeMap<u32, i32>) {
        for &id in &self.increment {
            let value = flags.entry(id).or_default();
            *value = value.wrapping_add(1);
        }
        if let Some(id) = self.set {
            flags.insert(id, 1);
        }
    }
}

// 61D643, 61D804, 61DA20: the first push becomes the second option.
// 61D6BF, 61D880, 61DA9C: only index zero updates the flag bank.
pub(super) fn branch(
    text: &[u8],
    first: usize,
    menu: usize,
    test: usize,
    after: usize,
    call: &impl Fn(usize) -> Option<usize>,
    string: &impl Fn(u32) -> Option<String>,
) -> Option<Branch> {
    let b = text.get(menu..test)?;
    let d = text.get(test..after)?;
    if b.len() != 0x7c
        || b[0] != 0x68
        || b[0x11] != 0x68
        || b[0x6e..0x78] != [0xc7, 0x47, 0x68, 5, 0, 0, 0, 0x6a, 5, 0xe9]
        || test.checked_add_signed(word(b, 0x78).ok()? as i32 as isize)? != first + 0x91
        || call(menu + 12)? != call(first + 0x64)?
        || call(menu + 0x28)? != call(first + 0x64)?
        || call(menu + 0x46)? != first.checked_sub(0x2db)?
        || d.get(..10)? != [0x8b, 0x87, 0xa4, 2, 0, 0, 0x85, 0xc0, 0x0f, 0x85]
    {
        return None;
    }
    let alt = 14usize.checked_add(word(d, 10).ok()? as usize)?;
    if !matches!(alt, 0xcf | 0xef | 0xf0)
        || d.len() != alt + 0x3b
        || d[14] != 0x68
        || d[alt] != 0x68
        || call(test + 0x1a)? != call(first + 0x64)?
        || call(test + alt + 12)? != call(first + 0x64)?
        || call(test + 0x32)? != call(first + 0x75)?
        || call(test + alt + 0x24)? != call(first + 0x75)?
        || call(test + 0x44)? != call(first + 0x83)?
        || d[0x49..0x51] != [0xbb, 2, 0, 0, 0, 0x89, 0x5f, 0x68]
        || call(test + 0x55)? != call(first + 0x94)?
        || d[0x5d..0x61] != [0x6a, 0, 0x6a, 0]
        || call(test + 0x61)? != call(first + 0xa0)?
        || d[0x66..0x69] != [0xff, 0x47, 0x60]
        || d[alt + 0x36] != 0xe9
        || after.checked_add_signed(word(d, alt + 0x37).ok()? as i32 as isize)? != first + 0x83
    {
        return None;
    }
    let mut increment = Vec::new();
    let mut pos = 0x69;
    while pos + 32 <= alt && d[pos + 26..pos + 28] == [0xff, 0x87] {
        let id = word(d, pos + 12).ok()?;
        if !(400..=404).contains(&id)
            || d[pos + 11] != 0x68
            || word(d, pos + 28).ok()? != 0x2a8 + 4 * id
            || word(d, pos + 2).ok()? != 0x2a8 + 4 * id
        {
            return None;
        }
        increment.push(id);
        pos += 32;
    }
    if !(2..=3).contains(&increment.len())
        || pos + 11 > alt
        || d[pos + 6..pos + 11] != [0xbd, 1, 0, 0, 0]
        || d[alt - 11..alt - 9] != [0x89, 0xaf]
        || d[alt - 5] != 0xe9
        || word(d, alt - 9).ok()? != word(d, pos + 2).ok()?
        || (test + alt).checked_add_signed(word(d, alt - 4).ok()? as i32 as isize)?
            != (first + 0xad).checked_add_signed(word(text, first + 0xa9).ok()? as i32 as isize)?
    {
        return None;
    }
    let set = match word(d, alt - 9).ok()? {
        0x2ac => 1,
        0x2b0 => 2,
        0x2b4 => 3,
        _ => return None,
    };
    let button = |p| bmp(string(word(b, p).ok()?)?);
    let script = |p| script_path(string(word(d, p).ok()?)?);
    Some(Branch {
        buttons: [button(0x12)?, button(1)?],
        scripts: [script(15)?, script(alt + 1)?],
        effects: [
            Effects {
                increment,
                set: Some(set),
            },
            Effects::default(),
        ],
        layout: None,
    })
}

pub(super) fn bmp(s: String) -> Option<String> {
    let s = s.replace('\\', "/");
    let lower = s.to_ascii_lowercase();
    if !lower.starts_with("obj/") || !lower.ends_with(".bmp") {
        return None;
    }
    VfsPath::new(Mount::Asset, &s).ok()?;
    Some(s)
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Layout {
    pub(super) plate: String,
    xy: [[i32; 2]; 3],
}

impl Layout {
    pub(super) fn load(fs: &dyn ClientStorage) -> Result<Self> {
        let bytes = read(fs, "cfg/init.ini").or_else(|_| read(fs, "__neko/cfg/init.ini"))?;
        Self::parse(&bytes)
    }
    fn parse(bytes: &[u8]) -> Result<Self> {
        // 4325F0..432688 config table, 4A8E77..4A95DA lookups.
        let mut fields = BTreeMap::new();
        for line in bytes.split(|c| *c == b'\n') {
            let mut it = line
                .split(|c| c.is_ascii_whitespace() || *c == b',')
                .filter(|s| !s.is_empty());
            if let (Some(key), Some(value)) = (it.next(), it.next()) {
                fields.entry(key).or_insert(value);
            }
        }
        let field = |key: &str| -> Result<String> {
            sjis(
                fields
                    .get(key.as_bytes())
                    .with_context(|| format!("missing Neko selection setting {key}"))?,
            )
        };
        let point = |prefix: &str| -> Result<[i32; 2]> {
            Ok([
                field(&format!("{prefix}PosX"))?.parse()?,
                field(&format!("{prefix}PosY"))?.parse()?,
            ])
        };
        let layout = Self {
            plate: bmp(field("SelectPlateFilename")?).context("invalid Neko selection plate")?,
            xy: [
                point("SelectPlate")?,
                point("SelectButton1")?,
                point("SelectButton2")?,
            ],
        };
        ensure!(layout.valid(), "Neko selection outside coordinate range");
        Ok(layout)
    }
    fn valid(&self) -> bool {
        bmp(self.plate.clone()).is_some()
            && self
                .xy
                .iter()
                .flatten()
                .all(|p| (-65536..=65536).contains(p))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Choice {
    layout: Layout,
    images: [String; 3],
    sizes: [[i32; 2]; 3],
    age: i32,
    hover: Option<usize>,
    selected: Option<usize>,
}
impl Choice {
    pub(super) fn new(layout: Layout, images: [String; 3], sizes: [[i32; 2]; 3]) -> Result<Self> {
        ensure!(
            sizes[1..].iter().all(|s| s[1] % 3 == 0),
            "invalid Neko 1x3 choice atlas"
        );
        Ok(Self {
            layout,
            images,
            sizes,
            age: 0,
            hover: None,
            selected: None,
        })
    }
    pub(super) fn valid(&self) -> bool {
        self.layout.valid()
            && Chapter::assets_valid(&self.images, &self.sizes)
            && self.sizes[1..].iter().all(|s| s[1] % 3 == 0)
            && (0..=20).contains(&self.age)
            && self.hover.is_none_or(|i| i < 2)
            && self.selected.is_none_or(|i| i < 2)
    }
    pub(super) fn result(&self) -> Option<usize> {
        self.selected.filter(|_| self.age == 20)
    }
    pub(super) fn tick(&mut self, scene: &mut Scene, f: &InputFrame, keys: u64) -> bool {
        if self.age < 20 {
            scene.dirty = true;
            self.age += 1;
            return self.result().is_some();
        }
        if self.selected.is_some() {
            return true;
        }
        // 61C175 action 0 + cursor, 420E20 pressed edge, 40F0D0
        // excludes the right and bottom boundaries.
        let hit = (0..2).find(|i| {
            let [x, y] = self.layout.xy[i + 1];
            let [w, h] = self.sizes[i + 1];
            (x..x + w).contains(&f.pointer_x) && (y..y + h / 3).contains(&f.pointer_y)
        });
        scene.dirty |= hit != self.hover;
        self.hover = hit;
        if hit.is_some() && keys & (buttons::MOUSE_LEFT | buttons::SPACE) != 0 {
            self.selected = hit;
            self.age = 0;
            scene.dirty = true;
        }
        false
    }
    pub(super) fn draw(&self, layers: &mut Layers, [w, h]: [u32; 2]) {
        // 4A8A60 / 4A8610 quadratic Y displacement, 4A8750 dimmer.
        let (dy, alpha) = if self.selected.is_some() {
            (self.age * self.age / 10, 255 - 255 * self.age / 20)
        } else {
            (-(20 - self.age) * (20 - self.age) / 10, 255 * self.age / 20)
        };
        layers.insert(
            92600,
            json!({"id":92600,"order":[90000,0],"rect":[0,0,w,h],
            "paint":{"kind":"solid","color":[0,0,0,alpha*160/255]}}),
        );
        for i in 0..3 {
            let [x, y] = self.layout.xy[i];
            let [width, height] = self.sizes[i];
            let (row, rows) = if i == 0 {
                (0, 1)
            } else if self.selected == Some(i - 1) {
                (2, 3)
            } else if self.hover == Some(i - 1) {
                (1, 3)
            } else {
                (0, 3)
            };
            let id = 92601 + i as u32;
            layers.insert(
                id,
                json!({"id":id,"order":[90000,id],"rect":[x,y+dy,width,height/rows],
                "uv":[0.0,row as f32/rows as f32,1.0,(row+1) as f32/rows as f32],
                "paint":{"kind":"image","asset":self.images[i],"tint":[255,255,255,alpha]}}),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG:&[u8]=b"SelectPlateFilename obj\\plate.bmp\nSelectPlatePosX 100\nSelectPlatePosY 45\nSelectButton1PosX 111\nSelectButton1PosY 60\nSelectButton2PosX 111\nSelectButton2PosY 100\n";
    fn route() -> Result<Route> {
        Ok(Route::Select(Branch {
            buttons: ["obj/top.bmp".into(), "obj/bottom.bmp".into()],
            scripts: ["scr/x.txt".into(), "scr/y.txt".into()],
            effects: [
                Effects {
                    increment: vec![400, 401],
                    set: Some(1),
                },
                Effects::default(),
            ],
            layout: Some(Layout::parse(CFG)?),
        }))
    }
    #[test]
    fn scene_five_rejects_unknown_layout_and_invalid_strips() -> Result<()> {
        assert!(Layout::parse(b"SelectPlateFilename obj/plate.bmp").is_err());
        let mut s = State::default();
        let Output::NekoChapter(names) = route()?.finish(&mut s)? else {
            panic!("missing menu request")
        };
        assert!(
            s.neko
                .chapter
                .bind(names, [[200, 160], [180, 119], [180, 120]])
                .is_err()
        );
        assert!(!s.neko.chapter.valid());
        Ok(())
    }
    #[test]
    fn scene_five_uses_cursor_and_selected_branch_flags_only_after_exit() -> Result<()> {
        for i in 0..2 {
            let mut s = State::default();
            let route = route()?;
            let Output::NekoChapter(names) = route.finish(&mut s)? else {
                panic!("missing selection assets")
            };
            assert_eq!(names, ["obj/plate.bmp", "obj/top.bmp", "obj/bottom.bmp"]);
            s.neko
                .chapter
                .bind(names, [[200, 160], [180, 120], [180, 120]])?;
            let input = InputFrame {
                pointer_x: 111,
                pointer_y: 60 + 40 * i,
                ..Default::default()
            };
            let mut layers = Layers::new();
            s.neko.chapter.draw(&mut layers, [800, 600]);
            assert_eq!(layers[&92601]["rect"][1], 5);
            for _ in 0..20 {
                assert!(
                    !s.neko
                        .chapter
                        .tick(&mut s.scene, &input, buttons::MOUSE_LEFT)
                );
            }
            let outside = InputFrame {
                pointer_x: 291,
                pointer_y: 60,
                ..Default::default()
            };
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &outside, buttons::MOUSE_LEFT)
            );
            assert!(!s.neko.chapter.tick(&mut s.scene, &input, 0));
            s.neko.chapter.draw(&mut layers, [800, 600]);
            assert_eq!(layers[&92600]["paint"]["color"][3], 160);
            let id = 92602 + i as u32;
            assert_eq!(layers[&id]["rect"], json!([111, input.pointer_y, 180, 40]));
            assert_eq!(layers[&id]["uv"][1], json!(1.0f32 / 3.0));
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &input, buttons::MOUSE_LEFT)
            );
            s.neko.chapter = serde_json::from_slice(&serde_json::to_vec(&s.neko.chapter)?)?;
            assert!(s.neko.chapter.valid());
            s.neko.chapter.draw(&mut layers, [800, 600]);
            assert_eq!(layers[&id]["uv"][1], json!(2.0f32 / 3.0));
            for t in 1..=20 {
                assert_eq!(
                    s.neko
                        .chapter
                        .tick(&mut s.scene, &outside, buttons::MOUSE_LEFT),
                    t == 20
                );
            }
            assert!(s.neko.chapter.flags.is_empty());
            assert!(matches!(route.finish(&mut s)?, Output::EnterScript));
            assert_eq!(
                s.neko.script.as_deref(),
                Some(if i == 0 { "scr/x.txt" } else { "scr/y.txt" })
            );
            if i == 0 {
                assert_eq!(
                    s.neko.chapter.flags,
                    BTreeMap::from([(1, 1), (400, 1), (401, 1)])
                );
            } else {
                assert!(s.neko.chapter.flags.is_empty());
            }
        }
        Ok(())
    }
}
