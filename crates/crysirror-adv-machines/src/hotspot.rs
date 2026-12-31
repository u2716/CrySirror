// SPDX-License-Identifier: MPL-2.0
//! SYS4 pointer service. Modal activation transfers ownership of the PC;
//! text-wait actions and hover callbacks instead return to the waiting opcode.
use super::*;
use crate::player::State;
use crysirror_core::service::{InputFrame, buttons as b};

#[derive(Serialize, Deserialize)]
struct Hit {
    bounds: [i32; 4],
    actions: [i32; 3],
    #[serde(default)]
    binding: Option<u32>,
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Menu {
    owner: u32,
    hits: Vec<Hit>,
    point: Option<[i32; 2]>,
    current: Option<usize>,
    hovered: Option<usize>,
    armed: bool,
    cancelled: bool,
    pub(crate) wait: Option<Wait>,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Wait {
    at: u32,
    columns: usize,
    idle: i32,
    modal: bool,
}
impl Menu {
    pub fn valid(&self) -> bool {
        self.hits.len() <= 100
            && [self.current, self.hovered]
                .into_iter()
                .flatten()
                .all(|n| n < self.hits.len())
            && self
                .wait
                .as_ref()
                .is_none_or(|w| (1..=100).contains(&w.columns))
    }
    pub fn register(
        &mut self,
        owner: u32,
        [x, y, w, h]: [i32; 4],
        actions: [i32; 3],
    ) -> Result<()> {
        ensure!(self.hits.len() < 100, "AGE hotspot capacity");
        self.owner = owner;
        self.point = None;
        self.current = None;
        self.hits.push(Hit {
            bounds: [x, y, x.wrapping_add(w), y.wrapping_add(h)],
            actions,
            binding: None,
        });
        Ok(())
    }
    pub fn bind(&mut self, [x, y, w, h]: [i32; 4], action: i32) -> Result<()> {
        ensure!((0..32).contains(&action), "invalid hotspot action");
        let bounds = [x, y, x.wrapping_add(w), y.wrapping_add(h)];
        if let Some(hit) = self.hits.iter_mut().find(|v| v.bounds == bounds) {
            hit.binding = Some(1u32 << action);
        }
        Ok(())
    }
    pub fn cancel(&mut self) {
        *self = Self {
            cancelled: !self.armed,
            ..Self::default()
        };
    }
    pub fn invalidate_hit(&mut self) {
        self.current = None;
        self.hovered = None;
    }
    pub fn arm(&mut self) {
        self.armed = true;
        self.cancelled = false;
    }
    pub fn blocking(&self) -> bool {
        self.wait.is_some()
    }
    pub fn text_wait(&mut self, at: u32) {
        if self.armed {
            self.wait = Some(Wait {
                at,
                columns: 1,
                idle: -1,
                modal: false,
            });
        }
    }
    pub fn modal(&mut self, at: u32, columns: i32, idle: i32) -> Result<()> {
        if std::mem::take(&mut self.cancelled) {
            return Ok(());
        }
        ensure!((0..=100).contains(&columns), "invalid hotspot column count");
        self.wait = Some(Wait {
            at,
            columns: columns.max(1) as usize,
            idle,
            modal: true,
        });
        Ok(())
    }
    // A change of record issues leave on one poll and enter on the next.
    pub fn service(state: &mut State, frame: &InputFrame, keys: u64) -> Result<bool> {
        let m = &mut state.menu;
        let Some(w) = &m.wait else { return Ok(true) };
        ensure!(
            m.hits.is_empty() || m.owner == state.module,
            "cross-module AGE hotspot callback"
        );
        let actions = state.age.actions(keys);
        let bound = m
            .hits
            .iter()
            .position(|h| h.binding.is_some_and(|mask| mask & actions != 0));
        let xy = [frame.pointer_x, frame.pointer_y];
        if m.point != Some(xy) {
            m.point = Some(xy);
            m.current = m.hits.iter().position(|r| {
                let [l, t, r, b] = r.bounds;
                (l..=r).contains(&xy[0]) && (t..=b).contains(&xy[1])
            });
        }
        if w.modal && !m.hits.is_empty() && keys & (b::LEFT | b::RIGHT | b::UP | b::DOWN) != 0 {
            let stride = if keys & (b::UP | b::DOWN) != 0 {
                w.columns
            } else {
                1
            };
            let n = m.hits.len();
            let delta = if keys & (b::LEFT | b::UP) != 0 {
                n - stride % n
            } else {
                stride
            };
            m.current = Some(m.current.map_or(0, |i| (i + delta) % n));
        }
        let click = keys & b::MOUSE_LEFT != 0 || w.modal && keys & b::ENTER != 0;
        let mut target = -1;
        if let Some(i) = bound.or(m.current.filter(|_| click)) {
            target = m.hits[i].actions[2];
            if w.modal && target >= 0 {
                *m = Self::default();
                state.pc = target as u32;
                return Ok(true);
            }
        } else if m.current != m.hovered {
            if let Some(i) = m.hovered.take() {
                target = m.hits[i].actions[1]
            } else if let Some(i) = m.current {
                m.hovered = Some(i);
                target = m.hits[i].actions[0]
            }
        } else if w.modal {
            target = w.idle;
        }
        if target >= 0 {
            state.pc = w.at;
            m.wait = None;
            state.scene.waiting = false;
            crate::age::Script::call_hotspot(state, target as u32)?;
            return Ok(true);
        }
        if w.modal || click && m.current.is_some() {
            return Ok(false);
        }
        if keys & (b::MOUSE_LEFT | b::ENTER | b::SPACE) != 0 {
            m.wait = None;
        }
        Ok(true)
    }
}
