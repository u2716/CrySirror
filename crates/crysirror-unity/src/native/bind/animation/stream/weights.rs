// SPDX-License-Identifier: MPL-2.0
//! Playable graph defaults are captured before the first write, even if
//! that evaluation has full weight. Reading the live scene every frame
//! feeds the previous result back into a fade.
use super::*;

#[derive(Default)]
pub(super) struct Rest {
    locals: HashMap<i32, Trs>,
    values: HashMap<PropKey, f32>,
    entities: HashMap<PropKey, u64>,
}

pub(super) fn capture(e: &Engine, vm: &mut Runtime, id: isize) -> R<()> {
    // Only gather unresolved lanes under the stream lock. Resolving a
    // material or a serialized field may itself need the runtime.
    let (animator, root, version, trs, props, refs) = with(e, |state| -> R<_> {
        let s = state
            .streams
            .get(&id)
            .ok_or_else(|| host("invalid AnimationStream"))?;
        let b = state
            .animators
            .entry(s.animator)
            .or_insert_with(|| Bindings {
                version: 2,
                ..Default::default()
            });
        let trs: Vec<_> = s
            .trs
            .iter()
            .filter_map(|(&t, v)| {
                (v.mask != 0 && !b.defaults.contains_key(&t) && !b.rest.locals.contains_key(&t))
                    .then_some(t)
            })
            .collect();
        let props: Vec<_> = s
            .props
            .keys()
            .filter(|&k| !b.rest.values.contains_key(k))
            .map(|&k| {
                let clip = s.clip_bindings.get(&k).cloned();
                let handle = if clip.is_none() {
                    b.props
                        .iter()
                        .find(|p| p.key() == k && !p.reference)
                        .cloned()
                } else {
                    None
                };
                (k, clip, handle)
            })
            .collect();
        let refs: Vec<_> = s
            .entities
            .keys()
            .filter(|&k| !b.rest.entities.contains_key(k))
            .filter_map(|&k| {
                b.props
                    .iter()
                    .find(|p| p.key() == k && p.reference)
                    .cloned()
            })
            .collect();
        Ok((s.animator, s.root, b.version, trs, props, refs))
    })??;
    if trs.is_empty() && props.is_empty() && refs.is_empty() {
        return Ok(());
    }
    let mut rest = Rest::default();
    for t in trs {
        if e.world()?.objects.contains_key(&t) {
            rest.locals.insert(t, scene_local(e, t)?);
        }
    }
    if !props.is_empty() {
        let mut paths = super::super::slots::Root::open(e, root)?;
        for (k, clip, handle) in props {
            let v = if let Some((b, types)) = clip {
                paths.read(vm, k.0, &b, pose::script_name(&b, &types))?
            } else if let Some(h) = handle {
                Some(if h.class == -1 {
                    0.
                } else {
                    scene_prop(e, vm, &h)?
                })
            } else {
                None
            };
            if let Some(v) = v {
                rest.values.insert(k, v);
            }
        }
    }
    for b in refs {
        if let Some(v) = entities::scene_value(e, vm, &b)? {
            rest.entities.insert(b.key(), v);
        }
    }
    bindings(e, animator, |b| {
        if b.version == version {
            b.rest.locals.extend(rest.locals);
            b.rest.values.extend(rest.values);
            b.rest.entities.extend(rest.entities);
        }
    })
}

pub(super) fn local(e: &Engine, animator: i32, t: i32) -> R<Trs> {
    bindings(e, animator, |b| {
        b.defaults
            .get(&t)
            .or_else(|| b.rest.locals.get(&t))
            .copied()
    })?
    .map_or_else(|| scene_local(e, t), Ok)
}

pub(super) fn base(e: &Engine, s: &Stream, t: i32) -> R<Trs> {
    s.trs
        .get(&t)
        .copied()
        .map_or_else(|| local(e, s.animator, t), Ok)
}

pub(super) fn value(e: &Engine, animator: i32, k: &PropKey) -> R<Option<f32>> {
    bindings(e, animator, |b| b.rest.values.get(k).copied())
}

// Apply a final output weight once. PreviousInputs has already mixed
// against the preceding output before reaching this stage.
pub(super) fn output(e: &Engine, s: &mut Stream, w: f32) -> R<()> {
    if w >= 1. {
        return Ok(());
    }
    for (&t, v) in &mut s.trs {
        if v.mask != 0 && e.world()?.objects.contains_key(&t) {
            *v = mix_channels(local(e, s.animator, t)?, *v, None, w);
        }
    }
    bindings(e, s.animator, |b| {
        s.props.retain(|k, v| {
            let reference = s.clip_bindings.get(k).is_some_and(|(b, _)| b.pptr);
            if reference && w >= 0.5 {
                return true;
            }
            if let Some(&start) = b.rest.values.get(k) {
                *v = if reference {
                    start
                } else {
                    start + (*v - start) * w
                };
                true
            } else {
                !reference
            }
        });
        if w < 0.5 {
            s.entities.retain(|k, v| {
                if let Some(&start) = b.rest.entities.get(k) {
                    *v = start;
                    true
                } else {
                    false
                }
            });
        }
    })
}

