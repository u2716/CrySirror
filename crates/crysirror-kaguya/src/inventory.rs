// SPDX-License-Identifier: MPL-2.0
//! Adv05 command 60 (4138D0). The scene, item and scoring tables are
//! read-only data in the identified image. No executable code is loaded.
use super::*;
use crysirror_core::image_processing::{ImageInput, ImageJob, ImageProcessState};

struct Item {
    kind: i32,
    cost: i32,
    score: i32,
    stat: i32,
    pictures: [String; 6],
}
pub(super) struct Catalog {
    data: Vec<u8>,
    items: Vec<Item>,
    classes: Vec<String>,
}
fn pointer(data: &[u8], at: usize) -> Result<Option<usize>> {
    let v = long(data, at)?;
    // The image also uses the zero-initialized WindowName as an empty string.
    if v == 0 || v == 0x439540 {
        return Ok(None);
    }
    ensure!((0x400000..0x439000).contains(&v), "Adv05 data pointer");
    Ok(Some((v - 0x400000) as usize))
}
fn name(data: &[u8], at: usize) -> Result<String> {
    let Some(offset) = pointer(data, at)? else {
        return Ok(String::new());
    };
    let b = data.get(offset..).context("item string")?;
    let n = b
        .iter()
        .take(128)
        .position(|v| *v == 0)
        .context("unterminated item")?;
    script::sjis(&b[..n])
}
impl Catalog {
    pub(super) fn parse(data: &[u8]) -> Result<Self> {
        ensure!(data.len() == 253952, "unknown item catalog");
        let mut items = vec![];
        for i in 0..158 {
            let at = 0x2f2d8 + 48 * i;
            let mut pictures: [String; 6] = Default::default();
            for (n, s) in pictures.iter_mut().enumerate() {
                *s = name(data, at + 24 + 4 * n)?;
            }
            items.push(Item {
                kind: long(data, at)?,
                cost: long(data, at + 12)?,
                score: long(data, at + 16)?,
                stat: long(data, at + 20)?,
                pictures,
            })
        }
        let classes = (0..12)
            .map(|i| name(data, 0x311d0 + 4 * i))
            .collect::<Result<_>>()?;
        Ok(Self {
            data: data.to_vec(),
            items,
            classes,
        })
    }
    // Adv05 4073C0 has 14 mappings, each with three inventory and
    // three board variants. Only the board form is changed by a tool.
    fn variant(&self, item: usize, from: usize, to: usize) -> Result<Option<usize>> {
        let key = &self.items[item].pictures[if from >= 3 { 3 } else { 0 }];
        for i in 0..14 {
            let at = 0x31078 + 24 * i;
            if name(&self.data, at + 4 * from)? == *key {
                return Ok(self.find(&name(&self.data, at + 4 * to)?, if to >= 3 { 3 } else { 0 }));
            }
        }
        Ok(None)
    }
    fn find(&self, s: &str, kind: usize) -> Option<usize> {
        self.items.iter().position(|v| v.pictures[kind] == s)
    }
    // 406E60 selects a pair of 15-object pages for each scenario.
    fn board(&self, settings: [i32; 5], page: usize) -> Result<Vec<Node>> {
        let group = match settings[0] {
            0 if page < 8 => {
                if page < 4 {
                    0
                } else {
                    2
                }
            }
            4 if page < 4 => {
                if page < 2 {
                    0
                } else {
                    2
                }
            }
            1 if page < 4 => 1,
            2 if page < 4 => 3,
            3 if page < 4 => 4,
            5 | 9 if page < 2 => 1,
            6 if page < 2 => 3,
            7 if page < 2 => 4,
            8 if page < 2 => 0,
            _ => return Ok(vec![]),
        };
        let variation = usize::try_from(settings[1 + page / 2])?;
        ensure!(variation < 19, "object page variation");
        let layout = pointer(&self.data, 0x34e40 + 32 * settings[0] as usize + 4 * page)?;
        let list = pointer(
            &self.data,
            0x3335c + 4 * (38 * group + 2 * variation + page % 2),
        )?;
        let (Some(base), Some(list)) = (layout, list) else {
            return Ok(vec![]);
        };
        let mut nodes = vec![];
        for i in 0..15 {
            let at = base + 12 * i;
            if pointer(&self.data, at + 8)?.is_none() {
                continue;
            }
            let key = name(&self.data, list + 4 * i)?;
            if key.is_empty() {
                continue;
            }
            if let Some(item) = self.find(&key, 3) {
                nodes.push(Node {
                    item,
                    layer: 100 + i as i32,
                    pos: [long(&self.data, at)?, long(&self.data, at + 4)?],
                    removed: false,
                });
            }
        }
        Ok(nodes)
    }
    fn update(&self, results: &mut [i32], index: usize, action: u8, page: usize) -> Result<()> {
        let key = &self.items[index].pictures[3];
        let range = if action < 2 {
            0x31208..0x31d08
        } else {
            0x31d08..0x31f70
        };
        for at in range.step_by(44) {
            if name(&self.data, at)? != *key {
                continue;
            }
            if action == 1 && key == "m134.vrm" {
                if page == 1 {
                    results[4] = 1
                } else if page == 8 {
                    results[20] = 1
                }
                results[30] = 0;
                break;
            }
            for j in 0..5 {
                let n = long(&self.data, at + 4 + 4 * j)?;
                if n < 0 {
                    continue;
                }
                let value = long(&self.data, at + 24 + 4 * j)?;
                *results.get_mut(n as usize).context("object result index")? = match action {
                    0 => {
                        if value < 2 {
                            value
                        } else {
                            0
                        }
                    }
                    1 => {
                        if value < 2 {
                            value ^ 1
                        } else {
                            value - 1
                        }
                    }
                    _ => i32::from(action - 1),
                }
            }
            break;
        }
        Ok(())
    }
}
struct Node {
    item: usize,
    layer: i32,
    pos: [i32; 2],
    removed: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Board(usize),
    Bag(usize),
}
#[derive(Default)]
pub(super) struct Inventory {
    pub catalog: Option<Catalog>,
    binding: [Option<i32>; 27],
    settings: [i32; 5],
    bag: [Option<usize>; 12],
    pages: [Vec<Node>; 8],
    page: usize,
    results: Vec<i32>,
    total: i32,
    hover: Option<Pick>,
    drag: Option<Pick>,
    special: [bool; 2],
    tool: Option<u8>,
    can_return: [bool; 12],
}
pub(super) struct Sprite {
    layer: i32,
    path: String,
    pos: [i32; 2],
    size: [u32; 2],
    own: bool,
}
// 407410 tests the alpha byte after the window bounds. Keep the admitted
// bitmap lease with the object and release it when replacing the plane.
pub(super) struct Sprites {
    prepare: Option<Task<Vec<Sprite>>>,
    remaining: Vec<Sprite>,
    mask: Option<ImageJob>,
}
impl Sprites {
    pub fn poll(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        stage: &mut Stage,
    ) -> Result<bool> {
        if let Some(task) = &mut self.prepare {
            let Some(mut batch) = task.try_take()? else {
                return Ok(false);
            };
            batch.reverse();
            self.remaining = batch;
            self.prepare = None;
        }
        while let Some(s) = self.remaining.last() {
            let layer = s.layer;
            let mut mask = None;
            if s.own && (100..115).contains(&layer) {
                if self.mask.is_none() {
                    let input = ImageInput::Asset {
                        path: s.path.clone(),
                        size: s.size,
                        fingerprint: None,
                    };
                    self.mask = Some(
                        h.image_metadata(id)?
                            .begin_process(input, b"[]".as_slice().into())?,
                    );
                }
                match self.mask.as_mut().context("object coverage")?.poll()? {
                    ImageProcessState::Pending => return Ok(false),
                    ImageProcessState::Failed(e) => bail!("object coverage: {e}"),
                    ImageProcessState::Ready(bitmap) => {
                        ensure!(
                            bitmap.client() == id && bitmap.size() == s.size,
                            "invalid object coverage"
                        );
                        mask = Some(bitmap.rgba());
                        self.mask = None;
                    }
                }
            }
            self.remaining
                .pop()
                .context("missing object")?
                .place(stage)?;
            if let Some(bytes) = mask {
                stage.hit_pixels(layer, bytes)?;
            }
        }
        Ok(true)
    }
}
impl Sprite {
    fn new(layer: i32, file: &str, pos: [i32; 2], own: bool) -> Result<Self> {
        ensure!(
            !file.is_empty() && !file.contains(['/', '\\', ':']),
            "invalid object asset"
        );
        Ok(Self {
            layer,
            path: format!("__kaguya/vrm/{file}"),
            pos,
            size: [0; 2],
            own,
        })
    }
    pub(super) fn place(self, stage: &mut Stage) -> Result<()> {
        let [w, h] = self.size.map(|n| n as i32);
        let [x, y] = if self.own {
            stage.create(self.layer, w, h)?;
            stage.shift(self.layer, self.pos)?;
            stage.visible(self.layer, true)?;
            [0, 0]
        } else {
            self.pos
        };
        stage.put(
            self.layer,
            [x, y, w, h],
            json!({"kind":"image","asset":self.path}),
            true,
        )
    }
}
fn bag_pos(i: usize, small: bool) -> [i32; 2] {
    let [x, y] = if small { [8, 11] } else { [156, 285] };
    [x + 105 * (i / 4) as i32, y + 26 * (i % 4) as i32]
}
impl Inventory {
    fn refresh(&mut self, vars: &Vars, names: &[String]) -> Result<()> {
        self.special = [false; 2];
        self.can_return.fill(false);
        for i in 0..12 {
            self.bag[i] = None;
            let Some(id) = self.binding[i] else { continue };
            let n = vars.get(id);
            if n == -1 {
                continue;
            }
            let key = names.get(usize::try_from(n)?).context("object filename")?;
            let cat = self
                .catalog
                .as_ref()
                .context("missing Adv05 object tables")?;
            self.bag[i] = cat.find(key, 0);
            self.special[0] |= key == "l65.vrm";
            self.special[1] |= matches!(key.as_str(), "l30.vrm" | "l30m.vrm" | "l30mm.vrm");
        }
        Ok(())
    }
    fn clear(&mut self, v: &mut Vars) {
        self.bag.fill(None);
        self.can_return.fill(false);
        for id in self.binding[..12].iter().flatten() {
            v.set(*id, -1)
        }
    }
    fn settle(&mut self, v: &mut Vars) -> Result<()> {
        for &n in self.bag.iter().flatten() {
            let item = &self
                .catalog
                .as_ref()
                .context("missing object catalog")?
                .items[n];
            if item.stat >= 0 {
                ensure!(item.stat < 5, "invalid item stat");
                let id = self.binding[18 + item.stat as usize].context("unbound item stat")?;
                v.set(id, v.get(id).saturating_add(item.score).min(50));
            }
        }
        self.clear(v);
        Ok(())
    }
    fn init(&mut self, v: &Vars) -> Result<()> {
        self.total = 0;
        self.results = vec![0; 49];
        self.tool = None;
        self.page = 0;
        self.drag = None;
        self.hover = None;
        let cat = self.catalog.as_ref().context("Adv05 item layout needed")?;
        let mut held = vec![];
        for &i in self.bag.iter().flatten() {
            let kind = cat.items[i].kind;
            held.push(if kind > 0 {
                cat.variant(i, kind as usize, 3)?.unwrap_or(i)
            } else {
                i
            });
        }
        for (i, nodes) in self.pages.iter_mut().enumerate() {
            *nodes = cat.board(self.settings, i)?;
            for n in nodes {
                let key = &cat.items[n.item].pictures[3];
                n.removed = held.contains(&n.item)
                    || (0..4).any(|j| {
                        self.binding[23 + j].is_some_and(|id| v.get(id) != 0)
                            && key == &format!("m{}.vrm", 67 + j)
                    })
            }
        }
        Ok(())
    }
    fn sprites(&self, dst: i32, small: bool, enabled: bool) -> Result<Vec<Sprite>> {
        let mut out = vec![];
        for (i, n) in self.bag.iter().enumerate() {
            let Some(n) = *n else {
                if small { break } else { continue }
            };
            let cat = self.catalog.as_ref().context("item table")?;
            let item = &cat.items[n];
            let tool = matches!(item.pictures[0].as_str(), "l71.vrm" | "l72.vrm");
            let active = if tool {
                self.pages[self.page]
                    .iter()
                    .any(|n| !n.removed && cat.items[n.item].kind < 0)
            } else {
                self.can_return[i] || cat.classes.contains(&item.pictures[0])
            };
            let mode = usize::from(enabled && !active);
            out.push(Sprite::new(
                dst,
                &item.pictures[mode],
                bag_pos(i, small),
                false,
            )?);
        }
        Ok(out)
    }
    fn pick(&self, stage: &Stage, x: i32, y: i32) -> Option<Pick> {
        for (i, n) in self.pages[self.page].iter().enumerate() {
            if !n.removed && stage.over(n.layer, x, y) {
                return Some(Pick::Board(i));
            }
        }
        for (i, item) in self.bag.iter().enumerate() {
            let [a, b] = bag_pos(i, false);
            if item.is_some() && (a..a + 103).contains(&x) && (b..b + 23).contains(&y) {
                return Some(Pick::Bag(i));
            }
        }
        None
    }
    fn move_item(&mut self, n: usize, acquire: bool, slot: usize) -> Result<()> {
        let cat = self.catalog.as_ref().context("object catalog")?;
        let index = self.pages[self.page][n].item;
        let item = &cat.items[index];
        let mut cost = item.cost;
        match item.pictures[0].as_str() {
            "l65.vrm" => cost = if self.special[0] { -10 } else { 50 },
            "l30.vrm" | "l30m.vrm" | "l30mm.vrm" if self.special[1] => cost = -cost,
            _ => {}
        }
        cat.update(&mut self.results, index, u8::from(!acquire), self.page)?;
        self.total = self
            .total
            .saturating_add(if acquire { cost } else { -cost })
            .max(0);
        self.pages[self.page][n].removed = acquire;
        self.bag[slot] = acquire.then_some(index);
        self.can_return[slot] = acquire;
        Ok(())
    }
    fn release(&mut self, x: i32, y: i32, stage: &mut Stage) -> Result<Vec<Sprite>> {
        let mut out = vec![];
        stage.remove(115);
        let Some(drag) = self.drag.take() else {
            return Ok(out);
        };
        match drag {
            Pick::Board(n) => {
                let node = &self.pages[self.page][n];
                let layer = node.layer;
                stage.shift(layer, node.pos)?;
                if (148..477).contains(&x)
                    && (274..397).contains(&y)
                    && let Some(slot) = self.bag.iter().position(Option::is_none)
                {
                    self.move_item(n, true, slot)?;
                    stage.visible(layer, false)?;
                }
            }
            Pick::Bag(i) => {
                if (122..463).contains(&x)
                    && (0..269).contains(&y)
                    && let Some(n) = self.pages[self.page]
                        .iter()
                        .position(|n| n.removed && Some(n.item) == self.bag[i])
                {
                    self.move_item(n, false, i)?;
                    stage.visible(self.pages[self.page][n].layer, true)?;
                }
            }
        }
        self.hover = None;
        for i in 0..12 {
            let [x, y] = bag_pos(i, false);
            stage.erase(1, [x, y, 103, 23])?
        }
        out.extend(self.sprites(1, false, true)?);
        Ok(out)
    }
}
impl Player {
    pub(super) fn objects(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        cmd: u8,
        sub: u8,
        arg: i32,
    ) -> Result<()> {
        let inv = &mut self.inventory;
        let vars = &mut self.vars;
        let stage = &mut self.stage;
        let mut sprites = vec![];
        let (x, y) = (input.pointer_x, input.pointer_y);
        match cmd {
            0 => match sub {
                12..=16 => inv.settings[sub as usize - 12] = vars.get(arg),
                17 => vars.set(arg, inv.total),
                0..=11 | 18..=26 => inv.binding[sub as usize] = Some(arg),
                _ => {} // 4138D0 ignores larger fields
            },
            1 | 7 | 9 => {
                inv.refresh(vars, &self.tables.as_ref().context("filename table")?.names)?;
                if cmd == 1 {
                    inv.init(vars)?
                }
                if cmd == 9 {
                    inv.settle(vars)?
                }
            }
            2 => {
                let page = usize::try_from(vars.get(arg))?;
                ensure!(page < 8, "object page");
                inv.page = page;
                inv.hover = None;
                inv.drag = None;
                for i in 100..=116 {
                    stage.remove(i)
                }
                for n in inv.pages[page].iter().rev().filter(|n| !n.removed) {
                    let item = &inv.catalog.as_ref().context("item table")?.items[n.item];
                    sprites.push(Sprite::new(n.layer, &item.pictures[3], n.pos, true)?)
                }
            }
            3 | 255 => {
                for i in 100..=116 {
                    stage.remove(i)
                }
                inv.hover = None;
                inv.drag = None;
                inv.tool = None;
                if cmd == 255 {
                    inv.pages = Default::default()
                }
            }
            4 => {
                let pick = inv.pick(stage, x, y);
                let clicked = input.buttons_pressed & buttons::MOUSE_LEFT != 0;
                if inv.hover != pick {
                    stage.remove(115);
                    inv.hover = pick;
                    if let Some(p) = pick {
                        let cat = inv.catalog.as_ref().context("item table")?;
                        let (idx, k, pos) = match p {
                            Pick::Bag(i) => (inv.bag[i].context("bag slot")?, 2, bag_pos(i, false)),
                            Pick::Board(i) => {
                                let n = &inv.pages[inv.page][i];
                                (n.item, 4, n.pos)
                            }
                        };
                        sprites.push(Sprite::new(115, &cat.items[idx].pictures[k], pos, true)?);
                    }
                }
                if clicked {
                    inv.drag = pick;
                    if let Some(Pick::Bag(i)) = pick {
                        let cat = inv.catalog.as_ref().context("item table")?;
                        let key = &cat.items[inv.bag[i].context("bag slot")?].pictures[0];
                        inv.tool = match key.as_str() {
                            "l71.vrm" => Some(1),
                            "l72.vrm" => Some(2),
                            _ => None,
                        };
                        if let Some(tool) = inv.tool {
                            inv.drag = None;
                            sprites.clear();
                            sprites.push(Sprite::new(
                                115,
                                &name(&cat.data, 0x311c8 + 4 * usize::from(tool - 1))?,
                                bag_pos(i, false),
                                true,
                            )?);
                        } else if !inv.can_return[i] && !cat.classes.contains(key) {
                            inv.drag = None;
                        }
                    }
                }
                vars.set(
                    arg,
                    i32::from(clicked && (inv.drag.is_some() || inv.tool.is_some())),
                );
            }
            5 => {
                let released = self.previous.buttons_down & buttons::MOUSE_LEFT != 0
                    && input.buttons_down & buttons::MOUSE_LEFT == 0;
                let cancelled =
                    input.buttons_pressed & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0;
                if let Some(tool) = inv.tool {
                    // 406070 tool mode ends on cancel, a click applies
                    // the selected transformation to an eligible object.
                    if cancelled {
                        inv.tool = None;
                        inv.hover = None;
                        stage.remove(115);
                    } else if input.buttons_pressed & buttons::MOUSE_LEFT != 0
                        && let Some(Pick::Board(n)) = inv.pick(stage, x, y)
                    {
                        let cat = inv.catalog.as_ref().context("tool catalog")?;
                        let node = &mut inv.pages[inv.page][n];
                        if cat.items[node.item].kind < 0
                            && let Some(next) = cat.variant(node.item, 3, 3 + usize::from(tool))?
                        {
                            cat.update(&mut inv.results, node.item, tool + 1, inv.page)?;
                            node.item = next;
                            sprites.push(Sprite::new(
                                node.layer,
                                &cat.items[next].pictures[3],
                                node.pos,
                                true,
                            )?);
                        }
                    }
                    vars.set(arg, i32::from(cancelled));
                } else {
                    if released || cancelled {
                        sprites = inv.release(if cancelled { -1 } else { x }, y, stage)?;
                    } else if inv.drag.is_some() && stage.has_plane(115) {
                        stage.shift(115, [x, y])?
                    }
                    vars.set(arg, i32::from(released || cancelled));
                }
            }
            6 => sprites = inv.sprites(1, false, sub == 1)?,
            8 => sprites = inv.sprites(arg, true, false)?,
            10 => vars.set(
                arg,
                *inv.results
                    .get(sub as usize)
                    .context("object result index")?,
            ),
            11 => inv.clear(vars),
            _ => bail!("invalid object command {cmd}"),
        }
        if !sprites.is_empty() {
            let images = h.image_metadata(self.id)?;
            let task = self.pool.spawn(move |cancel| {
                for s in &mut sprites {
                    cancel.check()?;
                    s.size = images.size(&s.path).with_context(|| s.path.clone())?
                }
                Ok(sprites)
            })?;
            self.wait = Wait::Objects(Sprites {
                prepare: Some(task),
                remaining: vec![],
                mask: None,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(data: &mut [u8], i: usize, v: i32) {
        data[i..i + 4].copy_from_slice(&v.to_le_bytes())
    }
    fn fixture() -> Catalog {
        let mut d = vec![0; 253952];
        d[0x3400..0x3405].copy_from_slice(b"a.vrm");
        d[0x3410..0x3415].copy_from_slice(b"b.vrm");
        put(&mut d, 0x2f2f0, 0x403400);
        put(&mut d, 0x2f2fc, 0x403410);
        put(&mut d, 0x2f2f4, 0x403400);
        put(&mut d, 0x2f2e4, 11);
        put(&mut d, 0x2f2e8, 9);
        put(&mut d, 0x31208, 0x403410);
        put(&mut d, 0x3120c, 3);
        put(&mut d, 0x31220, 1);
        put(&mut d, 0x3335c, 0x403500);
        put(&mut d, 0x3500, 0x403410);
        put(&mut d, 0x34e40, 0x403600);
        put(&mut d, 0x3608, 0x403410);
        put(&mut d, 0x3600, 13);
        put(&mut d, 0x3604, 22);
        put(&mut d, 0x2f2fc + 48, 0x439540);
        Catalog::parse(&d).unwrap()
    }
    #[test]
    fn collecting_and_returning_change_native_results_and_total() {
        let mut inv = Inventory {
            catalog: Some(fixture()),
            ..Default::default()
        };
        inv.init(&Vars::default()).unwrap();
        let mut stage = Stage::default();
        stage.create(100, 20, 20).unwrap();
        stage.create(1, 640, 480).unwrap();
        stage.shift(100, [13, 22]).unwrap();
        stage.visible(100, true).unwrap();
        inv.drag = inv.pick(&stage, 20, 29);
        let s = inv.release(200, 300, &mut stage).unwrap();
        assert_eq!(s[0].pos, [156, 285]);
        assert_eq!((inv.total, inv.results[3], inv.bag[0]), (11, 1, Some(0)));
        inv.drag = inv.pick(&stage, 200, 300);
        inv.release(150, 120, &mut stage).unwrap();
        assert_eq!((inv.total, inv.results[3], inv.bag[0]), (0, 0, None));
        assert!(stage.over(100, 20, 29));
    }
    #[test]
    fn score_uses_bound_variables_and_caps_at_fifty() {
        let mut inv = Inventory {
            catalog: Some(fixture()),
            ..Default::default()
        };
        inv.binding[1] = Some(13);
        inv.binding[18] = Some(64);
        let mut v = Vars::default();
        v.set(64, 46);
        inv.refresh(&v, &["a.vrm".into()]).unwrap();
        inv.settle(&mut v).unwrap();
        assert_eq!(v.get(64), 50);
        assert_eq!(v.get(13), -1);
    }
}
