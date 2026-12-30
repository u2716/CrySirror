// SPDX-License-Identifier: MPL-2.0
//! Script-owned channels, cast field attributes and last displayed geometry.
use super::*;
use movie::Sprite;

#[derive(Serialize, Deserialize, Default, Copy, Clone)]
pub(super) struct Hit {
    bounds: [i32; 4],
    hidden: bool,
    #[serde(default)]
    empty: bool,
}

impl Hit {
    pub(super) fn valid(&self) -> bool {
        self.bounds.iter().all(|x| (-131072..=131072).contains(x))
            && self.bounds[2] > 0
            && self.bounds[3] > 0
    }
}
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Layout {
    pub rect: Option<[i32; 4]>,
    pub border: u8,
    pub margin: u8,
    pub box_shadow: u8,
    pub shadow: u8,
    pub mode: String,
    pub editable: bool,
    pub font: String,
    pub size: Option<u16>,
    pub style: Vec<u8>,
}
pub(super) fn checked_rect(x: i32, y: i32, r: i32, b: i32) -> Result<[i32; 4]> {
    ensure!(
        [x, y, r, b].iter().all(|v| (-32768..=32767).contains(v)) && x <= r && y <= b,
        "invalid Director rectangle"
    );
    Ok([x, y, r - x, b - y])
}
fn bounds([x, y, w, h]: [i32; 4]) -> Value {
    Rect([x, y, x + w, y + h])
}
impl State {
    pub(super) fn named_field(&self, m: &Movie, name: &str) -> Result<Value> {
        for (&id, (key, _)) in &self.dynamic_fields {
            if key.eq_ignore_ascii_case(name) {
                return Ok(Field(id));
            }
        }
        for &id in m.fields.keys() {
            let b = &m.cast[&id];
            let info = slice(b, 6 + word(b, 0)? as usize, long(b, 2)?)?;
            if !info.is_empty()
                && media::string(info, 1).is_ok_and(|n| n.eq_ignore_ascii_case(name))
            {
                return Ok(Field(id));
            }
        }
        bail!("unknown field member {name}")
    }
    pub(super) fn field_bounds(&self, m: &Movie, id: u16) -> Result<[i32; 4]> {
        if let Some(r) = self.layouts.get(&id).and_then(|l| l.rect) {
            return Ok(r);
        }
        let b = m.cast.get(&id).context("missing cast field")?;
        let n = |i| word(b, i).map(|v| v as i16 as i32);
        checked_rect(n(24)?, n(22)?, n(28)?, n(26)?)
    }
    pub fn sprites(&self, m: &Movie) -> BTreeMap<u16, Sprite> {
        let mut out: BTreeMap<_, _> = m.frames[self.frame]
            .sprites
            .iter()
            .map(|s| (s.channel, *s))
            .collect();
        for (&channel, v) in &self.overrides {
            if let Some(id) = v.member {
                if id == 0 {
                    out.remove(&channel);
                    continue;
                }
                let s = out.entry(channel).or_insert(Sprite {
                    channel,
                    kind: 16,
                    ink: 0,
                    fore: 255,
                    back: 0,
                    pen: 0,
                    editable: false,
                    member: id,
                    rect: [0; 4],
                    script: 0,
                    span: 0,
                });
                s.member = id;
                s.kind = if m.bitmaps.contains_key(&id) { 1 } else { 16 };
                if s.kind == 1 {
                    s.fore = 255;
                    s.back = 0;
                    s.pen = 0;
                    s.ink = 0;
                }
            }
            if let Some(s) = out.get_mut(&channel) {
                if let Some(r) = v.rect {
                    s.rect = r
                }
                if let Some(edit) = v.editable {
                    s.editable = edit
                }
            }
        }
        out
    }
    pub fn update_stage(&mut self, m: &Movie) {
        let mut hit = BTreeMap::new();
        for (ch, s) in self.sprites(m) {
            let mut bounds = s.rect;
            if bounds[2] <= 0 || bounds[3] <= 0 {
                continue;
            }
            let v = self.overrides.get(&ch).copied().unwrap_or_default();
            if v.member.is_some()
                && m.fields.contains_key(&s.member)
                && let Ok([_, _, w, h]) = self.field_bounds(m, s.member)
            {
                bounds[2] = w;
                let line = word(&m.cast[&s.member], 30).unwrap_or_default();
                bounds[3] =
                    if line > 0 && self.layouts.get(&s.member).is_none_or(|l| l.rect.is_none()) {
                        line.into()
                    } else {
                        h
                    };
            }
            hit.insert(
                ch,
                Hit {
                    bounds,
                    hidden: v.hidden,
                    empty: false,
                },
            );
        }
        // Explicit rollOver(n) and constrainH/V still use the last channel
        // geometry after memberNum is cleared. The topmost query filters it.
        for (&ch, v) in &self.overrides {
            if (v.member == Some(0) || (v.kind == Some(0) && m.config.version < 0x4b1))
                && let Some(old) = self.hit.get(&ch)
            {
                hit.insert(
                    ch,
                    Hit {
                        hidden: m.config.version >= 0x500,
                        empty: v.member == Some(0) && m.config.version < 0x4b1 && v.kind != Some(0),
                        ..*old
                    },
                );
            }
        }
        self.hit = hit;
    }
    pub(super) fn rollover(&self, ch: Option<u16>) -> i32 {
        for (&i, h) in self.hit.iter().rev() {
            if h.empty
                || ch.is_some_and(|v| v != i)
                || (ch.is_none() && (h.hidden || self.overrides.get(&i).is_some_and(|v| v.hidden)))
            {
                continue;
            }
            let [x, y, w, h] = h.bounds;
            if (x..x + w).contains(&self.mouse[0]) && (y..y + h).contains(&self.mouse[1]) {
                return if ch.is_some() { 1 } else { i.into() };
            }
        }
        0
    }
    pub(super) fn constrain(&self, ch: u16, axis: usize, val: i32) -> i32 {
        if let Some(hit) = self.hit.get(&ch) {
            let low = hit.bounds[axis];
            val.clamp(low, low + hit.bounds[axis + 2])
        } else {
            val
        }
    }
    pub(super) fn field_meta(
        &mut self,
        m: &Movie,
        id: u16,
        name: &str,
        v: Option<Value>,
    ) -> Result<Value> {
        if name == "rect" && v.is_none() {
            return Ok(bounds(self.field_bounds(m, id)?));
        }
        let l = self.layouts.entry(id).or_default();
        self.changed |= v.is_some();
        match name {
            "rect" => {
                let Some(Rect([x, y, r, b])) = v else {
                    bail!("field rect required")
                };
                l.rect = Some(checked_rect(x, y, r, b)?);
                Ok(Void)
            }
            "boxtype" => {
                if let Some(v) = v {
                    let mode = v.text(&self.lists).to_ascii_lowercase();
                    ensure!(
                        matches!(mode.as_str(), "fixed" | "scroll" | "limit" | "adjust"),
                        "bad field box type"
                    );
                    l.mode = mode
                }
                Ok(Symbol(if l.mode.is_empty() {
                    "adjust".into()
                } else {
                    l.mode.clone()
                }))
            }
            "editable" => {
                if let Some(v) = v {
                    l.editable = v.truth()
                }
                Ok(Int(l.editable as i32))
            }
            _ => {
                let dest = match name {
                    "margin" => &mut l.margin,
                    "border" => &mut l.border,
                    "boxdropshadow" => &mut l.box_shadow,
                    "dropshadow" => &mut l.shadow,
                    _ => bail!("unsupported field property {name}"),
                };
                if let Some(v) = v {
                    *dest = u8::try_from(v.int()?)?
                }
                Ok(Int((*dest).into()))
            }
        }
    }
    pub fn text<'a>(&'a self, m: &'a Movie, id: u16) -> Result<&'a str> {
        Ok(self
            .fields
            .get(&id)
            .or_else(|| m.fields.get(&id).map(|f| &f.text))
            .context("missing field")?)
    }
    pub(super) fn select(&mut self, m: &Movie, id: u16, parts: [i32; 8]) -> Result<()> {
        let text = self.text(m, id)?;
        let r = chunk(text, parts)?;
        self.selection = Some((
            id,
            text[..r.start].chars().count(),
            text[..r.end].chars().count(),
        ));
        self.changed = true;
        Ok(())
    }
    pub(super) fn selected(&self, m: &Movie) -> Result<String> {
        if let Some((id, a, b)) = self.selection {
            Ok(self
                .text(m, id)?
                .chars()
                .skip(a)
                .take(b.saturating_sub(a))
                .collect())
        } else {
            Ok(String::new())
        }
    }
    pub(super) fn style(
        &mut self,
        m: &Movie,
        id: u16,
        parts: [i32; 8],
        v: Option<Value>,
    ) -> Result<Value> {
        let text = self.text(m, id)?;
        let r = chunk(text, parts)?;
        let start = text[..r.start].chars().count();
        let end = text[..r.end].chars().count();
        let count = text.chars().count().max(1);
        let field = m.fields.get(&id).context("missing field")?;
        let names = [
            "bold",
            "italic",
            "underline",
            "outline",
            "shadow",
            "condense",
            "extend",
        ];
        let style = &mut self.layouts.entry(id).or_default().style;
        style.resize(count, field.styles);
        if let Some(v) = v {
            let s = v.text(&self.lists).to_ascii_lowercase();
            let mut mask = 0;
            if s != "plain" {
                for word in s.split(',') {
                    mask |= 1
                        << names
                            .iter()
                            .position(|&key| key == word.trim())
                            .context("invalid text style")?
                }
            }
            for dest in &mut style[start..if parts == [0; 8] { count } else { end }] {
                if mask == 0 { *dest = 0 } else { *dest |= mask }
            }
            self.changed = true;
        }
        let flags = style.get(start).copied().unwrap_or(field.styles);
        Ok(Text(if flags == 0 {
            "plain".into()
        } else {
            names
                .iter()
                .enumerate()
                .filter_map(|(n, &key)| (flags & (1 << n) != 0).then_some(key))
                .collect::<Vec<_>>()
                .join(",")
        }))
    }
}
