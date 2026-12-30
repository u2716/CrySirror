// SPDX-License-Identifier: MPL-2.0
//! Optional evidence for the source skin before GLB import normalizes it.
use super::{Engine, MeshSkin, props};
use std::fmt::Write;

#[derive(Default)]
struct Stats {
    // Number of positive influences: 0, 1, 2, 3, 4, or more than 4.
    histogram: [usize; 6],
    range: Option<(f64, f64)>,
    non_unit: usize,
    invalid: usize,
    max_tail: f64,
}

impl Stats {
    fn row(&mut self, weights: impl Iterator<Item = f64>) {
        let (mut count, mut sum, mut tail) = (0usize, 0., 0.);
        for (i, w) in weights.enumerate() {
            if !w.is_finite() || w < 0. {
                self.invalid += 1;
                return;
            }
            count += usize::from(w > 0.);
            sum += w;
            if i >= 4 { tail += w; }
        }
        self.histogram[count.min(5)] += 1;
        self.max_tail = self.max_tail.max(tail);
        self.non_unit += usize::from((sum - 1.).abs() > 1e-5);
        let (lo, hi) = self.range.unwrap_or((sum, sum));
        self.range = Some((lo.min(sum), hi.max(sum)));
    }

    fn write(&self, out: &mut String, source: &str) {
        let _ = write!(out, " {source}.sum=");
        match self.range {
            Some((lo, hi)) => { let _ = write!(out, "{lo:.9}..{hi:.9}"); }
            None => out.push_str("unknown"),
        }
        let _ = write!(out, " nonUnit={} invalid={} influences_0_1_2_3_4_gt4={:?} maxTailAfter4={:.9}",
            self.non_unit, self.invalid, self.histogram, self.max_tail);
    }
}

fn packed_stats(skin: &MeshSkin) -> Option<Stats> {
    // m_VariableBoneCountWeights retains the original absolute offsets and
    // UNorm16 rows even after the four-lane view has been renormalized.
    let words = &skin.packed_weights;
    let n = skin.weights.len();
    let offsets = words.get(..=n)?;
    if offsets[0] as usize != n + 1 || offsets[n] as usize != words.len() {
        return None;
    }
    let mut stats = Stats::default();
    for pair in offsets.windows(2) {
        let row = words.get(pair[0] as usize..pair[1] as usize)?;
        stats.row(row.iter().map(|&word| f64::from(word >> 16) / 65535.));
    }
    Some(stats)
}

fn write_report(
    renderer: i32, mesh: i32, skin: &MeshSkin, quality: Option<i64>,
    skin_weights: Option<i64>, out: &mut String,
) {
    let value = |x: Option<i64>| x.map_or_else(|| "unknown".into(), |v| v.to_string());
    let _ = write!(out,
        "SkinWeights renderer={renderer} mesh={mesh} m_Quality={} quality.skinWeights={} bindposes={} weightRows={}",
        value(quality), value(skin_weights), skin.bind_poses.len(), skin.weights.len());
    let mut stats = Stats::default();
    for row in &skin.weights {
        stats.row(row.iter().copied().map(f64::from));
    }
    stats.write(out, "decoded4");
    if skin.packed_weights.is_empty() {
        out.push_str(" packed=absent");
    } else if let Some(original) = packed_stats(skin) {
        original.write(out, "packed");
    } else {
        out.push_str(" packed=unknown");
    }
    out.push('\n');
}

/// Called by the opt-in skin trace. Avoid scanning per-vertex data during
/// ordinary draw reports, even if material tracing is enabled.
pub(in crate::native::render::static_world) fn report_weights(
    e: &Engine, renderer: i32, mesh: i32, skin: &MeshSkin, out: &mut String,
) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("CRYSIRROR_UNITY_SKIN_WEIGHTS").as_deref() == Ok("1")) {
        return;
    }
    let quality = props::with_fields(e, renderer, |f, _| f.int("m_Quality")).ok().flatten();
    let skin_weights = e.settings().ok().and_then(|s| s.quality.skin_weights());
    write_report(renderer, mesh, skin, quality, skin_weights, out);
}

#[test]
fn skin_weight_report_distinguishes_packed_tail_and_unknown_quality() {
    let mut skin = MeshSkin {
        weights: vec![[0.25; 4], [0.75, 0., 0., 0.]],
        packed_weights: vec![3u32, 8, 9, 13107 << 16, 13107 << 16, 13107 << 16,
            13107 << 16, 13107 << 16, 65535 << 16].into(),
        ..Default::default()
    };
    let mut out = String::new();
    write_report(9, 13, &skin, Some(0), Some(4), &mut out);
    assert!(out.contains("m_Quality=0 quality.skinWeights=4"));
    assert!(out.contains("decoded4.sum=0.750000000..1.000000000 nonUnit=1"));
    assert!(out.contains("packed.sum=1.000000000..1.000000000 nonUnit=0"));
    assert!(out.contains("[0, 1, 0, 0, 0, 1] maxTailAfter4=0.200000000"));
    out.clear();
    skin.packed_weights = vec![3, 99, 4, 0].into();
    write_report(9, 13, &skin, None, None, &mut out);
    assert!(out.contains("m_Quality=unknown quality.skinWeights=unknown"));
    assert!(out.contains("packed=unknown"));
}
