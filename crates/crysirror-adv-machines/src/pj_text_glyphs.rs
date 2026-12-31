// SPDX-License-Identifier: MPL-2.0
//! TSADV's software (456AE0) and accelerated (456260) renderers each
//! have one shared table of 0x400 records, not one table per text box.
use super::Ui;
use crate::pj_text::Format;
use crate::scene::{Layers, Scene};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const CAPACITY: usize = 0x400;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Glyphs {
    detached: usize,
    // Normally the player's shown layers are the previous screen. 03001A01
    // can advance just the glyph records without presenting the pictures.
    // Some(empty) then means "the previous side contains no text".
    previous: Option<BTreeMap<i32, ([i32; 9], Format)>>,
}

impl Glyphs {
    pub(super) fn valid(&self) -> bool {
        self.detached <= CAPACITY
            && self.previous.as_ref().is_none_or(|prev| {
                prev.len() <= 127
                    && prev.iter().all(|(id, (b, f))| {
                        (0..256).contains(id) && crate::pj_text::valid(b) && f.valid()
                    })
            })
    }
}

impl Ui {
    pub(super) fn prepare_glyphs(&mut self, id: i32) {
        if !self.boxes.contains_key(&id) {
            return;
        }
        let available = self
            .formats
            .values()
            .fold(CAPACITY.saturating_sub(self.glyphs.detached), |n, f| {
                n.saturating_sub(f.glyph_count())
            });
        self.formats
            .entry(id)
            .or_default()
            .prepare_glyphs(available);
    }

    // Reusing an ID or removing its handle drops the handle's own pointer
    // array, not the pending records still owned by the renderer (454202).
    pub(super) fn detach_glyphs(&mut self, id: i32) {
        for (&key, f) in &self.formats {
            if id == -1 || id == key {
                self.glyphs.detached = self
                    .glyphs
                    .detached
                    .saturating_add(f.glyph_count())
                    .min(CAPACITY);
            }
        }
    }

    // 4312E0 / 431340 finish rendering before calling 451720. No need
    // to keep a second copy of the ordinary presented screen.
    pub(crate) fn glyphs_presented(&mut self) {
        self.glyphs = Glyphs::default();
        for f in self.formats.values_mut() {
            f.sweep_glyphs();
        }
    }

    // 40AFF5 -> 451720 -> 454D20 / 4565A0. Reclaim bit 1 records and
    // clear bit 0 on the survivors. Record visibility, cursor position,
    // font configuration and the opacity animation are separate state.
    pub(super) fn sweep_glyphs(&mut self) {
        self.glyphs_presented();
        self.glyphs.previous = Some(
            self.formats
                .iter()
                .filter_map(|(&id, f)| {
                    let b = *self.boxes.get(&id)?;
                    (f.glyph_count() != 0).then(|| (id, (b, f.clone())))
                })
                .collect(),
        );
    }

    // 4558F0 / 456A30: new side skips records marked for deletion;
    // old side skips newly allocated records. Preserve the old glyphs
    // even after a replacement has taken their place in the live handle.
    pub(crate) fn text_transition(&self, scene: &mut Scene, kind: i32, ms: u32, shown: &Layers) {
        let Some(previous) = &self.glyphs.previous else {
            return scene.transition(kind, ms, shown);
        };
        let mut source: Layers = shown
            .range(100001..=165537)
            .filter(|(id, layer)| {
                !(150000..150256).contains(*id) || layer["paint"]["kind"] != "glyph_run"
            })
            .map(|(&id, layer)| (id, layer.clone()))
            .collect();
        for (&id, (area, format)) in previous {
            format.draw(area, id, &mut source);
        }
        scene.transition(kind, ms, &source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PJ_HEADER;
    use crate::pajamas::Script;
    use crate::player::{Output, State};
    const AREA: [i32; 9] = [1, 2, 1024, 256, 16, 16, 16, 0xabcdef, 0];
    fn step(s: &mut State, words: &[u32]) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|v| v.to_le_bytes()));
        let script = Script::new(code, vec![], vec![]).unwrap();
        s.pc = 32;
        assert!(matches!(script.step(s).unwrap(), Output::Continue));
        assert_eq!(s.pc, 32 + 4 * words.len() as u32);
    }
    #[test]
    fn pj_text_explicit_sweep_changes_old_screen_without_presenting_or_clearing_live_text() {
        let mut s = State::default();
        s.pj.ui.boxes.insert(1, AREA);
        step(&mut s, &[0x03000403, 1, 5]);
        step(&mut s, &[0x03001a01]);
        step(&mut s, &[0x03000702, 1]);
        step(&mut s, &[0x03000403, 1, 6]);
        let mut old = Scene::default();
        s.pj.ui.text_transition(&mut old, 1, 500, &Layers::new());
        let old = old.layers([1280, 720]);
        assert_eq!(old[&450001]["paint"]["glyphs"][0]["character"], "５");
        let mut current = Layers::new();
        s.pj.ui.formats[&1].draw(&AREA, 1, &mut current);
        assert_eq!(current[&150001]["paint"]["glyphs"][0]["character"], "６");
        assert_eq!(s.pj.ui.formats[&1].glyph_count(), 2);
        step(&mut s, &[0x03000202, 1]);
        step(&mut s, &[0x03001a01]);
        let mut old = Scene::default();
        s.pj.ui.text_transition(&mut old, 1, 500, &current);
        assert!(!old.layers([1280, 720]).contains_key(&450001));
        assert_eq!(s.pj.ui.formats[&1].glyph_count(), 0);
    }

    #[test]
    fn pj_text_retired_base_and_ruby_block_other_handle_until_sweep() {
        let mut s = State::default();
        let ui = &mut s.pj.ui;
        ui.boxes.insert(1, AREA);
        ui.boxes.insert(2, AREA);
        ui.prepare_glyphs(1);
        let f = ui.formats.get_mut(&1).unwrap();
        f.ruby = Some([8, 4]);
        f.write(&AREA, &("A".repeat(1021) + r"\{日|にち}"));
        assert_eq!(f.glyph_count(), 1024);
        step(&mut s, &[0x03000102, 1]);
        step(&mut s, &[0x03000403, 2, 7]);
        assert_eq!(s.pj.ui.formats[&2].glyph_count(), 0);
        step(&mut s, &[0x03001a01]);
        step(&mut s, &[0x03000403, 2, 8]);
        assert_eq!(s.pj.ui.formats[&2].name_text(), "８");
        step(&mut s, &[0x03000503, 2, 0]);
        step(&mut s, &[0x03001a01]);
        step(&mut s, &[0x03000403, 2, 9]);
        assert_eq!(s.pj.ui.formats[&2].name_text(), "８９");
        assert!(s.pj.ui.formats[&2].hidden);
        s.pj.ui.glyphs_presented();
        assert!(s.pj.ui.glyphs.previous.is_none());
        assert_eq!(s.pj.ui.formats[&2].glyph_count(), 2);
    }
}
