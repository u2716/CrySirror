// SPDX-License-Identifier: MPL-2.0
//! Both the managed BuiltinUpdate callback and the host frame can reach
//! the same probe. Coalesce a frame's requests before publishing revisions.
use super::{BTreeMap, Kind, Probes, host};
use crate::native::{R, loader::ASSET_SCENE, world::World};

#[derive(Clone, Copy, PartialEq)]
enum Refresh {
    OnAwake,
    EveryFrame,
    ViaScripting,
}

impl Probes {
    pub(super) fn refresh(&mut self, w: &World, enabled: bool, frame: i32) -> R<bool> {
        let mut active = BTreeMap::new();
        if enabled {
            for &id in w.component_ids(215) {
                let Kind::Component(c) = &w.obj(id)?.kind else {
                    continue;
                };
                if !c.enabled
                    || !w.active_in_hierarchy(c.go)
                    || w.go(c.go)?.scene == ASSET_SCENE
                    || c.fields.int("m_Mode") != Some(1)
                {
                    continue;
                }
                // ReflectionProbeRefreshMode in the original managed enum.
                let refresh = match c.fields.int("m_RefreshMode") {
                    Some(0) => Refresh::OnAwake,
                    Some(1) => Refresh::EveryFrame,
                    Some(2) => Refresh::ViaScripting,
                    None => continue,
                    _ => return Err(host("unknown reflection probe refresh mode")),
                };
                active.insert(id, refresh);
            }
        }
        self.update_requests(active, frame)
    }

    fn update_requests(&mut self, active: BTreeMap<i32, Refresh>, frame: i32) -> R<bool> {
        // Drop only automatically tracked captures on disable or mode change.
        // RenderProbe on a baked/custom component is an explicit request.
        let requests = &mut self.requests;
        self.automatic.retain(|id, _| {
            if active.contains_key(id) {
                return true;
            }
            requests.remove(id);
            false
        });
        let mut scheduled = false;
        for (id, refresh) in active {
            let previous = self.automatic.get(&id).copied();
            let due = match refresh {
                Refresh::ViaScripting => false,
                Refresh::OnAwake => previous.is_none(),
                Refresh::EveryFrame => previous != Some(frame),
            };
            if !due {
                continue;
            }
            // Preserve pending explicit tickets, including a request whose
            // world command failed and will be retried on the next present.
            let pending = self.requests.get(&id).is_some_and(|ticket| {
                self.published
                    .get(&id)
                    .is_none_or(|(_, spec)| spec.revision != *ticket as u32)
            });
            if !pending {
                self.schedule(id)?;
                scheduled = true;
            }
            self.automatic.insert(id, frame);
        }
        Ok(scheduled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn awake_captures_once_and_rearms_after_disable_without_dropping_scripted_probes()
    -> anyhow::Result<()> {
        let mut p = Probes::default();
        let modes = BTreeMap::from([(1, Refresh::OnAwake), (2, Refresh::ViaScripting)]);
        let script = p.schedule(2)?;
        assert!(p.update_requests(modes.clone(), 0)?);
        let first = p.requests[&1];
        assert!(!p.update_requests(modes.clone(), 1)?);
        assert_eq!(p.requests[&1], first);
        assert!(!p.update_requests(BTreeMap::new(), 2)?);
        assert!(!p.requests.contains_key(&1));
        assert_eq!(p.requests[&2], script);
        assert!(p.update_requests(modes, 3)?);
        assert!(p.requests[&1] > first);
        Ok(())
    }

    #[test]
    fn frame_callback_and_present_share_a_single_revision_and_retry_on_failure()
    -> anyhow::Result<()> {
        use super::super::{ReflectionProbeSpec, Transform};
        let mut p = Probes::default();
        let modes = BTreeMap::from([(1, Refresh::EveryFrame)]);
        let ticket = p.schedule(1)?;
        assert!(!p.update_requests(modes.clone(), 9)?);
        assert!(!p.update_requests(modes.clone(), 10)?);
        assert_eq!(p.requests[&1], ticket);
        let spec = ReflectionProbeSpec {
            extent: [2.; 3],
            intensity: 1.,
            blend_distance: 0.,
            revision: ticket as u32,
            source: None,
            influence: None,
            parallax: false,
        };
        p.published.insert(1, (Transform::identity(), spec));
        assert!(!p.update_requests(modes.clone(), 10)?);
        assert!(p.update_requests(modes.clone(), 11)?);
        assert_eq!(p.requests[&1], ticket + 1);
        assert!(!p.update_requests(modes, 11)?);
        Ok(())
    }
}
