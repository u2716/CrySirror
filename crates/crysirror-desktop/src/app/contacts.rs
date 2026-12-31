// SPDX-License-Identifier: MPL-2.0
//! Map winit contact lifetimes to stable game-space samples. Pointer
//! emulation stays independent and cannot create physical touch reports.
use crysirror_core::service::TouchPoint;
use winit::event::TouchPhase;

#[derive(Default)]
pub(super) struct Contacts(Vec<(u64, TouchPoint)>);

impl Contacts {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn event(&mut self, source: u64, phase: TouchPhase, [x, y]: [i32; 2]) {
        use TouchPhase::*;
        if phase == Started {
            self.0.retain(|(key, _)| *key != source);
            if self.0.len() >= TouchPoint::LIMIT {
                return;
            }
            // The native contact ID may exceed 32 bits. Keep the low
            // word where possible, resolving collisions for live fingers.
            let mut id = source as u32;
            while self.0.iter().any(|(_, p)| p.id == id) {
                id = id.wrapping_add(1);
            }
            let mut flags = TouchPoint::DOWN;
            if !self.0.iter().any(|(_, p)| p.flags & TouchPoint::UP == 0) {
                self.0.clear();
                flags |= TouchPoint::PRIMARY;
            }
            self.0.push((source, TouchPoint { id, x, y, flags }));
        } else if let Some((_, p)) = self.0.iter_mut().find(|(key, _)| *key == source) {
            p.x = x;
            p.y = y;
            p.flags = (p.flags & TouchPoint::PRIMARY)
                | match phase {
                    Ended | Cancelled => TouchPoint::UP,
                    _ => TouchPoint::MOVE,
                };
        }
    }
    pub fn sample(&mut self) -> Vec<TouchPoint> {
        let sample = self.0.iter().map(|(_, p)| *p).collect();
        self.0.retain(|(_, p)| p.flags & TouchPoint::UP == 0);
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TouchPhase::*;
    #[test]
    fn touch_contacts_preserve_primary_and_clear_releases() {
        let mut c = Contacts::default();
        c.event(5, Started, [10, 20]);
        c.event((1u64 << 32) + 5, Started, [15, 25]);
        let s = c.sample();
        assert_eq!(s[0].flags, 18);
        assert_eq!(s[1].flags, 2);
        assert_ne!(s[0].id, s[1].id);
        c.event(5, Moved, [11, 23]);
        assert_eq!(c.sample()[0].flags, 17);
        c.event(5, Ended, [11, 24]);
        assert_eq!(c.sample()[0].flags, 20);
        assert_eq!(c.sample(), [s[1]]);
        c.clear();
        c.event(5, Moved, [0, 0]);
        assert!(c.sample().is_empty());
    }
}
