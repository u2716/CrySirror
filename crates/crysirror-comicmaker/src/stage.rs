// SPDX-License-Identifier: MPL-2.0
//! Layers of the third generation: named ones that hold a picture or a text,
//! and dynamic ones over them that can be clicked.
use crate::{
    fonts::{Fonts, Style},
    list::List,
    message::{Form, Show, Way},
    sheet::{Art, Picture, Rect, Sheet},
};
use std::sync::Arc;

pub(crate) const TEXT_LAYER: &str = "テキストレイヤー";
pub(crate) const BACKGROUND: &str = "背景レイヤー";

/// The part of a picture that shows, and where. A side that begins outside
/// keeps the start of the picture, and a size of nothing reaches the end.
pub(crate) fn blit(picture: [i32; 2], rect: Rect, view: [i32; 2], canvas: [i32; 2]) -> (Rect, [i32; 2]) {
    let axis = |i: usize| {
        let mut last = rect[i].saturating_add(rect[i + 2]).saturating_sub(1);
        let at = rect[i].max(0);
        if at >= last || canvas[i] <= last {
            last = canvas[i] - 1;
        }
        (at, (last - at + 1).min(picture[i] - view[i]).max(0))
    };
    let ((x, w), (y, h)) = (axis(0), axis(1));
    ([view[0], view[1], w, h], [x, y])
}

#[derive(Clone, Default)]
pub(crate) struct Layer {
    pub name: String,
    pub visible: bool,
    pub file: String,
    pub at: [i32; 2],
    /// Nothing is as far as the canvas reaches.
    pub size: [i32; 2],
    pub view: [i32; 2],
    pub picture: Option<Arc<Picture>>,
    pub show: Option<Show>,
}

impl Layer {
    pub fn rect(&self) -> Rect {
        [self.at[0], self.at[1], self.size[0], self.size[1]]
    }
    pub fn art(&self, fonts: &mut Fonts, canvas: [i32; 2]) -> Option<Art> {
        if let Some(picture) = &self.picture {
            let (source, at) = blit(picture.size, self.rect(), self.view, canvas);
            return Art::part(picture, source, at);
        }
        let (_, at) = blit(self.size, self.rect(), self.view, canvas);
        let [x, y] = [at[0] - self.view[0], at[1] - self.view[1]];
        self.show.as_ref()?.art(fonts, [x, y], canvas)?.cut([at[0], at[1], self.size[0], self.size[1]])
    }
    pub fn save(&self) -> List {
        let mut own = List::default();
        own.set("Layer.LayerName", &self.name);
        own.flag("Layer.Visible", self.visible);
        own.set("Layer.FileName", &self.file);
        own.set("Layer.Text", self.show.as_ref().map_or("", |show| show.rest()));
        for (name, value) in [
            ("Layer.Pos.Left", self.at[0]),
            ("Layer.Pos.Top", self.at[1]),
            ("Layer.Size.Width", self.size[0]),
            ("Layer.Size.Height", self.size[1]),
            ("Layer.ViewPos.Left", self.view[0]),
            ("Layer.ViewPos.Top", self.view[1]),
        ] {
            own.set(name, value);
        }
        own
    }
    /// Everything but what it shows.
    pub fn load(&mut self, own: &List) {
        self.name = own.text("Layer.LayerName");
        self.visible = own.on("Layer.Visible", false);
        self.file = own.text("Layer.FileName");
        self.at = [own.number("Layer.Pos.Left", 0), own.number("Layer.Pos.Top", 0)];
        self.size = [own.number("Layer.Size.Width", 10), own.number("Layer.Size.Height", 10)];
        self.view = [own.number("Layer.ViewPos.Left", 0), own.number("Layer.ViewPos.Top", 0)];
        (self.picture, self.show) = (None, None);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Area {
    #[default]
    None,
    Opaque,
    All,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Active {
    #[default]
    Disable,
    /// While a command waits for a click.
    Waiting,
    Always,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Jump {
    #[default]
    Move,
    Call,
    /// Comes back to what was waited for.
    Keep,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Anime {
    #[default]
    None,
    Repeat,
    Once,
    Timer,
}

const AREAS: [(&str, Area); 3] = [("None", Area::None), ("Opaque", Area::Opaque), ("All", Area::All)];
const ACTIVES: [(&str, Active); 3] =
    [("Disable", Active::Disable), ("Waiting", Active::Waiting), ("Always", Active::Always)];
const JUMPS: [(&str, Jump); 3] = [("Move", Jump::Move), ("Call", Jump::Call), ("KeepCall", Jump::Keep)];
/// Saves write one of the names in another way than scripts.
const ANIMES: [(&str, Anime); 5] = [
    ("None", Anime::None),
    ("Repert", Anime::Repeat),
    ("Once", Anime::Once),
    ("Timer", Anime::Timer),
    ("Repeat", Anime::Repeat),
];

pub(crate) trait Named: Copy + Default + PartialEq + 'static {
    const NAMES: &'static [(&'static str, Self)];
    fn named(name: &str) -> Self {
        Self::NAMES.iter().find(|(own, _)| *own == name).map(|(_, own)| *own).unwrap_or_default()
    }
    fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, own)| *own == self).map_or("", |(name, _)| name)
    }
}
impl Named for Area {
    const NAMES: &'static [(&'static str, Self)] = &AREAS;
}
impl Named for Active {
    const NAMES: &'static [(&'static str, Self)] = &ACTIVES;
}
impl Named for Jump {
    const NAMES: &'static [(&'static str, Self)] = &JUMPS;
}
impl Named for Anime {
    const NAMES: &'static [(&'static str, Self)] = &ANIMES;
}