// A reference is either a slot in the clip object table or a full-width
// job EntityId. Never convert one into the other through f32.
pub(super) fn discrete(
    e: &Engine,
    out: &mut Stream,
    k: PropKey,
    source: &Stream,
    take: bool,
) -> R<()> {
    if !take && (out.entities.contains_key(&k) || out.props.contains_key(&k)) {
        return Ok(());
    }
    if let Some(&v) = source.entities.get(&k) {
        let Some(raw) = (if take {
            Some(v)
        } else {
            bindings(e, out.animator, |b| b.rest.entities.get(&k).copied())?
        }) else {
            return Ok(());
        };
        out.entities.insert(k, raw);
        out.props.remove(&k);
        out.clip_bindings.remove(&k);
    } else if let Some(binding) = source.clip_bindings.get(&k) {
        let Some(v) = (if take {
            source.props.get(&k).copied()
        } else {
            value(e, out.animator, &k)?
        }) else {
            return Ok(());
        };
        out.props.insert(k, v);
        out.clip_bindings.insert(k, binding.clone());
        out.entities.remove(&k);
    }
    Ok(())
}

pub(super) fn mix_reference(
    e: &Engine,
    out: &mut Stream,
    k: PropKey,
    inputs: &[(Stream, f32)],
    scale: f32,
    rest: f32,
) -> R<bool> {
    let mut base = rest;
    let mut winner: Option<(&Stream, f32)> = None;
    for (s, w) in inputs {
        if !(*w > 0.) {
            continue;
        }
        let weight = *w * scale;
        if s.entities.contains_key(&k) || s.is_reference(&k) && s.props.contains_key(&k) {
            if winner.is_none_or(|(_, best)| weight >= best) {
                winner = Some((s, weight));
            }
        } else {
            base += weight;
        }
    }
    let Some((s, w)) = winner else {
        return Ok(false);
    };
    discrete(e, out, k, s, w >= base)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::session;
    #[test]
    fn fractional_outputs_mix_from_bound_values_and_keep_reference_width() -> anyhow::Result<()> {
        let e = session::empty_engine("2019.4.9f1", [16, 16]);
        let alpha = (10, 225, crc32("m_Alpha"));
        let material = (10, 23, crc32("m_Materials.Array.data[0]"));
        let object = (10, 114, crc32("target"));
        let mut sample = Stream::default();
        sample.props.insert(alpha, 1.);
        sample.props.insert(material, 31.);
        sample.clip_bindings.insert(
            material,
            (
                Binding {
                    class_id: 23,
                    path: 0,
                    script: crate::PPtr::default(),
                    attribute: material.2,
                    pptr: true,
                    custom: 0,
                    curves: 1,
                },
                Vec::<String>::new().into(),
            ),
        );
        sample.entities.insert(object, 0xabcd_1234_9876_ffff);
        let seed = |a: f32| {
            bindings(&e, 0, |b| {
                b.rest.values.insert(alpha, a);
                b.rest.values.insert(material, -1.);
                b.rest.entities.insert(object, 0x7777_1111_aaaa_2222);
            })
        };
        seed(0.25)?;
        for w in [0.25, 1., 0.25, 0.5] {
            let mut direct = sample.clone();
            output(&e, &mut direct, w)?;
            let mut mixer = Stream::default();
            blend_into(&e, &mut mixer, &[(sample.clone(), w)], false)?;
            let mut layered = Stream::default();
            layer_into(&e, &mut layered, &[(sample.clone(), w, false)])?;
            for result in [&direct, &mixer, &layered] {
                assert_eq!(result.props[&alpha], 0.25 + 0.75 * w);
                assert_eq!(result.props[&material], if w >= 0.5 { 31. } else { -1. });
                assert_eq!(
                    result.entities[&object],
                    if w >= 0.5 {
                        0xabcd_1234_9876_ffff
                    } else {
                        0x7777_1111_aaaa_2222
                    }
                );
            }
        }
        let mut previous = Stream::default();
        previous.props.insert(alpha, 0.5);
        previous.entities.insert(material, 42);
        blend_into(&e, &mut previous, &[(sample.clone(), 0.25)], false)?;
        assert_eq!(previous.props[&alpha], 0.625);
        assert_eq!(previous.entities[&material], 42);
        blend_into(&e, &mut previous, &[(sample.clone(), 0.75)], false)?;
        assert_eq!(previous.props[&alpha], 0.90625);
        assert_eq!(previous.props[&material], 31.);
        assert!(!previous.entities.contains_key(&material));
        let mut additive = Stream::default();
        additive.props.insert(alpha, 0.5);
        layer_into(
            &e,
            &mut additive,
            &[(Stream::default(), 1., false), (sample.clone(), 0.5, true)],
        )?;
        assert_eq!(additive.props[&alpha], 0.875);
        assert!(!additive.props.contains_key(&material));
        bindings(&e, 0, |b| b.unbind(true))?;
        assert_eq!(value(&e, 0, &alpha)?, Some(0.25));
        bindings(&e, 0, |b| b.unbind(false))?;
        assert_eq!(value(&e, 0, &alpha)?, None);
        seed(0.5)?;
        output(&e, &mut sample, 0.5)?;
        assert_eq!(sample.props[&alpha], 0.75);
        Ok(())
    }
}
