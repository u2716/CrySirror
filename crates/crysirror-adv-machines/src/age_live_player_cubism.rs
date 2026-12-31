// SPDX-License-Identifier: MPL-2.0
//! AGE 4.85Q: Cubism Native 04.00.0000, D3D11 straight-alpha textures.
use super::*;
use crysirror_puppet_live2d::frame::frame_mapped;

pub(super) fn model(bytes: &[u8]) -> Result<Model> {
    ensure!(
        bytes.starts_with(b"MOC3") && matches!(bytes.get(4), Some(1..=3)),
        "AGE 4.85Q expects MOC3 v1..3"
    );
    ensure!(
        bytes.len().is_multiple_of(64),
        "AGE 4.85Q invalid MOC3 size"
    );
    let mut moc = Moc3::parse(bytes)?;
    // frame_mapped indexes the zero-length slices as well. A missing
    // mask has no indices, even with the -1 sentinel for its first one.
    for (offset, &count) in moc.meshes.mask_begin.iter_mut().zip(&moc.meshes.mask_count) {
        if count == 0 {
            *offset = 0
        }
    }
    ensure!(
        moc.drawable_masks.iter().all(|&n| n >= 0),
        "AGE invalid drawable mask"
    );
    // csmReviveMocInPlace reverses winding and V when flag 0 is
    // clear. The shader flips V back; the shared parser leaves both
    // fields in file space. Keep only the net changes here.
    if !moc.canvas.reverse_y {
        for tri in moc.position_indices.chunks_exact_mut(3) {
            tri.swap(0, 2);
        }
    } else {
        for v in moc.uvs.iter_mut().skip(1).step_by(2) {
            *v = 1. - *v
        }
    }
    Model::new(Arc::new(moc))
}
pub(super) fn restore(model: &mut Model, s: &Slot) {
    let moc = model.moc().clone();
    for (name, value) in moc.parameters.ids.iter().zip(&mut model.parameters) {
        if let Some(&v) = s.pose.get(name) {
            *value = v
        }
    }
    // Initial evaluation precedes the first motion queue step.
    if s.activated {
        evaluate(model, s)
    } else {
        model.update()
    }
}
pub(super) fn evaluate(model: &mut Model, s: &Slot) {
    let moc = model.moc().clone();
    for (name, opacity) in moc.parts.ids.iter().zip(&mut model.part_opacities) {
        if let Some(&v) = s.parts.get(name) {
            *opacity = v
        }
    }
    model.update();
}

pub(super) fn frame(
    model: &Model,
    s: &mut Slot,
    obj: &Object,
    size: [u32; 2],
    canvas: [u32; 2],
    now: u64,
    textures: &BTreeMap<u32, Lease>,
) -> Result<PuppetFrame> {
    if !s.activated {
        s.activated = true;
        s.last_update = Some(now);
    }
    // age_live2d_manager_draw_slot@4a7d00. Use the logical screen
    // aspect even for surface targets; the host adds letterbox borders
    // at presentation. The renderer drops off-diagonal rotation terms.
    let m = obj.matrix();
    let [w, h] = canvas.map(|v| v as f32);
    ensure!(w > 0. && h > 0., "AGE Live2D empty canvas");
    let [width, height] = size.map(|v| v as f32);
    let c = &model.moc().canvas;
    let [cw, ch] = c.size.map(|v| v / c.pixels_per_unit);
    let (sx, sy, scale) = if cw <= 1. || h <= w {
        (m.x_axis.x * (h / w), m.y_axis.y, 2. / ch)
    } else {
        (m.x_axis.x, m.y_axis.y * (w / h), 2. / cw)
    };
    let (tx, ty) = (m.w_axis.x / (w * 0.5), m.w_axis.y / (h * 0.5));
    let project = |x: f32, y: f32| {
        [
            (1. + (x * (scale * sx) + tx)) * (width * 0.5),
            (1. - (y * (scale * sy) + ty)) * (height * 0.5),
        ]
    };
    let keep = |t: [[f32; 2]; 3]| {
        counter_clockwise(t.map(|[x, y]| {
            let [a, b] = project(x, y);
            [a, -b]
        }))
    };
    let mut frame = frame_mapped(
        model,
        &[],
        [width, height],
        &project,
        &keep,
        &counter_clockwise,
    );
    let mut table = BTreeMap::new();
    // A failed 345 is reported by the opcode and execution continues.
    // An unbound SRV samples zero. Drop just its triangles, keeping
    // valid mask indices and never substituting another texture.
    let mut indices = BTreeMap::new();
    for (i, mut part) in std::mem::take(&mut frame.parts).into_iter().enumerate() {
        let number = part.texture;
        let Some(texture) = s.textures.get(&number) else {
            continue;
        };
        let lease = textures
            .get(&number)
            .filter(|t| t.file == texture.file)
            .context("AGE MOC3 texture not resident")?;
        let masked = !part.masks.is_empty();
        part.masks = part
            .masks
            .iter()
            .filter_map(|key| indices.get(key).copied())
            .collect();
        if masked && part.masks.is_empty() {
            if !part.invert_mask {
                continue;
            }
            part.invert_mask = false;
        }
        part.texture = *table.entry(number).or_insert_with(|| {
            let k = frame.textures.len() as u32;
            frame.textures.push(lease.path.clone());
            k
        });
        if part.visible {
            for color in &mut part.colors {
                color[..3].copy_from_slice(&s.rgb);
            }
        }
        indices.insert(i, frame.parts.len());
        frame.parts.push(part);
    }
    frame.validate()?;
    Ok(frame)
}
