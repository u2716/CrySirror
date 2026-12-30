// SPDX-License-Identifier: MPL-2.0
use super::*;
use movie::{long, slice, word};

#[derive(Debug)]
pub struct Field {
    pub text: String,
    pub size: u16,
    pub color: [u8; 4],
    pub styles: u8,
}
impl Field {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let pos = long(bytes, 0)?;
        let n = long(bytes, 4)?;
        ensure!(pos >= 12 && n <= 65536, "invalid STXT size");
        let text = lingo::decode(slice(bytes, pos, n)?);
        let styles = slice(bytes, pos + n, long(bytes, 8)?)?;
        let mut field = Self {
            text,
            size: 12,
            color: [0, 0, 0, 255],
            styles: 0,
        };
        if !styles.is_empty() {
            let count = word(styles, 0)? as usize;
            let mut last = 0;
            for (i, run) in slice(styles, 2, count * 20)?.chunks_exact(20).enumerate() {
                let start = long(run, 0)?;
                ensure!(start >= last && start <= n, "STXT run offset");
                last = start;
                if i == 0 {
                    field.size = word(run, 12)?.clamp(1, 512);
                    field.color = [run[14], run[16], run[18], 255];
                    field.styles = run[10];
                }
            }
        }
        Ok(field)
    }
}

// Retain per-line selection rectangles and positioned glyphs independently.
// The shared text service measures and rasterizes the project's actual face.
pub fn styled(
    layers: &mut BTreeMap<u32, serde_json::Value>,
    h: &mut dyn HostServices,
    client: ClientId,
    state: &State,
    s: &movie::Sprite,
    rect: [i32; 4],
    field: &Field,
    text: &str,
) -> Result<()> {
    let layout = &state.layouts[&s.member];
    let id = u32::from(s.channel) + 1;
    let [x, y, w, height] = rect;
    let border = i32::from(layout.border).min(w / 2).min(height / 2);
    let mut solid = |slot: u32, order: i32, r: [i32; 4], color: [u8; 4]| {
        if r[2] > 0 && r[3] > 0 {
            let key = slot * 2048 + id;
            layers.insert(key,json!({"id":key,"order":[id,order],"rect":r,"paint":{"kind":"solid","color":color}}));
        }
    };
    let offset = i32::from(layout.box_shadow);
    if offset > 0 {
        solid(2, -1, [x + offset, y + offset, w, height], [0, 0, 0, 190]);
    }
    if border > 0 {
        for (i, r) in [
            [x, y, w, border],
            [x, y + height - border, w, border],
            [x, y, border, height],
            [x + w - border, y, border, height],
        ]
        .into_iter()
        .enumerate()
        {
            solid(i as u32 + 3, 1, r, field.color);
        }
    }
    let inset = border + i32::from(layout.margin);
    if w <= 2 * inset || height <= 2 * inset || text.is_empty() {
        return Ok(());
    }
    let size = layout.size.unwrap_or(field.size) as f32;
    let measure = h.text_measurement(client)?;
    let metrics = measure.measure_simple("default", size, "M")?;
    let line = metrics.line_height.ceil().max(1.);
    let mut glyphs = Vec::new();
    let mut left = inset as f32;
    let mut top = left;
    let mut widths = BTreeMap::new();
    let mut hilite: BTreeMap<i32, (f32, f32)> = BTreeMap::new();
    let clip = [inset, inset, w - 2 * inset, height - 2 * inset];
    let right = (w - inset) as f32;
    for (i, c) in text.chars().enumerate() {
        if c == '\n' {
            left = inset as f32;
            top += line;
            continue;
        }
        let advance = if let Some(a) = widths.get(&c) {
            *a
        } else {
            let a = measure
                .measure_simple("default", size, &c.to_string())?
                .advance;
            widths.insert(c, a);
            a
        };
        if left > inset as f32 && left + advance > right {
            left = inset as f32;
            top += line
        }
        if top >= (height - inset) as f32 {
            break;
        }
        let selected = state
            .selection
            .is_some_and(|(key, a, b)| key == s.member && (a..b).contains(&i));
        if selected {
            hilite.entry(top as i32).or_insert((left, left)).1 = (left + advance).min(right);
        }
        let flags = layout.style.get(i).copied().unwrap_or(field.styles);
        let mut style = json!({"bold":flags&1!=0,"italic":flags&2!=0,"underline":flags&4!=0});
        if layout.shadow > 0 || flags & 16 != 0 {
            let offset = layout.shadow.max(1);
            style["shadow"] = json!({"offset":[offset,offset],"color":[0,0,0,160]});
        }
        ensure!(glyphs.len() < 8192, "visible glyph limit");
        glyphs.push(json!({"character":c,"baseline":[left,top+metrics.ascent],"style":style,"crop":clip,"color":if selected{[255u8;4]}else{field.color}}));
        left += advance;
    }
    for (i, (row, (a, b))) in hilite.into_iter().enumerate() {
        solid(
            7 + i as u32,
            2,
            [
                x + a.floor() as i32,
                y + row,
                (b.ceil() - a.floor()) as i32,
                (line as i32).min(height - inset - row),
            ],
            [44, 98, 188, 255],
        );
    }
    if !glyphs.is_empty() {
        layers.insert(id,json!({"id":id,"order":[id,3],"rect":rect,"paint":{"kind":"glyph_run","font":"default","size":size,"color":field.color,"glyphs":glyphs}}));
    }
    Ok(())
}
