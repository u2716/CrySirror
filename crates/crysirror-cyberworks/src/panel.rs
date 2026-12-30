// SPDX-License-Identifier: MPL-2.0
//! e0 image-button groups. 422B90/479240 read f0 references and four
//! variable-length lists of (frame, position) pairs per button. 457BA0
//! enables one-based buttons. 4650C0 and 469670 dispatch press and cancel.
use super::*;
use crysirror_resource::io::read_all_checked;
use serde_json::Value;
const BASE: u32 = 0x20000;
const PREVIEW: u32 = BASE + 1025;

struct Button {
    slot: i32,
    frames: [Vec<[i32; 2]>; 4],
    value: i32,
    call: i32,
    selected: bool,
}
struct Group {
    background: i32,
    preview: Option<(i32, [i32; 2])>,
    buttons: Vec<Button>,
    cancel: i32,
}

fn row<const N: usize>(d: &mut &[u8]) -> Result<[i32; N]> {
    let mut out = [0; N];
    for x in &mut out {
        let (head, tail) = d.split_first_chunk::<4>().context("truncated e0 field")?;
        *x = i32::from_le_bytes(*head);
        *d = tail;
    }
    Ok(out)
}
fn vector<const N: usize>(d: &mut &[u8]) -> Result<Vec<[i32; N]>> {
    let [count] = row(d)?;
    ensure!((0..=4096).contains(&count), "invalid e0 vector count");
    (0..count).map(|_| row(d)).collect()
}
impl Group {
    fn parse(d: &[u8]) -> Result<Self> {
        Self::for_profile(d, false)
    }

    fn for_profile(mut d: &[u8], legacy: bool) -> Result<Self> {
        ensure!(d.len() <= 1 << 20, "oversized e0 definition");
        let [background] = row(&mut d)?;
        let slots = vector::<1>(&mut d)?;
        let images = vector::<1>(&mut d)?;
        let points = vector::<1>(&mut d)?;
        // Chou no Yume e0 354/355 pair a common preview location with
        // each button's separate f0 point. The other nine groups omit it.
        let preview = if legacy {
            match (slots.as_slice(), images.as_slice(), points.as_slice()) {
                ([], [], []) => None,
                ([[slot]], [[image]], [[point]]) => Some((*slot, [*image, *point])),
                _ => bail!("unsupported 2005 e0 preview layout"),
            }
        } else {
            None
        };
        let [count] = row(&mut d)?;
        ensure!((0..=512).contains(&count), "invalid e0 button count");
        let mut buttons = Vec::new();
        for _ in 0..count {
            let [slot, _, _, _, _] = row(&mut d)?;
            let frames = [
                vector(&mut d)?,
                vector(&mut d)?,
                vector(&mut d)?,
                if legacy { Vec::new() } else { vector(&mut d)? },
            ];
            // The 2005 records have three frame lists and six trailing
            // words. Do not retry malformed modern records as older ones.
            let [value, call, _, _, selected, _] = row(&mut d)?;
            if !legacy {
                row::<2>(&mut d)?;
            }
            buttons.push(Button {
                slot,
                frames,
                value,
                call,
                selected: selected == 1,
            });
        }
        vector::<1>(&mut d)?;
        if !legacy {
            row::<4>(&mut d)?;
        }
        let [cancel, _, _, _] = row(&mut d)?;
        ensure!(d.is_empty(), "trailing e0 fields");
        Ok(Self {
            background,
            preview,
            buttons,
            cancel,
        })
    }
}
#[derive(Debug, PartialEq)]
struct Faces {
    normal: [i32; 2],
    highlight: Option<[i32; 2]>,
    preview: Option<[i32; 2]>,
}

impl Group {
    fn faces(&self, index: usize, legacy: bool) -> Result<Option<Faces>> {
        let b = &self.buttons[index];
        if !legacy {
            return Ok(Some(Faces {
                normal: *b.frames[0].first().context("missing button normal state")?,
                highlight: b.frames[1].first().copied(),
                preview: None,
            }));
        }
        // In seven groups the final, frameless record returns the cancel
        // value. Its slot can alias a real button and must not steal hits.
        if index + 1 == self.buttons.len()
            && b.value == self.cancel
            && b.call == -1
            && b.frames.iter().all(Vec::is_empty)
        {
            return Ok(None);
        }
        // In the two-face groups the first pair draws at the common preview
        // location. Only the last pair and the idle state share a hit area.
        let (target, preview) = match b.frames[0].as_slice() {
            [target] => (*target, None),
            [preview, target] if self.preview.is_some() => (*target, Some(*preview)),
            _ => bail!("unsupported 2005 e0 button frames"),
        };
        let (normal, highlight) = match b.frames[1].as_slice() {
            [] => (target, None),
            [idle] => (*idle, Some(target)),
            _ => bail!("unsupported 2005 e0 idle frames"),
        };
        Ok(Some(Faces {
            normal,
            highlight,
            preview,
        }))
    }
}

