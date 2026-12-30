// SPDX-License-Identifier: MPL-2.0
//! Unity 5.6.2f1/5.6.7f1 IMGUI container owner and ordered control IDs.
//! Native Win64 BeginContainer 462840, EndContainer 45EF70, GetControlID
//! 468600 and its per-owner hint scan 460460. Colours and GUI flags are
//! reset on Begin. The 5.6.7f1 Windows Player matches the measured control
//! behavior (Begin/End at 462A90/45EAD0). End clears the active owner, not restoring
//! parent's owner, colours, keyboard focus or hot control.
use crate::native::{R, host};
use std::collections::HashMap;

const MAX_OWNERS: usize = 16_384;
const MAX_IDS: usize = 65_536;
const MAX_DEPTH: i32 = 128;

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum OwnerId {
    Container(i32),
    Script { instance: i32, window: Option<i32> },
}

#[derive(Default)]
struct Owner {
    controls: Vec<(i32, i32)>,
    cursor: usize,
}

#[derive(Default)]
pub(in crate::native::bind::imgui) struct Containers {
    depth: i32,
    owner: Option<i32>,
    owners: HashMap<OwnerId, Owner>,
    sequence: i32,
    entries: usize,
}

impl Containers {
    pub(super) fn script_ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.owners.keys().filter_map(|key| match *key {
            OwnerId::Script { instance, .. } => Some(instance),
            OwnerId::Container(_) => None,
        })
    }

    pub(super) fn begin(&mut self, id: i32) -> R<()> {
        if self.depth >= MAX_DEPTH {
            return Err(host("IMGUI container depth exceeded"));
        }
        if self.owners.len() >= MAX_OWNERS && !self.owners.contains_key(&OwnerId::Container(id)) {
            return Err(host("IMGUI container owner limit exceeded"));
        }
        self.owners.entry(OwnerId::Container(id)).or_default().cursor = 0;
        self.owner = Some(id);
        self.depth += 1;
        Ok(())
    }

    pub(in crate::native::bind::imgui) fn end(&mut self) -> R<()> {
        if self.depth == 0 {
            return Err(host("IMGUI container End without Begin"));
        }
        self.depth -= 1;
        self.owner = None;
        Ok(())
    }

    pub(super) fn active(&self) -> bool {
        self.depth > 0
    }

    pub(super) fn depth(&self) -> i32 {
        self.depth
    }

    // Layout and Repaint traverse depth in opposite directions. Only the
    // per-owner scan restarts, never the shared sequence of assigned IDs.
    pub(super) fn begin_pass(&mut self) {
        for (key, owner) in &mut self.owners {
            if matches!(key, OwnerId::Script { .. }) {
                owner.cursor = 0;
            }
        }
    }

    pub(super) fn allocate_script(&mut self, instance: i32, window: Option<i32>, hint: i32) -> R<i32> {
        let key = OwnerId::Script { instance, window };
        if self.owners.len() >= MAX_OWNERS && !self.owners.contains_key(&key) {
            return Err(host("IMGUI script owner limit exceeded"));
        }
        self.owners.entry(key).or_default();
        self.allocate_from(Some(key), hint)
    }

    /// Restart an owner's id scan without making it active.
    pub(in crate::native::bind::imgui) fn rewind(&mut self, id: i32) {
        self.owners.entry(OwnerId::Container(id)).or_default().cursor = 0;
    }

    pub(in crate::native::bind::imgui) fn contents_size(&self, id: i32) -> usize {
        self.owners.get(&OwnerId::Container(id)).map_or(0, |x| x.controls.len())
    }

    // 3.4.2 IDList::SkipToControlID (0x14015c1c0) scans the second
    // word of each record from the cursor and leaves a miss unchanged.
    pub(in crate::native::bind::imgui) fn skip_to(&mut self, id: i32, control: i32) {
        let Some(owner) = self.owners.get_mut(&OwnerId::Container(id)) else { return };
        if let Some(n) = owner.controls[owner.cursor..].iter().position(|&(_, c)| c == control) {
            owner.cursor += n;
        }
    }

    /// Allocate from a named owner, as the 2.5-3.5 id lists do.
    pub(in crate::native::bind::imgui) fn allocate_for(&mut self, id: i32, hint: i32) -> R<i32> {
        self.owners.entry(OwnerId::Container(id)).or_default();
        self.allocate_from(Some(OwnerId::Container(id)), hint)
    }

    pub(super) fn allocate(&mut self, hint: i32) -> R<i32> {
        self.allocate_from(self.owner.map(OwnerId::Container), hint)
    }

    fn allocate_from(&mut self, owner: Option<OwnerId>, hint: i32) -> R<i32> {
        let owner = owner.and_then(|id| self.owners.get_mut(&id));
        if let Some(owner) = owner {
            if let Some(rel) = owner.controls[owner.cursor..]
                .iter()
                .position(|&(h, _)| h == hint)
            {
                let pos = owner.cursor + rel;
                owner.cursor = pos + 1;
                return Ok(owner.controls[pos].1);
            }
            if self.entries >= MAX_IDS {
                return Err(host("IMGUI container control limit exceeded"));
            }
            self.sequence = next_sequence(self.sequence)?;
            owner.controls.push((hint, self.sequence));
            owner.cursor = owner.controls.len();
            self.entries += 1;
        } else {
            self.sequence = next_sequence(self.sequence)?;
        }
        Ok(self.sequence)
    }
}

