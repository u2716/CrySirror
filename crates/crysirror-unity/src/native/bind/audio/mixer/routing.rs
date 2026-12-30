// SPDX-License-Identifier: MPL-2.0
//! A mixer's Master may feed a group on another mixer. Resolve asset
//! pointers on the script thread, never from a per-voice mixer update.
use super::*;

type Route = (i32, usize);

fn destination(e: &Engine, vm: &mut Runtime, group: i32) -> R<(i32, [u32; 4])> {
    let mix = props::object_id(e, vm, group, "m_AudioMixer")?
        .ok_or_else(|| host("unowned audio group"))?;
    Ok((mix, object_guid(e, group, "m_GroupID")?))
}

fn row(state: &State, key: [u32; 4]) -> R<usize> {
    state.ids.iter().position(|v| *v == key)
        .ok_or_else(|| host("missing mixer group row"))
}

pub(super) fn ensure(e: &Engine, vm: &mut Runtime, id: i32) -> R<()> {
    if e.audio()?.mixers.contains_key(&id) {
        return Ok(());
    }
    // Serialized m_OutputGroup can cross asset files. Avoid recursion
    // and don't publish a partial chain if a pointer cannot be resolved.
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    let mut current = id;
    loop {
        if !seen.insert(current) {
            return Err(host("cyclic mixer output routing"));
        }
        let state = State::load(e, vm, current)?;
        let target = props::object_id(e, vm, current, "m_OutputGroup")?
            .map(|group| destination(e, vm, group)).transpose()?;
        pending.push((current, state, target));
        let Some((next, _)) = target else { break };
        if e.audio()?.mixers.contains_key(&next) {
            break;
        }
        current = next;
    }
    let mut audio = e.audio()?;
    let mut resolved = HashMap::new();
    for (owner, mut state, target) in pending.into_iter().rev() {
        if let Some((mix, key)) = target {
            let dest = resolved.get(&mix).or_else(|| audio.mixers.get(&mix))
                .ok_or_else(|| host("missing destination mixer"))?;
            state.output = Some((mix, row(dest, key)?));
        }
        resolved.insert(owner, state);
    }
    audio.mixers.extend(resolved);
    Ok(())
}

pub(in crate::native::bind::audio) fn group_route(e: &Engine, vm: &mut Runtime, group: i32) -> R<Route> {
    let (mix, key) = destination(e, vm, group)?;
    ensure(e, vm, mix)?;
    let audio = e.audio()?;
    Ok((mix, row(&audio.mixers[&mix], key)?))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, MIX, &["get_outputAudioMixerGroup"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        props::get_object(e, vm, id, "m_OutputGroup").map(Some)
    });
    on(vm, e, MIX, &["set_outputAudioMixerGroup"], 1, false, |e, vm, a| {
        let owner = e.world()?.id(&a[0])?;
        ensure(e, vm, owner)?;
        let target = if a[1].is_null() {
            None
        } else {
            let group = e.world()?.id(&a[1])?;
            let target = group_route(e, vm, group)?;
            let audio = e.audio()?;
            let mut route = Some(target);
            for _ in 0..audio.mixers.len() {
                let Some((mix, _)) = route else { break };
                if mix == owner {
                    return Err(host("cyclic mixer output routing"));
                }
                route = audio.mixers.get(&mix).and_then(|m| m.output);
            }
            if route.is_some() {
                return Err(host("cyclic mixer output routing"));
            }
            Some(target)
        };
        // Invalid targets must leave both the visible PPtr and live mix alone.
        props::set_object(e, owner, "m_OutputGroup", &a[1])?;
        e.audio()?.mixers.get_mut(&owner).ok_or_else(|| host("missing source mixer"))?.output = target;
        Ok(None)
    });
}

pub(in crate::native::bind::audio) fn contains(e: &Engine, target: Route, mut route: Option<Route>) -> R<bool> {
    let audio = e.audio()?;
    for _ in 0..audio.mixers.len() {
        let Some((mix, mut group)) = route else { return Ok(false) };
        let Some(s) = audio.mixers.get(&mix) else { return Ok(false) };
        if target.0 == mix {
            for _ in 0..s.groups.len() {
                if group == target.1 {
                    return Ok(true);
                }
                let Some(parent) = s.groups.get(group).and_then(|g| g.parent) else { return Ok(false) };
                group = parent;
            }
            return Err(host("cyclic mixer group hierarchy"));
        }
        route = s.output;
    }
    Ok(false)
}

pub(in crate::native::bind::audio) fn levels(e: &Engine, voice: &Voice) -> R<(f32, f32)> {
    let Some(mut route) = voice.route else { return Ok((1., 1.)) };
    let audio = e.audio()?;
    let mut total = (1., 1.);
    for _ in 0..audio.mixers.len() {
        let Some(s) = audio.mixers.get(&route.0) else { return Ok(total) };
        let (gain, pitch) = group_levels(s, route.1, s.time(e)?)?;
        total.0 *= gain;
        total.1 *= pitch;
        let Some(next) = s.output else { return Ok(total) };
        route = next;
    }
    Err(host("cyclic mixer output routing"))
}
