// SPDX-License-Identifier: MPL-2.0
//! AGE 4.72 Xa2Info channel fades are separate from the BGM selector.
// The audio worker polls every 30 ms and publishes after >100 ms.
use super::*;

pub(crate) const COUNT: usize = 37;

// Preserve the shared adapter's music and voice channels. The extended
// XAudio2 slots must never stop a voice or change the music gain.
pub(crate) fn sample(n: u32) -> u32 {
    match n {
        11..=32 => n + 4,
        33..=36 => n - 22,
        _ => n,
    }
}
pub(super) fn route(kind: i32, n: i32) -> Option<u32> {
    let n = u32::try_from(n).ok()?;
    match kind {
        0 if n < 37 => Some(sample(n)),
        1 => Some(11),
        2 if n < 3 => Some(12 + n),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Cancel,
    In(u32),
    Out(u32),
}
impl Script {
    pub(in crate::age) fn channel_op(
        &self,
        s: &mut State,
        op: u32,
        a: [Arg; 11],
    ) -> Result<Output> {
        ensure!(
            self.xaudio_tracks(),
            "AGE channel effect unavailable on this revision"
        );
        let kind = self.num(s, a[0])?;
        let number = self.num(s, a[1])?;
        if matches!(op, 0x358 | 0x35a | 0x363 | 0x364) {
            return super::fx::step(self, s, op, a, kind, number);
        }
        let cmd = match op {
            0x35b => Command::Cancel,
            0x35f => Command::In(self.num(s, a[2])? as u32),
            0x360 => Command::Out(self.num(s, a[2])? as u32),
            _ => bail!("invalid AGE fade command"),
        };
        Ok(match route(kind, number) {
            Some(channel) => {
                if cmd == Command::Cancel {
                    s.age.music.fx.clear(channel);
                }
                Output::ChannelFade(channel, cmd)
            }
            None => Output::Continue,
        })
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Channel {
    active: Option<Run>,
    // None is full gain. Keep zero after completion until a new Play.
    gain: Option<f32>,
}
#[derive(Clone, Copy)]
struct Run {
    up: bool,
    duration: u32,
    elapsed: u64,
    last: u64,
}
impl Channel {
    pub(crate) fn running(self) -> bool {
        self.active.is_some()
    }
    pub(crate) fn gain(self) -> f32 {
        self.gain.unwrap_or(1.)
    }
    pub(crate) fn command(&mut self, command: Command, playing: bool) -> bool {
        if !playing {
            *self = Self::default();
            return false;
        }
        let (up, duration) = match command {
            Command::Cancel => {
                if self.active.is_none() {
                    return false;
                }
                *self = Self::default();
                return true;
            }
            Command::In(ms) => (true, ms),
            Command::Out(ms) => (false, ms),
        };
        if duration == 0 || self.running() {
            return false;
        }
        self.active = Some(Run {
            up,
            duration,
            elapsed: 0,
            last: 0,
        });
        if up {
            self.gain = Some(0.);
        }
        up
    }
    pub(crate) fn tick(&mut self, ms: u32, playing: bool) -> bool {
        if !playing {
            *self = Self::default();
            return false;
        }
        let Some(run) = &mut self.active else {
            return false;
        };
        run.elapsed += u64::from(ms);
        // First worker poll at or beyond the end always completes the fade.
        // For a late frame, consume all missed polls in constant time.
        let poll = run.elapsed / 30 * 30;
        if poll >= u64::from(run.duration) {
            self.gain = (!run.up).then_some(0.);
            self.active = None;
            return true;
        }
        let last = poll / 120 * 120;
        if last <= run.last {
            return false;
        }
        run.last = last;
        let amount = if run.up {
            last
        } else {
            u64::from(run.duration) - last
        };
        self.gain = Some(amount as f32 / run.duration as f32);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn route_and_decode_all_channel_operands() -> Result<()> {
        let code = [
            0x35f, 0, 2, 0, 1, 0, 750, 0x360, 0, 0, 0, 12, 0, 240, 0x35b, 0, 1, 0, 999,
        ];
        let n = code.len() as u32;
        let mut bytes = b"SYS4472 ".to_vec();
        for word in [8, 0, 4, 2, 0, 0, 28, 0, n, 0, n, 0, n]
            .into_iter()
            .chain(code)
        {
            bytes.extend(word.to_le_bytes());
        }
        let script = Script::new(bytes)?;
        let mut s = State::default();
        assert!(matches!(
            script.step(&mut s)?,
            Output::ChannelFade(13, Command::In(750))
        ));
        assert!(matches!(
            script.step(&mut s)?,
            Output::ChannelFade(16, Command::Out(240))
        ));
        assert!(matches!(
            script.step(&mut s)?,
            Output::ChannelFade(11, Command::Cancel)
        ));
        assert_eq!(s.pc, n);
        for (kind, n) in [(1, -1), (0, 37), (2, 3), (3, 0)] {
            assert_eq!(route(kind, n), None);
        }
        Ok(())
    }
    #[test]
    fn worker_clock_cancellation_and_silent_completion() {
        let mut f = Channel::default();
        assert!(!f.command(Command::In(1), false));
        assert!(!f.command(Command::In(0), true));
        assert!(f.command(Command::In(480), true));
        assert_eq!(f.gain(), 0.);
        assert!(!f.command(Command::Out(10), true));
        assert!(!f.tick(119, true));
        assert!(f.tick(1, true));
        assert_eq!(f.gain(), 0.25);
        assert!(f.command(Command::Cancel, true));
        assert_eq!(f.gain(), 1.);
        f.command(Command::Out(480), true);
        assert!(f.tick(365, true));
        assert_eq!(f.gain(), 0.25);
        assert!(f.tick(115, true));
        assert!(!f.running());
        assert!(!f.command(Command::Cancel, true));
        assert_eq!(f.gain(), 0.);
        f.command(Command::In(200), true);
        assert!(f.tick(210, true));
        assert_eq!(f.gain(), 1.);
        f.command(Command::Out(1000), true);
        assert!(!f.tick(120, false));
        assert!(!f.running());
        assert_eq!(f.gain(), 1.);
    }
}
