// SPDX-License-Identifier: MPL-2.0
//! Trail vertices are in world space. Keep scaled creation times alongside
//! the component's existing position buffer, outside the serialized fields.
use super::{Engine, Fields, R, Vec3, host, props};
use crate::{
    managed::Value as Field,
    native::{
        bind::defaults,
        world::{Kind, World},
    },
};
use std::collections::VecDeque;

pub(super) const CLASS: i32 = 96;
const MAX_POINTS: usize = 1_048_576;

#[derive(Debug, Default)]
pub(crate) struct History {
    births: VecDeque<f64>,
    // Retain the emission anchor when the final vertex expires. Otherwise
    // a motionless transform would keep restarting its trail.
    anchor: Option<Vec3>,
}

fn points(f: &mut Fields) -> R<&mut Vec<Field>> {
    if f.get("m_Positions").is_none() {
        props::set_field(f, "m_Positions", Field::Array(Vec::new()));
    }
    match f.0.iter_mut().find(|(key, _)| key == "m_Positions") {
        Some((_, Field::Array(v))) => Ok(v),
        _ => Err(host("invalid trail position storage")),
    }
}

fn position(p: Vec3) -> Field {
    Field::Floats(p.to_array().to_vec())
}

fn edit(w: &mut World, id: i32) -> R<(&mut History, &mut Vec<Field>)> {
    let obj = w
        .objects
        .get_mut(&id)
        .filter(|o| o.class == CLASS)
        .ok_or_else(|| host("invalid trail renderer"))?;
    let Kind::Component(c) = &mut obj.kind else {
        return Err(host("expected trail component"));
    };
    let positions = points(&mut c.fields)?;
    Ok((w.trail_history.entry(id).or_default(), positions))
}

impl History {
    fn reserve(&mut self, data: &mut Vec<Field>, len: usize) -> R<()> {
        if len > MAX_POINTS {
            return Err(host("TrailRenderer point capacity"));
        }
        data.try_reserve(len.saturating_sub(data.len()))
            .map_err(|err| host(err.to_string()))?;
        self.births
            .try_reserve(len.saturating_sub(self.births.len()))
            .map_err(|err| host(err.to_string()))
    }

    fn append(&mut self, data: &mut Vec<Field>, now: f64, new: &[Vec3]) -> R<()> {
        if new.is_empty() {
            return Ok(());
        }
        let len = data.len().saturating_add(new.len());
        self.reserve(data, len)?;
        data.extend(new.iter().copied().map(position));
        self.births.resize(len, now);
        self.anchor = new.last().copied();
        Ok(())
    }

    fn replace(&mut self, data: &mut Vec<Field>, now: f64, new: &[Vec3]) -> R<()> {
        self.reserve(data, new.len())?;
        // Editing existing positions does not rewind emission or birth times.
        if self.births.len() != new.len() {
            self.anchor = new.last().copied();
            self.births.resize(new.len(), now);
        }
        data.clear();
        data.extend(new.iter().copied().map(position));
        Ok(())
    }

    fn step(
        &mut self,
        data: &mut Vec<Field>,
        now: f64,
        emitter: Vec3,
        params: Parameters,
    ) -> R<bool> {
        // A clone may already have explicit points when first activated.
        if self.births.len() != data.len() {
            let len = data.len();
            self.reserve(data, len)?;
            self.births.resize(len, now);
        }
        let expired = self
            .births
            .iter()
            .take_while(|&&birth| now - birth >= params.lifetime)
            .count();
        if expired > 0 {
            self.births.drain(..expired);
            data.drain(..expired);
        }
        if params.emitting
            && params.lifetime > 0.
            && self.anchor.is_none_or(|p| {
                let d = p.distance(emitter);
                d > 0. && d >= params.minimum
            })
        {
            self.append(data, now, &[emitter])?;
        }
        Ok(params.autodestruct && expired > 0 && data.is_empty())
    }
}

pub(super) fn append(e: &Engine, id: i32, new: &[Vec3]) -> R<()> {
    if new.iter().any(|p| !p.is_finite()) {
        return Err(host("invalid trail position"));
    }
    let now = e.clock()?.time;
    let mut world = e.world()?;
    let (history, data) = edit(&mut world, id)?;
    history.append(data, now, new)
}

pub(super) fn replace(e: &Engine, id: i32, new: &[Vec3]) -> R<()> {
    if new.iter().any(|p| !p.is_finite()) {
        return Err(host("invalid trail position"));
    }
    let now = e.clock()?.time;
    let mut world = e.world()?;
    let (history, data) = edit(&mut world, id)?;
    if new.is_empty() {
        data.clear();
        world.trail_history.remove(&id);
        return Ok(());
    }
    history.replace(data, now, new)
}

#[derive(Clone, Copy)]
struct Parameters {
    lifetime: f64,
    minimum: f32,
    emitting: bool,
    autodestruct: bool,
}

