// SPDX-License-Identifier: MPL-2.0
//! AudioListener.pause freezes the DSP timeline. Keep the player's wall
//! clock running for sources that explicitly ignore listener suspension.
use super::{Engine, Kind, R, Voice, now, output, props};

pub(super) fn dsp_time(e: &Engine) -> R<f64> {
    let wall = now(e)?;
    let a = e.audio()?;
    Ok(a.listener_held_at.unwrap_or(wall) - a.listener_hold_total)
}

impl Voice {
    pub(super) fn clock(&self, wall: f64) -> f64 {
        self.listener_held_at.unwrap_or(wall)
    }

    fn suspend(&mut self, held: bool, wall: f64) {
        if held {
            self.listener_held_at.get_or_insert(wall);
        } else if let Some(since) = self.listener_held_at.take() {
            let dt = (wall - since).max(0.);
            self.started += dt;
            if let Some(at) = &mut self.paused_at {
                *at += dt;
            }
            if let Some(end) = &mut self.scheduled_end {
                *end += dt;
            }
        }
    }
}

/// Called when starting a new voice, including a source created while
/// suspended. The request begins its own hold at submission, not earlier.
pub(super) fn held(e: &Engine, id: i32) -> R<bool> {
    if !e.audio()?.listener_paused {
        return Ok(false);
    }
    Ok(props::get_num(e, id, "crysirror.ignoreListenerPause", 0.)? == 0.)
}

pub(super) fn refresh(e: &Engine) -> R<()> {
    if !e.audio()?.listener_paused {
        return Ok(());
    }
    let wall = now(e)?;
    // Same order as activate_sources. Read the current flag even when
    // scripts changed ignoreListenerPause during a global suspension.
    let w = e.world()?;
    for (&id, v) in &mut e.audio()?.voices {
        if let Some(Kind::Component(c)) = w.objects.get(&id).map(|o| &o.kind) {
            v.suspend(!output::listener_override(&c.fields, "crysirror.ignoreListenerPause"), wall);
        }
    }
    Ok(())
}

pub(super) fn set(e: &Engine, paused: bool) -> R<()> {
    let wall = now(e)?;
    {
        let mut a = e.audio()?;
        if a.listener_paused == paused {
            return Ok(());
        }
        a.listener_paused = paused;
        if paused {
            a.listener_held_at = Some(wall);
        } else {
            if let Some(since) = a.listener_held_at.take() {
                a.listener_hold_total += (wall - since).max(0.);
            }
            for v in a.voices.values_mut() {
                v.suspend(false, wall);
            }
            return Ok(());
        }
    }
    refresh(e)
}