fn next_sequence(current: i32) -> R<i32> {
    current
        .checked_add(1)
        .filter(|&id| id < super::controls::PERMANENT_BASE)
        .ok_or_else(|| host("IMGUI control ID exhausted"))
}

impl super::Gui {
    /// The original managed IDList stores its script ID in m_GuiState.
    /// Ordinary containers may use arbitrary signed IDs and survive End.
    pub(super) fn retain_script_controls(
        &mut self,
        live: impl Fn(i32) -> bool,
        visible: impl Fn((i32, i32)) -> bool,
    ) {
        let Containers { owners, entries, .. } = &mut self.containers56;
        owners.retain(|key, owner| {
            let keep = match *key {
                OwnerId::Container(id) => !self.legacy.owns_list(id) || live(id),
                OwnerId::Script { instance, window } => {
                    live(instance) && window.is_none_or(|id| visible((instance, id)))
                }
            };
            if !keep {
                *entries -= owner.controls.len();
                for &(_, id) in &owner.controls {
                    if self.hot == id { self.hot = 0; }
                    if self.keyboard == id { self.keyboard = 0; }
                    self.controls.forget(id);
                }
            }
            keep
        });
    }
}

#[cfg(test)]
mod tests;

#[test]
fn releasing_one_owner_preserves_siblings_containers_and_sequence() -> anyhow::Result<()> {
    let mut g = super::Gui::default();
    let stale = g.containers56.allocate_script(-3, Some(7), 41)?;
    let live = g.containers56.allocate_script(3, Some(7), 41)?;
    let plain = g.containers56.allocate_script(-3, None, 41)?;
    g.containers56.begin(-3)?;
    let container = g.containers56.allocate(41)?;
    g.containers56.end()?;
    g.hot = stale;
    g.keyboard = live;
    g.retain_script_controls(|_| true, |key| key == (3, 7));
    assert_eq!((g.hot, g.keyboard), (0, live));
    assert_eq!(g.containers56.entries, 3);
    g.begin_pass();
    assert_eq!(g.containers56.allocate_script(-3, None, 41)?, plain);
    g.retain_script_controls(|id| id != -3, |_| true);
    assert_eq!(g.containers56.entries, 2);
    g.containers56.begin(-3)?;
    assert_eq!(g.containers56.allocate(41)?, container);
    g.containers56.end()?;
    let recreated = g.containers56.allocate_script(-3, Some(7), 41)?;
    assert!(recreated > container);
    assert_ne!(recreated, stale);
    Ok(())
}