#[derive(Clone)]
pub(crate) struct Dynamic {
    pub id: i32,
    pub rect: Rect,
    pub area: Area,
    pub active: Active,
    pub book: String,
    pub page: String,
    pub clears: bool,
    pub hand: bool,
    pub jump: Jump,
    pub file: String,
    /// Columns are the steps of its animation, rows are looks.
    pub count: i32,
    pub divide: i32,
    pub anime: Anime,
    /// Rows for disabled, idle and active.
    pub rows: [i32; 3],
    pub text: String,
    pub font: String,
    pub style: Style,
    /// The mouse is over it.
    pub under: bool,
    pub index: i32,
    pub picture: Option<Arc<Picture>>,
    pub show: Option<Show>,
}

impl Default for Dynamic {
    fn default() -> Self {
        Self {
            id: 0,
            rect: [0; 4],
            area: Area::None,
            active: Active::Disable,
            book: String::new(),
            page: String::new(),
            clears: false,
            hand: true,
            jump: Jump::Move,
            file: String::new(),
            count: 1,
            divide: 1,
            anime: Anime::None,
            rows: [0; 3],
            text: String::new(),
            font: "ＭＳ ゴシック".into(),
            style: Style { points: 16, dpi: 96, ..Style::default() },
            under: false,
            index: 0,
            picture: None,
            show: None,
        }
    }
}