pub(super) fn validate(data: &[u8]) -> Result<usize> {
    Ok(Group::parse(data)?.buttons.len())
}

#[derive(Clone)]
struct Face {
    path: String,
    point: [i32; 3],
    size: [u32; 2],
}
impl Face {
    fn contains(&self, x: i32, y: i32) -> bool {
        let [left, top, _] = self.point;
        let [w, h] = self.size;
        x >= left && y >= top && x.abs_diff(left) < w && y.abs_diff(top) < h
    }
    fn draw(&self, id: u32, order: i32) -> Value {
        let [x, y, _] = self.point;
        let [w, h] = self.size;
        json!({"op":"put","layer":{"id":id,"order":[3,order],"rect":[x,y,w,h],"paint":{"kind":"image","asset":self.path}}})
    }
}
struct Item {
    normal: Face,
    highlight: Option<Face>,
    preview: Option<Face>,
    value: i32,
    call: i32,
}
pub(super) struct Panel {
    pub group: i32,
    pub dest: i32,
    background: Option<Face>,
    preview: Option<Face>,
    items: Vec<Item>,
    cancel: i32,
    focus: usize,
    pointer: Option<[i32; 2]>,
}
impl Panel {
    pub fn draw(&self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let mut ops = Vec::new();
        if let Some(bg) = &self.background {
            ops.push(bg.draw(BASE, 0));
        }
        if let Some(face) = self.items[self.focus]
            .preview
            .as_ref()
            .or(self.preview.as_ref())
        {
            ops.push(face.draw(PREVIEW, 1));
        }
        for (i, item) in self.items.iter().enumerate() {
            let focused = i == self.focus;
            let face = if focused {
                item.highlight.as_ref().unwrap_or(&item.normal)
            } else {
                &item.normal
            };
            ops.push(face.draw(
                BASE + 1 + i as u32,
                1 + i as i32 + i32::from(self.preview.is_some()),
            ));
            if focused {
                let alpha = if item.highlight.is_none() { 48 } else { 0 };
                let [x, y, _] = face.point;
                let [w, height] = face.size;
                ops.push(json!({"op":"put","layer":{"id":BASE+1024,"order":[3,1024],"rect":[x,y,w,height],
                    "paint":{"kind":"solid","color":[255,255,255,alpha]}}}));
            }
        }
        stage::submit(h, id, ops)
    }
    pub fn clear(&self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        stage::submit(
            h,
            id,
            (u32::from(self.background.is_none())..=self.items.len() as u32)
                .chain([1024])
                .chain(self.preview.is_some().then_some(PREVIEW - BASE))
                .map(|i| json!({"op":"remove","id":BASE+i}))
                .collect(),
        )
    }
    pub fn update(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        input: InputFrame,
        flags: &Flags,
    ) -> Result<Option<(i32, i32)>> {
        let pressed = input.buttons_pressed;
        let old = self.focus;
        let [x, y] = [input.pointer_x, input.pointer_y];
        let hovered = self
            .items
            .iter()
            .rposition(|button| button.normal.contains(x, y));
        if self
            .pointer
            .replace([x, y])
            .is_some_and(|old| old != [x, y])
            && let Some(i) = hovered
        {
            self.focus = i;
        }
        if pressed & (buttons::UP | buttons::LEFT | buttons::WHEEL_UP) != 0 {
            self.focus = (self.focus + self.items.len() - 1) % self.items.len();
        } else if pressed & (buttons::DOWN | buttons::RIGHT | buttons::WHEEL_DOWN) != 0 {
            self.focus = (self.focus + 1) % self.items.len();
        }
        if old != self.focus {
            self.draw(h, id)?;
        }
        if flags.lock {
            return Ok(None);
        }
        if !flags.lock_right
            && pressed & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0
            && self.cancel != -1
        {
            return Ok(Some((self.cancel, -1)));
        }
        let hit = if pressed & buttons::MOUSE_LEFT != 0 {
            hovered
        } else if pressed & (buttons::ENTER | buttons::SPACE) != 0 {
            Some(self.focus)
        } else {
            None
        };
        Ok(hit.map(|i| (self.items[i].value, self.items[i].call)))
    }
}

