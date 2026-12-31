// SPDX-License-Identifier: MPL-2.0
//! SYS4482 / SYS4485 retained drawings. Each draw resolves the current
//! brush and layout slots, including records cloned before a slot changed.
use super::*;
use crysirror_core::vector_scene::{PathCommand, VectorBrush, VectorNode};
#[path = "age_d2d_motion.rs"]
mod motion;
#[path = "age_d2d_shapes.rs"]
mod shapes;
#[path = "age_d2d_text.rs"]
mod text;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Drawings {
    brushes: BTreeMap<i32, VectorBrush>,
    text: text::Text,
    records: BTreeMap<i32, Drawing>,
    complete: Option<u32>,
    #[serde(default)]
    clock: u64,
    #[serde(skip)]
    last_sample: Option<u64>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Drawing {
    motion: motion::Motion,
    kind: Option<Kind>,
}

#[derive(Clone, Serialize, Deserialize)]
enum Kind {
    Path {
        brush: i32,
        commands: Vec<PathCommand>,
        stroke: f32,
    },
    Text {
        brush: i32,
        layout: i32,
        origin: [f32; 2],
        options: u32,
    },
}

pub(crate) enum Layer {
    Text(serde_json::Value),
    Path {
        node: VectorNode,
        source: Option<u32>,
    },
}

impl Drawings {
    fn record(&mut self, handle: i32) -> Result<&mut Drawing> {
        ensure!(
            self.records.len() < 65536 || self.records.contains_key(&handle),
            "AGE drawing budget"
        );
        Ok(self.records.entry(handle).or_default())
    }
    pub(super) fn copy_record(&mut self, from: i32, to: i32) -> Result<()> {
        if let Some(d) = self.records.get(&from).cloned() {
            *self.record(to)? = d;
        }
        Ok(())
    }
    pub(super) fn clear(&mut self) {
        self.records.clear();
        self.complete = None;
    }
    pub(super) fn remove_range(&mut self, start: i32, end: i64) {
        self.records
            .retain(|&k, _| k < start || i64::from(k) >= end);
    }
    pub(super) fn detach(&mut self, id: i32, flags: i32) -> Result<()> {
        self.record(id)?.motion.detach(flags);
        Ok(())
    }
    pub(super) fn force(&mut self, flags: u32) {
        if flags & 2 == 0 && self.animated() {
            self.complete = Some(flags);
        }
    }
    pub(super) fn running(&self) -> bool {
        self.records
            .values()
            .any(|d| d.kind.is_some() && d.motion.running())
    }
    pub(super) fn animated(&self) -> bool {
        self.records
            .values()
            .any(|d| d.kind.is_some() && d.motion.animated())
    }
    pub(super) fn valid(&self) -> bool {
        self.records.len() <= 65536
            && self.brushes.keys().all(|k| (0..100).contains(k))
            && self.records.values().all(|d| match d.kind.as_ref() {
                Some(Kind::Path {
                    commands,
                    stroke,
                    brush,
                }) => (0..100).contains(brush) && stroke.is_finite() && commands.len() <= 8193,
                Some(Kind::Text {
                    brush,
                    layout,
                    origin,
                    ..
                }) => {
                    (0..100).contains(brush)
                        && (0..1000).contains(layout)
                        && origin.iter().all(|coord| coord.is_finite())
                }
                None => true,
            })
    }
    pub(crate) fn empty(&self) -> bool {
        self.records.is_empty()
    }
    pub(crate) fn layers(
        &mut self,
        h: &dyn crysirror_core::service::HostServices,
        now: u64,
        mut id_for: impl FnMut(i32) -> u32,
    ) -> Result<Vec<(u32, i32, Layer)>> {
        // Keep absolute backend time out of snapshots. The first draw
        // after restore resumes at the last presented elapsed time.
        if let Some(last) = self.last_sample.replace(now) {
            self.clock = self.clock.saturating_add(now.saturating_sub(last));
        }
        let now = self.clock;
        let mut out = Vec::new();
        let force = self.complete.take();
        for (&handle, d) in &mut self.records {
            let Some(kind) = &d.kind else { continue };
            let matrix = d
                .motion
                .evaluate(now, force.is_some(), force.unwrap_or_default());
            let slot = match kind {
                Kind::Text { brush, .. } | Kind::Path { brush, .. } => brush,
            };
            let Some(brush) = self.brushes.get(slot) else {
                continue;
            };
            let id = id_for(handle);
            let layer = match kind {
                Kind::Text {
                    layout,
                    origin,
                    options,
                    ..
                } => {
                    let VectorBrush::Solid { color } = brush else {
                        bail!("AGE text requires a solid brush, slot {slot}")
                    };
                    let Some(layer) = self
                        .text
                        .layer(h, *layout, *origin, *options, *color, matrix, id, handle)?
                    else {
                        continue;
                    };
                    Layer::Text(layer)
                }
                Kind::Path {
                    commands, stroke, ..
                } => {
                    let source = if let VectorBrush::Bitmap { id, .. } = brush {
                        Some(*id)
                    } else {
                        None
                    };
                    Layer::Path {
                        node: shapes::node(commands, *stroke, brush.clone(), matrix),
                        source,
                    }
                }
            };
            out.push((id, handle, layer));
        }
        Ok(out)
    }
}
impl Script {
    fn d2d_limits(&self) -> (i32, i32) {
        if self.bytes.starts_with(b"SYS4482") {
            (10, 100)
        } else {
            (100, 1000)
        }
    }
    pub(super) fn drawing_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        ensure!(
            self.bytes.starts_with(b"SYS4482") || self.bytes.starts_with(b"SYS4485"),
            "AGE drawing opcode {op:#x} on unsupported revision"
        );
        match op {
            0x384 | 0x386 | 0x390..=0x393 => shapes::step(self, s, op, a)?,
            0x387..=0x389 | 0x38f => text::step(self, s, op, a)?,
            0x396 | 0x398 | 0x399 | 0x39b => motion::step(self, s, op, a)?,
            _ => bail!("unknown AGE drawing opcode {op:#x}"),
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}