impl Parameters {
    fn read(f: &Fields) -> R<Self> {
        // Match the component accessors for runtime-created renderers.
        let number = |key: &str| -> R<f64> {
            let value = f
                .get(key)
                .cloned()
                .or_else(|| defaults::value(CLASS, key).map(props::P::initial));
            props::num(value.as_ref())
                .filter(|v| v.is_finite())
                .ok_or_else(|| host(format!("invalid TrailRenderer {key}")))
        };
        Ok(Self {
            lifetime: number("m_Time")?,
            minimum: number("m_MinVertexDistance")? as f32,
            emitting: number("m_Emitting")? != 0.,
            autodestruct: f.bool("m_Autodestruct") == Some(true),
        })
    }
}

/// Sample after LateUpdate and transform constraints. Queue destruction
/// after releasing World so the normal lifecycle owns all callbacks.
pub(crate) fn frame(e: &Engine) -> R<()> {
    let now = e.clock()?.time;
    let mut destroy = Vec::new();
    {
        let mut world = e.world()?;
        for id in world.component_ids(CLASS).to_vec() {
            let Kind::Component(c) = &world.obj(id)?.kind else {
                continue;
            };
            let go = c.go;
            if world.is_persistent(id)?
                || !world.active_in_hierarchy(go)
                || !c.fields.bool("m_Enabled").unwrap_or(c.enabled)
            {
                continue;
            }
            let params = Parameters::read(&c.fields)?;
            let emitter = world.world_position(world.transform_of(go)?)?;
            if !emitter.is_finite() {
                return Err(host("non-finite trail emitter position"));
            }
            let (history, data) = edit(&mut world, id)?;
            if history.step(data, now, emitter, params)? {
                destroy.push(go);
            }
        }
    }
    if !destroy.is_empty() {
        let mut schedule = e.schedule()?;
        for id in destroy {
            if !schedule
                .destroy
                .iter()
                .any(|&(other, at)| other == id && at <= now)
            {
                schedule.destroy.push((id, now));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> Parameters {
        Parameters {
            lifetime: 2.,
            minimum: 0.5,
            emitting: true,
            autodestruct: true,
        }
    }

    #[test]
    fn samples_use_distance_since_last_emission_and_expire_in_scaled_time() -> anyhow::Result<()> {
        let mut h = History::default();
        let mut p = Vec::new();
        for (now, x) in [(0., 0.), (0.25, 0.2), (0.5, 0.4), (1., 0.6), (1., 0.6)] {
            assert!(!h.step(&mut p, now, x * Vec3::X, params())?);
        }
        assert_eq!(p, [position(Vec3::ZERO), position(0.6 * Vec3::X)]);
        assert!(!h.step(&mut p, 2., 0.6 * Vec3::X, params())?);
        assert_eq!(p, [position(0.6 * Vec3::X)]);
        assert!(h.step(&mut p, 3., 0.6 * Vec3::X, params())?);
        assert!(!h.step(&mut p, 4., 0.6 * Vec3::X, params())?);
        assert!(p.is_empty());
        Ok(())
    }

    #[test]
    fn explicit_edits_preserve_birth_times_while_emission_is_off() -> anyhow::Result<()> {
        let mut h = History::default();
        let mut p = Vec::new();
        let paused = Parameters {
            emitting: false,
            ..params()
        };
        h.append(&mut p, 0., &[Vec3::X])?;
        h.append(&mut p, 1., &[Vec3::Y, Vec3::Z])?;
        h.replace(&mut p, 1.75, &[Vec3::ZERO, Vec3::Y, Vec3::Z])?;
        assert!(!h.step(&mut p, 2., Vec3::ONE, paused)?);
        assert_eq!(p, [position(Vec3::Y), position(Vec3::Z)]);
        assert!(h.step(&mut p, 3., Vec3::ONE, paused)?);
        assert!(p.is_empty());
        Ok(())
    }

    #[test]
    fn live_lifetime_and_minimum_distance_updates_reach_simulation() -> anyhow::Result<()> {
        let mut f = Fields(vec![
            ("m_Time".into(), Field::Float(4.)),
            ("m_Emitting".into(), Field::Bool(true)),
            ("m_Autodestruct".into(), Field::Bool(false)),
            ("m_MinVertexDistance".into(), Field::Float(2.)),
        ]);
        let mut h = History::default();
        let mut p = Vec::new();
        h.step(&mut p, 0., Vec3::ZERO, Parameters::read(&f)?)?;
        h.step(&mut p, 1., Vec3::X, Parameters::read(&f)?)?;
        assert_eq!(p.len(), 1);
        props::set_field(&mut f, "m_MinVertexDistance", Field::Float(0.5));
        h.step(&mut p, 1.5, Vec3::X, Parameters::read(&f)?)?;
        assert_eq!(p.len(), 2);
        props::set_field(&mut f, "m_Time", Field::Float(0.25));
        assert!(!h.step(&mut p, 2., Vec3::X, Parameters::read(&f)?)?);
        assert!(p.is_empty());
        Ok(())
    }
}