impl Dynamic {
    pub fn set_picture(&mut self, picture: Arc<Picture>) {
        (self.count, self.divide) = (self.count.max(1), self.divide.max(1));
        (self.rect[2], self.rect[3]) = (picture.size[0] / self.count, picture.size[1] / self.divide);
        self.picture = Some(picture);
    }
    /// Lays the text out as wide as it is and takes the height from it.
    pub fn set_text(&mut self, fonts: &mut Fonts) {
        let form = Form {
            font: self.font.clone(),
            style: self.style,
            size: [self.rect[2], i32::MAX / 4],
            way: Way::Cut,
            third: true,
            ..Form::default()
        };
        let mut show = Show::new(&self.text, form, fonts);
        while !show.done() {
            show.press(1);
        }
        self.rect[3] = show.bottom();
        (self.count, self.divide, self.rows) = (1, 2, [0, 0, 1]);
        self.show = Some(show);
    }
    fn row(&self) -> i32 {
        self.rows[if self.under { 2 } else { 1 }]
    }
    pub fn arts(&self, fonts: &mut Fonts, canvas: [i32; 2]) -> Vec<Art> {
        if let Some(picture) = &self.picture {
            let index = if self.index >= self.count { 0 } else { self.index };
            let from = [index * (picture.size[0] / self.count), self.row() * (picture.size[1] / self.divide)];
            let (source, at) = blit(picture.size, self.rect, from, canvas);
            return Art::part(picture, source, at).into_iter().collect();
        }
        let Some(show) = &self.show else { return vec![] };
        let (source, at) = blit([self.rect[2], self.rect[3]], self.rect, [0; 2], canvas);
        let band = [at[0], at[1], source[2], source[3]];
        let mut out = vec![];
        if self.row() == 1 {
            out.push(Art::solid(band, [0, 0, 255], 128));
        }
        out.extend(show.art(fonts, at, canvas).and_then(|art| art.cut(band)));
        out
    }
    fn hit(&self, [x, y]: [i32; 2]) -> bool {
        let [left, top, w, h] = self.rect;
        let inside = (left..left.saturating_add(w)).contains(&x) && (top..top.saturating_add(h)).contains(&y);
        inside
            && match self.area {
                Area::None => false,
                Area::All => true,
                Area::Opaque => match &self.picture {
                    Some(picture) => picture.alpha([x - left, y - top]) > 15,
                    None => self.show.is_some(),
                },
            }
    }
    pub fn save(&self) -> List {
        let mut own = List::default();
        let [r, g, b] = self.style.colour;
        for (name, value) in [
            ("AttrID", self.id),
            ("Area.Left", self.rect[0]),
            ("Area.Top", self.rect[1]),
            ("Area.Width", self.rect[2]),
            ("Area.Height", self.rect[3]),
            ("Clickable.AutoClear", self.clears.into()),
            ("Clickable.Cursor", self.hand.into()),
            ("Image.AnimeCount", self.count),
            ("Image.DivideCount", self.divide),
            ("ImageIndex.Disable", self.rows[0]),
            ("ImageIndex.Enable", self.rows[1]),
            ("ImageIndex.Active", self.rows[2]),
            ("ImageIndex.Click", if self.show.is_some() { 1 } else { 0 }),
            ("Text.FontSize", self.style.points),
            ("Text.FontDPI", self.style.dpi),
            ("AnimeIndex", self.index),
            ("FocusIndex", self.row()),
        ] {
            own.set(&format!("DynamicLayer.{name}"), value);
        }
        let colour = format!("${:08X}", u32::from_le_bytes([r, g, b, 0]));
        for (name, value) in [
            ("ActiveArea", self.area.name()),
            ("ActiveMode", self.active.name()),
            ("Focus.BookName", ""),
            ("Focus.PageName", ""),
            ("Clickable.BookName", &self.book),
            ("Clickable.PageName", &self.page),
            ("Clickable.PageChange", self.jump.name()),
            ("Image.FileName", &self.file),
            ("Image.AnimeType", self.anime.name()),
            ("Text.Text", &self.text),
            ("Text.FontName", &self.font),
            ("Text.FontColor", &colour),
            ("Status", if self.under { "Active" } else { "Idle" }),
        ] {
            own.set(&format!("DynamicLayer.{name}"), value);
        }
        own
    }
    /// Everything but its picture or its layout.
    pub fn load(own: &List) -> Self {
        let number = |name: &str, default| own.number(&format!("DynamicLayer.{name}"), default);
        let text = |name: &str| own.text(&format!("DynamicLayer.{name}"));
        Self {
            id: number("AttrID", 0),
            rect: [number("Area.Left", 0), number("Area.Top", 0), number("Area.Width", 0), number("Area.Height", 0)],
            area: Named::named(&text("ActiveArea")),
            active: Named::named(&text("ActiveMode")),
            book: text("Clickable.BookName"),
            page: text("Clickable.PageName"),
            clears: number("Clickable.AutoClear", 0) != 0,
            hand: number("Clickable.Cursor", 1) != 0,
            jump: Named::named(&text("Clickable.PageChange")),
            file: text("Image.FileName"),
            count: number("Image.AnimeCount", 1),
            divide: number("Image.DivideCount", 1),
            anime: Named::named(&text("Image.AnimeType")),
            rows: [number("ImageIndex.Disable", 0), number("ImageIndex.Enable", 0), number("ImageIndex.Active", 0)],
            text: text("Text.Text"),
            font: match own.get("DynamicLayer.Text.FontName") {
                Some(font) if !font.is_empty() => font.into(),
                _ => Self::default().font,
            },
            style: Style {
                points: number("Text.FontSize", 16),
                dpi: number("Text.FontDPI", 96),
                colour: crate::fonts::colour(&text("Text.FontColor")).unwrap_or_default(),
                ..Style::default()
            },
            index: number("AnimeIndex", 0),
            ..Self::default()
        }
    }
}

