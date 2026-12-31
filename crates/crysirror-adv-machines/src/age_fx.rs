// SPDX-License-Identifier: MPL-2.0
//! AGE Xa2Info. Configuration (+510), apply-on-load (+4b5) and the
//! effect attached to an existing source voice have distinct lifetimes.
use super::*;
use crysirror_core::service::{AudioRequest, HostServices, StereoEchoSpec, StereoEffectSpec};

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
enum Setting {
    Echo(StereoEchoSpec),
    Room { wet: u8, diffusion: u8, room: u8 },
}
impl Setting {
    fn request(self, channel: u32) -> AudioRequest {
        match self {
            Self::Echo(e) => AudioRequest::SetEcho {
                channel,
                effect: Some(e),
            },
            Self::Room {
                wet,
                diffusion,
                room,
            } => AudioRequest::SetStereoEffect {
                channel,
                effect: Some(StereoEffectSpec::RoomReverb {
                    wet: f32::from(wet) / 100.,
                    diffusion,
                    room_feet: room,
                }),
            },
        }
    }
    fn kind(self) -> i32 {
        match self {
            Self::Echo(_) => 1,
            Self::Room { .. } => 2,
        }
    }
    fn valid(self) -> bool {
        match self {
            Self::Echo(e) => {
                e.validate().is_ok() && e.delay_ms[0] == e.delay_ms[1] && !e.cross_feedback
            }
            Self::Room {
                wet,
                diffusion,
                room,
            } => wet <= 100 && diffusion <= 15 && (1..=100).contains(&room),
        }
    }

    // SYS4485 500E50 / 5012B0: -1 is a per-field sentinel, not clamp.
    fn parse(op: u32, [wet, param, delay]: [i32; 3]) -> Option<Self> {
        let read = |n: i32, lo, hi, default| {
            if n == -1 {
                Some(default)
            } else {
                (lo..=hi).contains(&n).then_some(n)
            }
        };
        Some(match op {
            0x35a => Self::Echo(StereoEchoSpec {
                // 504ae0 multiplies each integer by a single-precision 0.01.
                wet: read(wet, 0, 100, 50)? as f32 * 0.01,
                feedback: read(param, 0, 100, 50)? as f32 * 0.01,
                delay_ms: [read(delay, 1, 2000, 500)? as f32; 2],
                cross_feedback: false,
            }),
            0x358 => Self::Room {
                wet: read(wet, 0, 100, 100)? as u8,
                diffusion: read(param, 0, 15, 8)? as u8,
                // XAUDIO2FX_REVERB_PARAMETERS.RoomSize receives the
                // original number. The Windows SDK specifies feet.
                room: read(delay, 1, 100, 100)? as u8,
            },
            _ => return None,
        })
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Channel {
    setting: Option<Setting>,
    armed: bool,
    loaded: Option<Setting>,
    // SYS4485 Xa2Info+514 persists independently of effect and fade.
    #[serde(default)]
    pan: i16,
    #[serde(default)]
    loaded_pan: i16,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Effects(BTreeMap<u32, Channel>);
impl Effects {
    pub(super) fn valid(&self) -> bool {
        self.0.iter().all(|(&ch, v)| {
            ch < channels::COUNT as u32
                && (-10000..=10000).contains(&v.pan)
                && (-10000..=10000).contains(&v.loaded_pan)
                && v.setting.is_none_or(Setting::valid)
                && v.loaded.is_none_or(Setting::valid)
        })
    }
    pub(in crate::age) fn set_pan(&mut self, ch: u32, value: i32) {
        if (12..=14).contains(&ch) && (-10000..=10000).contains(&value) {
            self.0.entry(ch).or_default().pan = value as i16;
        }
    }
    pub(crate) fn pan(&self, ch: u32) -> f32 {
        // 505890 stores signed normalized pan; the host uses [0, 1].
        // The mixer supplies the stereo law, not XAudio2's native matrix.
        self.0
            .get(&ch)
            .map_or(0.5, |e| (1. + f32::from(e.loaded_pan) / 10000.) * 0.5)
    }
    pub(super) fn clear(&mut self, ch: u32) {
        // 504700 does not disable the effect on the current voice.
        if let Some(entry) = self.0.get_mut(&ch) {
            entry.setting = None;
        }
    }
    pub(crate) fn will_apply(&self, ch: u32) -> bool {
        self.0
            .get(&ch)
            .is_some_and(|e| e.armed && e.setting.is_some())
    }
    // 5022B0 consumes the byte when a new source is created, even if
    // kind is zero. Restarting the existing resident sample is not a load.
    pub(crate) fn loaded(&mut self, ch: u32) {
        if let Some(e) = self.0.get_mut(&ch) {
            e.loaded_pan = e.pan;
            e.loaded = if std::mem::take(&mut e.armed) {
                e.setting
            } else {
                None
            };
        }
    }
    pub(crate) fn has_loaded(&self, ch: u32) -> bool {
        self.0.get(&ch).is_some_and(|e| e.loaded.is_some())
    }
    pub(crate) fn publish(
        &self,
        h: &mut dyn HostServices,
        client: ClientId,
        ch: u32,
    ) -> Result<bool> {
        if let Some(setting) = self.0.get(&ch).and_then(|e| e.loaded) {
            h.submit_audio(client, setting.request(ch))?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

pub(super) fn step(
    p: &Script,
    s: &mut State,
    op: u32,
    a: [Arg; 11],
    kind: i32,
    n: i32,
) -> Result<Output> {
    ensure!(
        matches!(&p.bytes[..7], b"SYS4472" | b"SYS4482" | b"SYS4485")
            && (op < 0x363 || p.bytes.starts_with(b"SYS4485")),
        "AGE channel effect {op:#x} unavailable on this revision"
    );
    if n < 0 || !(0..=2).contains(&kind) {
        return Ok(Output::Continue);
    }
    let channel = channels::route(kind, n);
    if op == 0x364 {
        // 4524B0: invalid selector skips the write, but a valid
        // selector with no corresponding manager channel writes zero.
        let dest = p.key(a[2], false)?;
        let effect = channel
            .and_then(|ch| s.age.music.fx.0.get(&ch))
            .and_then(|e| e.setting);
        s.put(dest, effect.map_or(0, Setting::kind))?;
        return Ok(Output::Continue);
    }
    let Some(ch) = channel else {
        return Ok(Output::Continue);
    };
    if op == 0x363 {
        let armed = p.num(s, a[2])? > 0;
        s.age.music.fx.0.entry(ch).or_default().armed = armed;
        return Ok(Output::Continue);
    }
    let values = [p.num(s, a[2])?, p.num(s, a[3])?, p.num(s, a[4])?];
    let Some(setting) = Setting::parse(op, values) else {
        eprintln!("AGE {op:#x}: 設定値が有効範囲外です {values:?}");
        return Ok(Output::Continue);
    };
    s.age.music.fx.0.entry(ch).or_default().setting = Some(setting);
    // A valid setter cancels a running fade at the original level.
    Ok(Output::ChannelFade(ch, channels::Command::Cancel))
}

#[cfg(test)]
#[path = "age_fx_tests.rs"]
mod tests;
