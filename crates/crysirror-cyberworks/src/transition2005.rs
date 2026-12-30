// SPDX-License-Identifier: MPL-2.0
//! 443ED0/425FD0 scale around distinct outgoing and incoming anchors.
//! 444030/4261D0 cover and uncover the surface in diagonal tile batches.
//! The host owns the layer tree. Never reconstruct a frame from VM pixels.
use super::*;

const TILE: u32 = 0x300000;
type Point = [i32; 2];
enum Effect {
    Camera([Point; 2], f32),
    Tiles {
        asset: String,
        size: [u32; 2],
        bands: Vec<Vec<(u32, Point)>>,
    },
}
pub(super) struct Transition {
    effect: Effect,
    step: usize,
    pub(super) deadline: u64,
}

fn camera_frame(step: usize, anchors: [Point; 2], factor: f32) -> (Point, f32) {
    let passed = step.min(60);
    let phase = passed.min(60 - passed) as f32 / 30.;
    let zoom = 1. / (1. + phase * (1. / factor - 1.));
    (anchors[usize::from(passed > 30)], zoom)
}

fn axis(canvas: u32, px: u32, overlap: u32) -> Result<Vec<i32>> {
    let stride = px
        .checked_sub(overlap)
        .filter(|&n| n > 0)
        .context("invalid tile overlap")?;
    let steps = canvas / stride;
    ensure!((1..=4096).contains(&steps), "tile count limit");
    let extra = canvas % px;
    let pitch = canvas / steps;
    Ok((0..steps + u32::from(extra > 0))
        .map(|i| (pitch * i) as i32 - ((i * extra) / steps) as i32)
        .collect())
}

impl Transition {
    pub(super) fn camera([x, y, u, v, milli]: [i32; 5], now: u64) -> Result<Self> {
        ensure!(milli > 0, "invalid 2005 camera scale");
        let anchors = [[x.min(800), y.min(600)], [u.min(800), v.min(600)]];
        Ok(Self {
            effect: Effect::Camera(anchors, milli as f32 / 1000.),
            step: 0,
            deadline: now.saturating_add(30),
        })
    }
    pub(super) fn tiles(
        [w, h]: [u32; 2],
        asset: String,
        size: [u32; 2],
        overlap: i32,
        now: u64,
    ) -> Result<Self> {
        let overlap = u32::try_from(overlap)?;
        let xs = axis(w, size[0], overlap)?;
        let ys = axis(h, size[1], overlap)?;
        ensure!(xs.len() * ys.len() <= 4096, "too many wipe tiles");
        let mut bands = vec![vec![]; xs.len() + ys.len() - 1];
        for (row, &y) in ys.iter().enumerate() {
            for (column, &x) in xs.iter().enumerate() {
                let id = TILE + (row * xs.len() + column) as u32;
                bands[column + row].push((id, [w as i32 - size[0] as i32 - x, y]));
            }
        }
        Ok(Self {
            effect: Effect::Tiles { asset, size, bands },
            step: 0,
            deadline: now.saturating_add(50),
        })
    }
    pub(super) fn advance(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<bool> {
        let now = h.now_ms();
        if now < self.deadline {
            return Ok(false);
        }
        match &self.effect {
            Effect::Camera(anchors, factor) => {
                self.step += 1;
                let ([x, y], z) = camera_frame(self.step, *anchors, *factor);
                stage::submit(
                    h,
                    id,
                    vec![json!({"op":"set_transform","id":0,
                    "transform":{"scale_x":z,"scale_y":z,"pivot_x":x,"pivot_y":y}})],
                )?;
                self.deadline = now.saturating_add(30);
                Ok(self.step == 60)
            }
            Effect::Tiles {
                asset,
                size: [w, height],
                bands,
            } => {
                let add = self.step < bands.len();
                let ops=bands[self.step%bands.len()].iter().map(|&(key,[x,y])|if add {
                    json!({"op":"put","layer":{"id":key,"order":[20,key],"rect":[x,y,w,height],"paint":{"kind":"image","asset":asset}}})
                }else{json!({"op":"remove","id":key})}).collect();
                stage::submit(h, id, ops)?;
                self.step += 1;
                self.deadline = now.saturating_add(if self.step == bands.len() { 500 } else { 50 });
                Ok(self.step == 2 * bands.len())
            }
        }
    }
}

#[test]
fn double_zoom_changes_anchor_and_returns_to_identity() {
    let anchors = [[10, 20], [400, 350]];
    assert_eq!(camera_frame(0, anchors, 2.), ([10, 20], 1.));
    assert_eq!(camera_frame(30, anchors, 2.), ([10, 20], 2.));
    assert_eq!(camera_frame(60, anchors, 2.), ([400, 350], 1.));
    assert_eq!(
        camera_frame(15, anchors, 2.).1,
        camera_frame(45, anchors, 2.).1
    );
    assert!(Transition::camera([0; 5], 0).is_err());
}
#[test]
fn tile_wipe_orders_diagonal_groups_without_repeating_layer_ids() -> Result<()> {
    let t = Transition::tiles([60, 40], "test.png".into(), [20, 20], 0, 0)?;
    let Effect::Tiles { bands, .. } = t.effect else {
        unreachable!()
    };
    assert_eq!(bands.iter().map(Vec::len).collect::<Vec<_>>(), [1, 2, 2, 1]);
    assert_eq!(bands[0][0], (TILE, [40, 0]));
    assert_eq!(bands[3][0], (TILE + 5, [0, 20]));
    assert!(Transition::tiles([800, 600], "x".into(), [1, 1], 0, 0).is_err());
    assert!(Transition::tiles([800, 600], "x".into(), [20, 20], 20, 0).is_err());
    Ok(())
}