impl Player {
    pub(super) fn panel(&mut self, h: &mut dyn HostServices, op: i32, r: &Record) -> Result<()> {
        let [group, dest, effect] = r.expect()?;
        let group = group.number()?;
        let dest = if op == 28 {
            dest.address()?
        } else {
            dest.number()?
        };
        effect.number()?;
        let id = self
            .config
            .panels
            .get(usize::try_from(group)?)
            .copied()
            .context("missing e0 button group")?;
        let root = self.config.scripts.clone();
        let pictures = self.config.picture_root()?.to_owned();
        let picture_ids = self.picture_ids.clone();
        let ids = self.config.layers.clone();
        let old_layers = self.config.profile == "2005";
        let store = h.storage(self.id)?;
        let enabled = self.enabled.remove(&group).unwrap_or_default();
        self.state = State::PreparingPanel(self.pool.spawn(move |cancel| {
            let read = |index: u32| {
                let path = VfsPath::new(Mount::Asset, &format!("{root}/{index}.dat"))?;
                read_all_checked(store.open_asset(&path)?.as_ref(), 1 << 20, &|| {
                    cancel.check()
                })
            };
            let data = Group::for_profile(&read(id)?, old_layers)?;
            let face = |slot: i32, [frame, position]: [i32; 2]| -> Result<Face> {
                cancel.check()?;
                let id = ids
                    .get(usize::try_from(slot)?)
                    .context("missing button f0")?;
                let definition = stage::Definition::for_profile(&read(*id)?, old_layers)?;
                let source = stage::picture_id(&picture_ids, definition.resolve(frame)?)?;
                let point = definition.point(position, &[None; 10])?;
                let (path, size) = stage::picture(store.as_ref(), &pictures, source)?;
                Ok(Face { path, point, size })
            };
            let background = (data.background != -1)
                .then(|| face(data.background, [1, 0]))
                .transpose()?;
            let preview = data
                .preview
                .map(|(slot, pair)| face(slot, pair))
                .transpose()?;
            let mut items = Vec::new();
            let mut focus = 0;
            for (i, b) in data.buttons.iter().enumerate() {
                if op == 36 && !enabled.contains(&(i as i32 + 1)) {
                    continue;
                }
                let Some(plan) = data.faces(i, old_layers)? else {
                    continue;
                };
                let normal = face(b.slot, plan.normal)?;
                let highlight = plan.highlight.map(|pair| face(b.slot, pair)).transpose()?;
                let preview = plan.preview.map(|pair| face(b.slot, pair)).transpose()?;
                if b.selected {
                    focus = items.len();
                }
                items.push(Item {
                    normal,
                    highlight,
                    preview,
                    value: b.value,
                    call: b.call,
                });
            }
            ensure!(!items.is_empty(), "e0 group has no enabled button");
            Ok(Panel {
                group,
                dest,
                background,
                preview,
                items,
                cancel: data.cancel,
                focus,
                pointer: None,
            })
        })?);
        Ok(())
    }
    pub(super) fn enable_button(&mut self, r: &Record) -> Result<()> {
        let [group, number] = r.numbers()?;
        ensure!(
            (1..=512).contains(&number)
                && self.config.panels.get(usize::try_from(group)?).is_some(),
            "unknown button"
        );
        self.enabled.entry(group).or_default().insert(number);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn legacy_group() -> Vec<u8> {
        [
            -1i32, 1, 5, 1, 1, 1, 0, 2, // Preview slot, image, point and button count.
            7, 0, 0, 0, 0, 2, 3, 1, 2, 0, 1, 1, 0, 0, // Preview and target, idle, third list.
            31, -1, 0, 0, 0, -1, // Return value and remaining button fields.
            7, 1, 0, 0, 0, 0, 0, 0, // Reused slot with no frames.
            60, -1, 0, 0, 0, -1, // Cancel value and remaining button fields.
            0, 60, -1, -1, 1,
        ]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect()
    }

    #[test]
    fn legacy_preview_does_not_replace_the_hit_target() -> Result<()> {
        let bytes = legacy_group();
        let group = Group::for_profile(&bytes, true)?;
        assert_eq!(group.preview, Some((5, [1, 0])));
        assert_eq!(group.buttons[0].value, 31);
        assert_eq!(
            group.faces(0, true)?,
            Some(Faces {
                normal: [1, 0],
                highlight: Some([2, 0]),
                preview: Some([3, 1]),
            })
        );
        assert_eq!(group.faces(1, true)?, None);
        assert_eq!(group.cancel, 60);
        Ok(())
    }

    #[test]
    fn legacy_layout_requires_an_explicit_profile_and_complete_fields() -> Result<()> {
        let mut bytes = legacy_group();
        assert!(Group::parse(&bytes).is_err());
        for end in 0..bytes.len() {
            assert!(Group::for_profile(&bytes[..end], true).is_err());
        }
        // An empty button with a different value is not a cancel record.
        let end = bytes.len();
        bytes[end - 16..end - 12].copy_from_slice(&61i32.to_le_bytes());
        assert!(Group::for_profile(&bytes, true)?.faces(1, true).is_err());
        bytes.extend(0i32.to_le_bytes());
        assert!(Group::for_profile(&bytes, true).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires CYBERWORKS_2005_GAME containing Arc01.dat and Arc04.dat"]
    fn installed_2005_panels() -> Result<()> {
        use crysirror_core::service::{AssetReader, MemoryAssetReader};
        use crysirror_resource::{DecodeContext, DependencyResolver, read_all};
        struct Data(Arc<dyn AssetReader>);
        impl DependencyResolver for Data {
            fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
                ensure!(path == "Arc04.dat", "unexpected 2005 panel volume");
                Ok(self.0.clone())
            }
        }

        let dir = std::path::PathBuf::from(
            std::env::var_os("CYBERWORKS_2005_GAME").context("CYBERWORKS_2005_GAME")?,
        );
        let read = |name: &str| -> Result<Arc<dyn AssetReader>> {
            let path = dir.join(name);
            ensure!(path.metadata()?.len() <= 32 << 20, "test volume size");
            Ok(Arc::new(MemoryAssetReader(Arc::from(std::fs::read(path)?))))
        };
        let mut cx = DecodeContext::new(ClientId(1));
        cx.source_name = Some("Arc01.dat".into());
        cx.parameters
            .insert("cyberworks/dat".into(), json!({"data_files":["Arc04.dat"]}));
        cx.resolver = Some(Arc::new(Data(read("Arc04.dat")?)));
        let archive = crysirror_formats_arc::legacy_archive("cyberworks/dat")
            .context("missing Cyberworks reader")?
            .open(read("Arc01.dat")?, &cx)?;
        let mut counts = Vec::new();
        let (mut previews, mut cancels) = (0, 0);
        for entry in archive
            .entries()
            .iter()
            .filter(|e| e.metadata["native_type"] == "e0")
        {
            let bytes = read_all(archive.open(entry.id, &cx)?.as_ref(), 1 << 20)?;
            let group = Group::for_profile(&bytes, true)?;
            counts.push(group.buttons.len());
            for index in 0..group.buttons.len() {
                match group.faces(index, true)? {
                    Some(plan) if plan.preview.is_some() => previews += 1,
                    None => cancels += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(counts, [3, 4, 4, 21, 21, 21, 21, 21, 3, 31, 23]);
        assert_eq!((previews, cancels), (33, 7));
        Ok(())
    }

    #[test]
    fn image_buttons_keep_id_call_and_cancel_distinct() -> Result<()> {
        let data = [
            -1i32, 0, 0, 0, 1, 4, 1, 2, 3, 4, 1, 1, 0, 1, 2, 0, 0, 0, 87, 15, 0, 0, 1, -1, 0, -1,
            0, 0, 0, 0, 0, 3, -1, -1, 1,
        ];
        let bytes = data
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>();
        let g = Group::parse(&bytes)?;
        let b = &g.buttons[0];
        assert_eq!((b.value, b.call, b.selected, g.cancel), (87, 15, true, 3));
        assert_eq!(b.frames[1], [[2, 0]]);
        for i in 0..bytes.len() {
            assert!(Group::parse(&bytes[..i]).is_err());
        }
        let f = Face {
            path: String::new(),
            point: [45, 7, 0],
            size: [6, 9],
        };
        assert!(f.contains(45, 7) && f.contains(50, 15));
        assert!(!f.contains(51, 15) && !f.contains(45, 16));
        Ok(())
    }
}