/// All dynamic layers, the newest last and on top.
#[derive(Default)]
pub(crate) struct Dynamics(pub Vec<Dynamic>);

impl Dynamics {
    pub fn remove(&mut self, id: i32) -> bool {
        let count = self.0.len();
        self.0.retain(|own| own.id != id);
        self.0.len() != count
    }
    /// Marks the one under the mouse. `waiting` lets those that only a wait
    /// makes active take part. True when something looks different.
    pub fn hover(&mut self, at: [i32; 2], waiting: bool) -> bool {
        let mut changed = false;
        let mut covered = false;
        for own in self.0.iter_mut().rev() {
            let hit = !covered && own.hit(at);
            covered |= hit;
            let under = hit && (waiting || own.active == Active::Always);
            if under && !own.under && own.anime == Anime::Once && own.count > 1 {
                own.index = 1;
            }
            changed |= own.under != under;
            own.under = under;
        }
        changed
    }
    pub fn leave(&mut self) {
        self.0.iter_mut().for_each(|own| own.under = false);
    }
    pub fn under(&self) -> Option<&Dynamic> {
        self.0.iter().rfind(|own| own.under)
    }
    /// Half a second has passed. `left` are the whole seconds of a wait.
    pub fn tick(&mut self, left: i64) -> bool {
        let mut changed = false;
        for own in &mut self.0 {
            let before = own.index;
            match own.anime {
                Anime::Repeat => own.index = (own.index + 1) % own.count.max(1),
                Anime::Once if own.index > 0 => own.index = (own.index + 1) % own.count.max(1),
                Anime::Timer if left <= 0 => {
                    // It goes together with the wait.
                    (own.anime, own.id, own.index) = (Anime::None, 2000, 0);
                }
                Anime::Timer => own.index = (i64::from(own.count) - left).max(0) as i32,
                _ => {}
            }
            changed |= own.index != before;
        }
        changed
    }
    pub fn draw(&self, sheet: &mut Sheet, fonts: &mut Fonts) {
        for own in &self.0 {
            own.arts(fonts, sheet.size).into_iter().for_each(|art| sheet.draw(art));
        }
    }
}

/// Puts a part of a picture on opaque pixels that are a smaller copy of the
/// canvas.
pub(crate) fn paint(out: &mut [u8], size: [i32; 2], canvas: [i32; 2], picture: &Picture, source: Rect, at: [i32; 2]) {
    for y in 0..size[1] {
        for x in 0..size[0] {
            let own = [x * canvas[0] / size[0] - at[0], y * canvas[1] / size[1] - at[1]];
            if own[0] < 0 || own[1] < 0 || own[0] >= source[2] || own[1] >= source[3] {
                continue;
            }
            let from = [own[0] + source[0], own[1] + source[1]];
            let alpha = u32::from(picture.alpha(from));
            if alpha == 0 {
                continue;
            }
            let from = ((from[1] * picture.size[0] + from[0]) * 4) as usize;
            let to = ((y * size[0] + x) * 3) as usize;
            for c in 0..3 {
                let (new, old) = (u32::from(picture.pixels[from + c]), u32::from(out[to + c]));
                out[to + c] = ((new * alpha + old * (255 - alpha)) / 255) as u8;
            }
        }
    }
}

