// SPDX-License-Identifier: MPL-2.0
use super::*;

#[derive(Default)]
pub struct Display {
    shown: BTreeMap<u32, Value>,
    // The handle owns the pending size query. Poll the same one across ticks.
    pub images: Option<Arc<dyn crysirror_core::service::ImageMetadata>>,
    pub transition: Option<Fade>,
    pub mincho: Option<String>,
    pub gothic: Option<String>,
}
impl Display {
    pub fn init(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let library = h.font_library(id)?;
        for name in [
            "ＭＳ 明朝",
            "MS Mincho",
            "Hiragino Mincho ProN",
            "Noto Serif CJK JP",
            "mincho",
        ] {
            if let Some(alias) = library.resolve_alias(name)? {
                self.mincho = Some(alias);
                break;
            }
        }
        for name in [
            "ＭＳ ゴシック",
            "MS Gothic",
            "Hiragino Sans",
            "Noto Sans CJK JP",
            "gothic",
        ] {
            if let Some(alias) = library.resolve_alias(name)? {
                self.gothic = Some(alias);
                break;
            }
        }
        Ok(())
    }
    pub fn face(&self, font: Font) -> &str {
        (if font.serif {
            &self.mincho
        } else {
            &self.gothic
        })
        .as_deref()
        .unwrap_or("default")
    }
    pub fn push(&self, h: &dyn HostServices, s: &mut State, b: &Book, ch: char) -> Result<bool> {
        let size = s.font.size as f32;
        let width = h.font_metrics(self.face(s.font), size, ch)?.advance;
        let [left, top, right, bottom] = s.bounds();
        if s.x + width > right as f32 && s.x > left as f32 {
            s.line(b)
        }
        let line = if b.version == 9 { size } else { size * 1.25 };
        if s.y + line > bottom as f32
            || (b.version == 9 && s.y > top as f32 && s.y + line == bottom as f32)
        {
            ensure!(s.y > top as f32, "font too large for reading window");
            s.mode = Mode::Page;
            return Ok(false);
        }
        if let Some(run) = s.runs.last_mut().filter(|r| r.font == s.font && r.y == s.y) {
            run.text.push(ch)
        } else {
            ensure!(s.runs.len() < 512, "text run limit");
            s.runs.push(state::Run {
                text: ch.to_string(),
                font: s.font,
                x: s.x,
                y: s.y,
            })
        }
        s.x += width;
        s.height = s.height.max(size);
        Ok(true)
    }
    pub fn publish(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        b: &Book,
        s: &State,
        menu: Option<usize>,
        saved: bool,
    ) -> Result<()> {
        let mut next = BTreeMap::new();
        let mut put = |i: u32, rect: [i32; 4], paint: Value| {
            next.insert(i, json!({"id":i,"order":[i,0],"rect":rect,"paint":paint}));
        };
        let canvas = [0, 0, 640, 480];
        put(1, canvas, json!({"kind":"solid","color":[0,0,0,255]}));
        if !s.bg.is_empty() {
            put(2, canvas, json!({"kind":"image","asset":b.path(&s.bg)}))
        }
        for (i, c) in s.fills.iter().enumerate() {
            put(3 + i as u32, canvas, json!({"kind":"solid","color":c}))
        }
        for (i, c) in s.sprites.iter().enumerate() {
            put(
                100 + i as u32,
                c.rect,
                json!({"kind":"image","asset":b.path(&c.file)}),
            )
        }
        let panel =
            |p: &state::Panel| json!({"kind":"image","asset":b.path(&b.windows[&p.name].file)});
        if let Some(p) = &s.window
            && let Some(rect) = p.image
        {
            put(180, rect, panel(p))
        }
        let white = [255u8; 4];
        let label = |f: &str, size: u32, color: [u8; 4], text: &str| json!({"kind":"text","font":f,"size":size,"color":color,"text":text});
        for (i, r) in s.runs.iter().enumerate() {
            let key = 200 + 2 * i as u32;
            let face = self.face(r.font);
            let (x, y) = (r.x.round() as i32, r.y.round() as i32);
            put(
                key,
                [x + 1, y + 1, 640, 480],
                label(face, r.font.size, [0, 0, 0, 232], &r.text),
            );
            put(
                key + 1,
                [x, y, 640, 480],
                label(face, r.font.size, r.font.color, &r.text),
            );
        }
        if matches!(s.mode, Mode::Click | Mode::Page | Mode::End) {
            put(
                1300,
                [s.bounds()[2] + 4, s.bounds()[3] - 17, 40, 36],
                label("default", 18, b.highlight, "▼"),
            );
        }
        let choices = options(b, s, menu, saved);
        let focus = menu.unwrap_or(s.focus);
        if !choices.is_empty() {
            let n = choices.len();
            let rows = if menu.is_none() {
                s.choice_rows(b)
            } else {
                None
            };
            if rows.is_some() {
                if let Some(p) = &s.link_window
                    && let Some(rect) = p.image
                {
                    put(1400, rect, panel(p))
                }
            } else {
                let [x, y, w, _] = row(None, n, 0);
                put(
                    1400,
                    [x - 4, y - 4, w + 8, n as i32 * 36 + 8],
                    json!({"kind":"solid","color":[0,0,0,175]}),
                );
            }
            for (i, caption) in choices.iter().enumerate() {
                let numbered;
                let caption =
                    if menu.is_none() && s.mode == Mode::Choice && matches!(b.numbering, 1 | 2) {
                        numbered = if b.numbering == 1 {
                            format!("{}. {caption}", i + 1)
                        } else {
                            format!("{}. {caption}", (b'A' + i as u8) as char)
                        };
                        numbered.as_str()
                    } else {
                        *caption
                    };
                let [x, y, w, _] = row(rows, n, i);
                let selected = i == focus;
                let key = 1401 + 2 * i as u32;
                if let Some(rows) = rows {
                    put(
                        key + 1,
                        [x + 8, y, (w - 8).max(1), rows.step],
                        label(
                            self.face(s.font),
                            s.font.size,
                            if selected { b.highlight } else { s.font.color },
                            caption,
                        ),
                    );
                    continue;
                }
                if selected {
                    put(
                        key,
                        [x, y, w, 36],
                        json!({"kind":"solid","color":[38,68,95,215]}),
                    )
                }
                let extent = h
                    .text_measurement(id)?
                    .measure_simple("default", 20., caption)?
                    .advance
                    .max(1.);
                let size = ((w - 18) as f32 * 20. / extent).clamp(10., 20.) as u32;
                let width = h
                    .text_measurement(id)?
                    .measure_simple("default", size as f32, caption)?
                    .advance;
                put(
                    key + 1,
                    [x + ((w - width as i32) / 2).max(0), y + 4, w, 32],
                    label(
                        "default",
                        size,
                        if selected { b.highlight } else { white },
                        caption,
                    ),
                );
            }
        }
        let mut ops = vec![];
        if let Some(fade) = self.transition.take().filter(|f| f.ms > 0) {
            ops.push(json!({"op":"transition","transition":{"duration_ms":fade.ms,"effect":effect(&fade,b)}}));
        }
        for (key, v) in &next {
            if self.shown.get(key) != Some(v) {
                ops.push(json!({"op":"put","layer":v}))
            }
        }
        for i in self.shown.keys() {
            if !next.contains_key(i) {
                ops.push(json!({"op":"remove","id":i}))
            }
        }
        if !ops.is_empty() {
            h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?
        }
        self.shown = next;
        Ok(())
    }
}
pub fn options<'a>(b: &'a Book, s: &State, menu: Option<usize>, saved: bool) -> Vec<&'a str> {
    if menu.is_some() {
        let mut v = vec!["戻る", "しおりをはさむ"];
        if saved {
            v.push("しおりから読む")
        }
        v.push("タイトルへ");
        v
    } else if s.mode == Mode::Title {
        let mut v = vec!["はじめから読む"];
        if saved {
            v.push("しおりから読む")
        }
        v.push("本を閉じる");
        v
    } else if s.mode == Mode::Choice {
        s.links(b).iter().map(|l| l.caption.as_str()).collect()
    } else {
        vec![]
    }
}
#[derive(Clone, Copy)]
pub struct Rows {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub step: i32,
}
pub fn row(rows: Option<Rows>, count: usize, i: usize) -> [i32; 4] {
    if let Some(r) = rows {
        return [r.x, r.y + i as i32 * r.step, r.width, r.step];
    }
    let rect = if count <= 4 {
        (164, 312, 312)
    } else {
        (34, 228, 572)
    };
    [
        rect.0,
        rect.1 - count as i32 * 18 + i as i32 * 36,
        rect.2,
        36,
    ]
}
// Pattern families are approximations using the shared mask renderer.
fn effect(f: &Fade, b: &Book) -> Value {
    if let Some(mask) = f.mask() {
        // R.9.3 VA 46EF14 weights each packed component. R.9.62
        // VA 472820 uses the first byte of each BGR pixel for all three.
        return json!({"kind":"percent_rule","asset":b.path(mask),
            "feather":f.variant as i16,"per_channel":b.version<=7});
    }
    let v = f.variant;
    match f.kind.as_str() {
        "BLEND" => json!({"kind":"crossfade"}),
        "SHUTTER" => json!({"kind":"centre_reveal","axes":[v%2==1,v%2==0],"part":v>=3}),
        "R-SUTTER" => json!({"kind":"siglus","code":41,"options":[0,v%2,6]}),
        "BLIND" => {
            json!({"kind":"siglus","code":22,"options":[0,if v%2==1{6}else{1},if v%2==0{6}else{1},v%4]})
        }
        "CAMERA" => json!({"kind":"siglus","code":63}),
        "CROSSLINE" => json!({"kind":"siglus","code":43,"options":[0,3,3]}),
        "WIND" => json!({"kind":"siglus","code":42,"options":[0,v%2,2]}),
        "PUZZLE" => json!({"kind":"siglus","code":40,"options":[0,32,32]}),
        _ => unreachable!("only timed, validated effects are submitted"),
    }
}
