// SPDX-License-Identifier: MPL-2.0
//! Native 0x1c4 picture records. Crops retain only the shared paint and
//! source geometry, so replacing the donor does not change a copied picture.
use super::*;
use serde_json::Value;

impl Sprite {
    pub(super) fn plain(rect: [i32; 4], layer: Value, flags: i32) -> Self {
        let mut tracks = motion::Motion::default();
        tracks.flags = flags;
        Self {
            tracks,
            pos: screen::Position {
                origin: [rect[0], rect[1]],
                ..Default::default()
            },
            parts: vec![(rect, layer)],
            button: false,
            opacity: if flags != 0 { 255 } else { 0 },
            motion: None,
            remove: false,
        }
    }
}

pub(super) fn vacant(screen: &Screen, mut start: i32, end: i32) -> i32 {
    loop {
        if !screen.sprites.contains_key(&start) {
            return start;
        }
        if start == end {
            return -1;
        }
        start += (end - start).signum();
    }
}
pub(super) fn create(
    op: u16,
    a: &[Argument],
    script: &Script<'_>,
    screen: &Screen,
) -> Result<(i32, Sprite)> {
    let id = integer::<1>(a.get(..1).context("missing picture ID")?)?[0];
    ensure!((0..512).contains(&id), "invalid picture ID");
    let mut parts = Vec::new();
    let (rect, tail) = match op {
        71 | 72 => {
            ensure!(a.len() == 14, "invalid text picture");
            let font = filename(script, a[1])?;
            let (text, size) = if op == 71 {
                (filename(script, a[2])?, integer::<1>(&a[3..4])?[0])
            } else {
                let [a, b] = integer(&a[2..4])?;
                let bytes = [a as u8, b as u8];
                (
                    assets::decode(if b == 0 { &bytes[..1] } else { &bytes })?,
                    24,
                )
            };
            let [x, y, r, g, b] = integer(&a[4..9])?;
            let size = size.clamp(1, 512);
            let width = i32::try_from(text.chars().count())?
                .saturating_mul(size)
                .max(1);
            let rect = [x, y, width, size * 2];
            let paint = json!({"kind":"text","font":if font.is_empty(){"default"}else{font.as_str()},"size":size,"color":[r as u8,g as u8,b as u8,255],"text":text});
            parts.push((rect, json!({"rect":rect,"paint":paint})));
            (rect, &a[9..])
        }
        73 => {
            ensure!(a.len() == 13, "invalid solid picture");
            let [x, y, w, h, r, g, b] = integer(&a[1..8])?;
            ensure!(w > 0 && h > 0, "invalid solid extent");
            let rect = [x, y, w, h];
            parts.push((
                rect,
                json!({"rect":rect,"paint":{"kind":"solid","color":[r as u8,g as u8,b as u8,255]}}),
            ));
            (rect, &a[8..])
        }
        74..=76 => {
            let first = if op == 76 { 1 } else { 2 };
            ensure!(a.len() == first + 11, "invalid picture crop");
            let [left, top, right, bottom, x, y] = integer(&a[first..first + 6])?;
            let w = right.checked_sub(left).context("crop width")?;
            let h = bottom.checked_sub(top).context("crop height")?;
            ensure!(w > 0 && h > 0, "empty picture crop");
            let source = match op {
                74 => {
                    let donor = screen
                        .sprites
                        .get(&integer::<1>(&a[1..2])?[0])
                        .context("missing picture donor")?;
                    donor.parts.iter().map(|(_, v)| v.clone()).collect()
                }
                75 => screen.stage.layers(integer::<1>(&a[1..2])?[0])?,
                _ => screen.previous.clone(),
            };
            for mut layer in source {
                let [sx, sy, sw, sh]: [i32; 4] = serde_json::from_value(layer["rect"].clone())?;
                if sx >= right
                    || sy >= bottom
                    || sx.saturating_add(sw) <= left
                    || sy.saturating_add(sh) <= top
                {
                    continue;
                }
                let rect = [
                    sx.saturating_sub(left).saturating_add(x),
                    sy.saturating_sub(top).saturating_add(y),
                    sw,
                    sh,
                ];
                layer["rect"] = json!(rect);
                layer["clip"] = json!([x, y, w, h]);
                parts.push((rect, layer));
            }
            ([x, y, w, h], &a[first + 6..])
        }
        _ => bail!("unexpected picture constructor {op}"),
    };
    let [flags, mode, r, g, b] = integer(tail)?;
    let paint = screen::Paint::parse(mode, r, g, b)?;
    let mut sp = Sprite::plain(rect, Value::Null, flags);
    for (_, layer) in &mut parts {
        paint.apply(layer, [rect[2] / 2, rect[3] / 2]);
    }
    sp.parts = parts;

    Ok((id, sp))
}
pub(super) fn emit(
    sprite: &Sprite,
    mut layer: Value,
    ms: Option<i32>,
    canvas: [u32; 2],
    out: &mut Vec<Value>,
) -> Result<()> {
    let tracks = &sprite.tracks;
    if let (Some([x, y, from, to]), Some(t)) = (tracks.sync, ms)
        && t > from
        && to > from
    {
        for (i, delta) in [x, y].into_iter().enumerate() {
            let movement = i64::from(delta) * (i64::from(t.min(to)) - i64::from(from))
                / (i64::from(to) - i64::from(from));
            layer["rect"][i] = json!(layer["rect"][i].as_i64().unwrap_or(0) + movement);
        }
    }
    if tracks.tile == [false; 2] {
        tracks.emit(layer, out);
        return Ok(());
    }
    let mut extent = [1; 2];
    let mut begin = [0; 2];
    let mut count = [1; 2];
    for i in 0..2 {
        begin[i] = layer["rect"][i].as_i64().context("tile origin")?;
        if tracks.tile[i] {
            extent[i] = i64::from(sprite.geometry(i).1.max(1));
            begin[i] = begin[i].rem_euclid(extent[i]) - extent[i];
            count[i] = 2 + i64::from(canvas[i]) / extent[i];
        }
    }
    ensure!(
        count[0].saturating_mul(count[1]) <= 4096,
        "NeXAS tile budget exceeded"
    );
    for y in 0..count[1] {
        for x in 0..count[0] {
            layer["rect"][0] = json!(begin[0] + x * extent[0]);
            layer["rect"][1] = json!(begin[1] + y * extent[1]);
            tracks.emit(layer.clone(), out);
        }
    }
    Ok(())
}