/// A bitmap file with 24 bits a pixel.
pub(crate) fn bitmap(size: [i32; 2], rgb: &[u8]) -> Vec<u8> {
    let [w, h] = size.map(|n| n as usize);
    let row = (w * 3).next_multiple_of(4);
    let mut out = b"BM".to_vec();
    let total = 54 + row * h;
    for n in [total, 0, 54, 40, w, h, 1 | 24 << 16, 0, row * h, 0, 0, 0, 0] {
        out.extend((n as u32).to_le_bytes());
    }
    for line in rgb.chunks_exact(w * 3).rev() {
        line.chunks_exact(3).for_each(|p| out.extend([p[2], p[1], p[0]]));
        out.extend(std::iter::repeat_n(0, row - w * 3));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(size: [i32; 2], alpha: u8) -> Arc<Picture> {
        let pixels = [200, 100, 0, alpha].repeat((size[0] * size[1]) as usize);
        Arc::new(Picture { asset: "p".into(), size, opaque: alpha == 255, pixels: pixels.into(), bin: Default::default() })
    }

    #[test]
    fn a_picture_is_placed_as_the_program_cuts_it() {
        assert_eq!(blit([30, 40], [5, 6, 0, 0], [0; 2], [100, 100]), ([0, 0, 30, 40], [5, 6]));
        assert_eq!(blit([30, 40], [-10, 90, 30, 40], [2, 0], [100, 100]), ([2, 0, 20, 10], [0, 90]));
    }

    #[test]
    fn dynamic_layers_cover_each_other_and_count_down() {
        let mut low = Dynamic { area: Area::All, active: Active::Waiting, anime: Anime::Repeat, count: 2, ..Dynamic::default() };
        low.set_picture(picture([40, 20], 255));
        assert_eq!(low.rect, [0, 0, 20, 20]);
        let mut top = Dynamic { id: 7, area: Area::Opaque, active: Active::Always, anime: Anime::Timer, count: 4, ..Dynamic::default() };
        top.set_picture(picture([40, 10], 16));
        let mut own = Dynamics(vec![low, top]);
        assert!(!own.hover([5, 15], false));
        assert!(own.hover([5, 15], true));
        assert!(own.0[0].under);
        // What covers it takes it away.
        assert!(own.hover([5, 5], true));
        assert_eq!(own.under().map(|own| own.id), Some(7));
        assert!(own.tick(3));
        assert_eq!((own.0[0].index, own.0[1].index), (1, 1));
        assert!(own.tick(0));
        assert_eq!((own.0[0].index, own.0[1].id, own.0[1].anime), (0, 2000, Anime::None));
        assert!(own.remove(2000));
    }

    #[test]
    fn a_dynamic_layer_reads_back() {
        let own = Dynamic {
            id: 3,
            rect: [1, 2, 3, 4],
            area: Area::Opaque,
            active: Active::Always,
            jump: Jump::Keep,
            anime: Anime::Repeat,
            count: 2,
            rows: [0, 1, 2],
            text: "a=b".into(),
            ..Dynamic::default()
        };
        assert_eq!(Dynamic::load(&own.save()).save(), own.save());
    }

    #[test]
    fn small_pictures_are_painted_and_written() {
        let mut out = vec![0; 2 * 2 * 3];
        paint(&mut out, [2, 2], [4, 4], &picture([2, 4], 128), [0, 0, 2, 4], [2, 0]);
        assert_eq!(out[..6], [0, 0, 0, 100, 50, 0]);
        let file = bitmap([2, 2], &out);
        let read = crysirror_image::decode_standard(&file).unwrap();
        assert_eq!((read.width, read.height, &read.rgba[4..8]), (2, 2, &[100, 50, 0, 255][..]));
    }
}
