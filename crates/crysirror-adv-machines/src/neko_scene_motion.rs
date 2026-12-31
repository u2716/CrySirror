// SPDX-License-Identifier: MPL-2.0
//! 4AB0A0 / 4DF4AF and 4E3D42 install the same type of frame program.
//! 2007's parser at 5B22E3 and 2017's at 50479B recognize the position,
//! rotation, brightness and scale families. Scale uses 65535 for unit
//! scale. Timing is in update ticks.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
enum Property {
    X,
    Y,
    Bright,
    ScaleX(Option<i32>),
    ScaleY(Option<i32>),
    Scale([Option<i32>; 2]),
    Rotate([Option<i32>; 2]),
    ChangeSprite,
    RandomX,
    RandomY,
}
#[derive(Clone, Serialize, Deserialize)]
struct Segment {
    property: Property,
    start: i32,
    duration: i32,
    quadratic: bool,
    from: i32,
    to: i32,
}
// 2017 Frame uses the CRT stream (61E6A5), not the MT generator
// used by particle systems. Keep a single stream for scene and bust rows.
#[derive(Serialize, Deserialize)]
pub(super) struct FrameRandom(u32);

impl Default for FrameRandom {
    fn default() -> Self {
        Self(1)
    }
}

impl FrameRandom {
    fn sample(&mut self, low: i32, high: i32) -> i32 {
        self.0 = self.0.wrapping_mul(214013).wrapping_add(2531011);
        let span = high.wrapping_sub(low) as u32;
        low.wrapping_add((((self.0 >> 16) & 0x7fff) % span) as i32)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Motion {
    tracks: Vec<Segment>,
    // Saves predating the profile split contain hundredths on both ABIs.
    #[serde(default)]
    whole_pixels: bool,
    tick: i32,
    pub(super) running: bool,
    pub(super) repeat: bool,
}

impl Segment {
    fn sample(&self, tick: i32) -> Option<i32> {
        let elapsed = tick.checked_sub(self.start)?;
        let duration = self.duration.saturating_abs().max(1);
        if !(0..=duration).contains(&elapsed) {
            return None;
        }
        // 472053, 47212D, 472167 and 4721D1. The sign reverses
        // quadratic easing; linear interpolation divides towards zero.
        if elapsed == duration {
            return Some(self.to);
        }
        if elapsed == 0 {
            return Some(self.from);
        }
        if !self.quadratic {
            return Some(
                self.from
                    .wrapping_add(self.to.wrapping_sub(self.from).wrapping_mul(elapsed) / duration),
            );
        }
        let (base, end, x) = if self.duration < 0 {
            (self.to, self.from, duration - elapsed)
        } else {
            (self.from, self.to, elapsed)
        };
        // 420A29/420AAB and 47218E/4721EC use signed 32-bit IMUL
        // before loading the squares onto the x87 stack.
        let denominator = duration.wrapping_mul(duration);
        let q = end.wrapping_sub(base) as f64 / f64::from(denominator);
        Some((base as f64 + q * f64::from(x.wrapping_mul(x))) as i32)
    }

    fn apply(&self, sp: &mut Sprite, v: i32, whole_pixels: bool) {
        let position = if whole_pixels { v } else { v / 100 };
        let scale = ((v as f64 * 1000. / 65535.).round() as i32).clamp(1, 16000);
        match self.property {
            Property::ChangeSprite | Property::RandomX | Property::RandomY => unreachable!(),
            Property::X => sp.pose[0] = position.clamp(-65536, 65536),
            Property::Y => sp.pose[1] = position.clamp(-65536, 65536),
            Property::Bright => sp.pose[4] = v.clamp(0, 255),
            Property::Rotate(pivot) => {
                sp.angle = ((v % 102400) as i64 * 360 / 102400) as i32;
                sp.rotate_anchor = pivot;
            }
            Property::Scale(pivot) => {
                sp.pose[2..4].fill(scale);
                sp.scale_anchor = pivot;
            }
            Property::ScaleX(x) => {
                sp.pose[2] = scale;
                sp.scale_anchor[0] = x;
            }
            Property::ScaleY(y) => {
                sp.pose[3] = scale;
                sp.scale_anchor[1] = y;
            }
        }
    }
}

impl Motion {
    pub(super) fn valid(&self, id: i32) -> bool {
        (slot(id).is_ok() || is_bust_slot(id))
            && (1..=4096).contains(&self.tracks.len())
            && self.tick >= 0
            && self.tracks.iter().all(|t| {
                let d = t.duration.saturating_abs().max(1);
                t.start >= 0
                    && t.duration != i32::MIN
                    && t.start.checked_add(d).is_some()
                    && (!t.quadratic || d.wrapping_mul(d) != 0)
                    && match t.property {
                        Property::ChangeSprite => {
                            !self.whole_pixels
                                && t.from == t.to
                                && t.duration == 1
                                && if is_bust_slot(id) {
                                    is_bust_slot(t.to)
                                } else {
                                    slot(t.to).is_ok()
                                }
                        }
                        Property::RandomX | Property::RandomY => {
                            !self.whole_pixels
                                && t.from != t.to
                                && t.duration == 1
                                && t.from.unsigned_abs() <= 65536
                                && t.to.unsigned_abs() <= 65536
                        }
                        _ => true,
                    }
            })
    }

    // 4EB910 clears only +30. 4EB955 instead stops the active program
    // immediately and discards the saved command list.
    pub(super) fn step(
        &mut self,
        sp: &mut Sprite,
        random: &mut FrameRandom,
        id: i32,
        moves: &mut Vec<(i32, i32)>,
    ) -> bool {
        if !self.running {
            return false;
        }
        let mut pending = false;
        let mut current = id;
        for track in &self.tracks {
            if let Some(value) = track.sample(self.tick) {
                match track.property {
                    Property::ChangeSprite => {
                        // 50664D checks the *current* layer on both active ticks.
                        if value != current {
                            moves.push((current, value));
                            current = value;
                        }
                    }
                    Property::RandomX | Property::RandomY => {
                        let axis = usize::from(matches!(track.property, Property::RandomY));
                        sp.pose[axis] = random.sample(track.from, track.to);
                    }
                    _ => track.apply(sp, value, self.whole_pixels),
                }
            }
            pending |= self.tick
                < track
                    .start
                    .saturating_add(track.duration.saturating_abs().max(1));
        }
        if pending {
            self.tick = self.tick.saturating_add(1);
        } else {
            self.running = self.repeat;
            self.tick = 0;
        }
        true
    }

    pub(super) fn parse(id: i32, sp: &Sprite, source: &str, whole_pixels: bool) -> Result<Self> {
        let mut motion = Self {
            whole_pixels,
            ..Self::default()
        };
        let mut end = sp.pose;
        let mut rotation = sp.angle as i64 * 102400 / 360;
        for line in source.split(['\r', '\n']) {
            let line = line.split("//").next().unwrap_or_default();
            let mut fields = line.split([',', ' ', '\t']).filter(|s| !s.is_empty());
            let Some(kind) = fields.next() else { continue };
            let relative = kind.starts_with("relative_");
            let op = kind.strip_prefix("relative_").unwrap_or(kind);
            let value = fields.next().context("missing Neko animation value")?;
            ensure!(motion.tracks.len() < 4096, "Neko animation track budget");
            // 505EDE..506151. These three kinds have their own grammar.
            // The interpolator receives duration 0, normalized to 1 by
            // 472053. 50633E..506367 includes both ends of the interval.
            if !whole_pixels
                && matches!(
                    kind,
                    "change_sprite"
                        | "random_x"
                        | "random_y"
                        | "relative_random_x"
                        | "relative_random_y"
                )
            {
                let mut number = || -> Result<i32> {
                    Ok(fields
                        .next()
                        .context("missing Neko discrete track argument")?
                        .parse()?)
                };
                let (property, start, from, to) = if kind == "change_sprite" {
                    let target = if is_bust_slot(id) {
                        bust_slot(value.parse()?)?
                    } else {
                        slot(value.parse()?)?
                    };
                    (Property::ChangeSprite, number()?, target, target)
                } else {
                    let start = value.parse()?;
                    let (low, high) = if relative {
                        let radius = number()?;
                        // Both 506091 and 506117 read [esp+28] (the running
                        // X position), even on the relative_random_y path.
                        (
                            end[0].checked_sub(radius).context("Frame low overflow")?,
                            end[0].checked_add(radius).context("Frame high overflow")?,
                        )
                    } else {
                        (number()?, number()?)
                    };
                    ensure!(
                        low != high && low.unsigned_abs() <= 65536 && high.unsigned_abs() <= 65536,
                        "invalid Neko random range"
                    );
                    let axis = if op == "random_x" {
                        Property::RandomX
                    } else {
                        Property::RandomY
                    };
                    (axis, start, low, high)
                };
                ensure!(
                    (0..i32::MAX).contains(&start),
                    "invalid Neko discrete start"
                );
                motion.tracks.push(Segment {
                    property,
                    start,
                    duration: 1,
                    quadratic: false,
                    from,
                    to,
                });
                continue;
            }
            let mut pivot = || -> Result<Option<i32>> {
                match fields.next().context("missing Neko animation anchor")? {
                    "center" => Ok(None),
                    x => Ok(Some(x.parse()?)),
                }
            };
            let property = match op {
                "pos_x" => Property::X,
                "pos_y" => Property::Y,
                "bright" => Property::Bright,
                "rotate" => Property::Rotate([pivot()?, pivot()?]),
                "scale" => Property::Scale([pivot()?, pivot()?]),
                "scale_x" => Property::ScaleX(pivot()?),
                "scale_y" => Property::ScaleY(pivot()?),
                _ => anyhow::bail!("unsupported Neko animation channel {kind}"),
            };
            let start = fields
                .next()
                .context("missing animation start")?
                .parse::<i32>()?;
            let duration = fields
                .next()
                .context("missing animation duration")?
                .parse::<i32>()?;
            let quadratic = match fields.next() {
                Some("quadratic") => true,
                // Exact match skips the +4 interpolator assignment in
                // both players. 5B2EDC jumps past 5B2F0B; 503320 and
                // 50495B tag -1, then skip 503350 and 50498B. Neither
                // creates a curve. Reject the whole track program before
                // installation instead of following an invalid pointer.
                Some("bezier") => anyhow::bail!(
                    "invalid Neko Frame {kind}: bezier selects no native interpolator"
                ),
                // All other tokens (including "liner") construct linear.
                _ => false,
            };
            ensure!(
                fields.next().is_none()
                    && start >= 0
                    && duration != i32::MIN
                    && (!quadratic || duration == 0 || duration.wrapping_mul(duration) != 0)
                    && start
                        .checked_add(duration.saturating_abs().max(1))
                        .is_some(),
                "invalid Neko animation timing"
            );
            let (from, to) = match property {
                Property::ChangeSprite | Property::RandomX | Property::RandomY => unreachable!(),
                Property::X | Property::Y | Property::Bright => {
                    let i = match property {
                        Property::X => 0,
                        Property::Y => 1,
                        _ => 4,
                    };
                    let n = value.parse::<i32>()?;
                    let prev = end[i];
                    let target = n
                        .checked_add(if relative { prev } else { 0 })
                        .context("animation target overflow")?;
                    ensure!(
                        i == 4 || target.unsigned_abs() <= 65536,
                        "Neko animation position outside scene"
                    );
                    end[i] = target;
                    // 5B2443/5B2F4D pass pixel integers directly. The
                    // later scene parser (5049CE/505477) scales positions
                    // by 100 *before* the signed displacement division.
                    let multiplier = if i == 4 || whole_pixels { 1 } else { 100 };
                    (
                        prev.saturating_mul(multiplier),
                        target.saturating_mul(multiplier),
                    )
                }
                Property::Rotate(_) => {
                    let prev = rotation;
                    rotation = value.parse::<i32>()? as i64 * 100 + if relative { prev } else { 0 };
                    (i32::try_from(prev)?, i32::try_from(rotation)?)
                }
                Property::Scale(_) | Property::ScaleX(_) | Property::ScaleY(_) => {
                    let i = if matches!(property, Property::ScaleY(_)) {
                        3
                    } else {
                        2
                    };
                    let prev = end[i] as f64 / 1000.;
                    let target = value.parse::<f64>()? + if relative { prev } else { 0. };
                    ensure!(
                        (0.001..=16.).contains(&target),
                        "invalid Neko animation scale"
                    );
                    end[i] = (target * 1000.).round() as i32;
                    if matches!(property, Property::Scale(_)) {
                        end[3] = end[2];
                    }
                    ((prev * 65535.) as i32, (target * 65535.) as i32)
                }
            };
            motion.tracks.push(Segment {
                property,
                start,
                duration,
                quadratic,
                from,
                to,
            });
        }
        ensure!(!motion.tracks.is_empty(), "empty Neko animation");
        Ok(motion)
    }

    // 464E4A..465456 serializes relative XY and absolute scale,
    // rotation and brightness into the ordinary animation language.
    pub(super) fn bust_commands(a: &[i32; 32], prior: &str) -> Result<String> {
        use std::fmt::Write;
        let curve = match a[26] {
            0 => "linear",
            1 => "quadratic",
            // 464EBD..464EDD emits this token only on generated rows.
            // An empty append need not invalidate an existing program.
            2 => "bezier",
            _ => anyhow::bail!("unsupported Neko bust-up interpolation"),
        };
        let mut result = prior.to_owned();
        let timing = format!("{},{},{curve}", a[24], a[25]);
        if a[15] != 0 {
            for (axis, value) in [("x", a[0]), ("y", a[1])] {
                if value != 0 {
                    writeln!(result, "relative_pos_{axis},{value},{timing}")?;
                }
            }
        }
        let anchor = |i: usize| {
            if a[i + 2] == 0 {
                a[i].to_string()
            } else {
                "center".into()
            }
        };
        if a[16] != 0 {
            for (axis, i) in [("x", 3usize), ("y", 4)] {
                writeln!(
                    result,
                    "scale_{axis},{},{},{timing}",
                    a[i] as f64 / 1000.,
                    anchor(i + 2)
                )?;
            }
        }
        if a[17] != 0 {
            writeln!(
                result,
                "rotate,{},{},{},{timing}",
                a[9],
                anchor(10),
                anchor(11)
            )?;
        }
        if a[18] != 0 {
            writeln!(result, "bright,{},{timing}", a[14])?;
        }
        if a[20] != 0 {
            // 4653AF: sprite ID at +54 and start at +60, no curve.
            writeln!(result, "change_sprite,{},{},none,none", a[21], a[24])?;
        }
        ensure!(result.len() <= 65536, "Neko animation text budget");
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(s: &mut State, profile: i32, source: &[u8]) -> Result<Output> {
        let mut node = crate::tests::node(7, 420, 19, b"");
        node[16..20].copy_from_slice(&1i32.to_le_bytes());
        node.truncate(216);
        node.extend_from_slice(&(source.len() as u32).to_le_bytes());
        node.extend_from_slice(source);
        node.resize(node.len() + 31 * 4, 0);
        let mut script = Script::new([NEKO_HEADER, &1u32.to_le_bytes(), &node].concat())?;
        script.weather_base = Some(profile);
        s.pc = 7;
        script.step(s)
    }

    #[test]
    fn frame_integer_displacement_depends_on_the_parser_and_survives_restore() -> Result<()> {
        for (profile, x) in [(101, [10, 10, 9, 8]), (111, [10, 9, 8, 8])] {
            let mut s = State::default();
            s.scene.set_sprite(1, 10, -10);
            frame(
                &mut s,
                profile,
                b"relative_pos_x,-2,0,-3,linear\npos_y,-8,0,3,liner",
            )?;
            for expected in x {
                s.neko.advance(&mut s.scene, 16);
                let pose = s.scene.sprites[&1].pose;
                assert_eq!([pose[0], pose[1]], [expected, -expected], "{profile}");
                s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
            }
        }
        Ok(())
    }

    #[test]
    fn bezier_rejects_the_entire_replacement_without_losing_the_previous_track() -> Result<()> {
        for profile in [101, 111] {
            let mut s = State::default();
            s.scene.set_sprite(1, 2, 0);
            frame(&mut s, profile, b"pos_x,10,0,2,Bezier")?;
            s.neko.advance(&mut s.scene, 16);
            let err = frame(
                &mut s,
                profile,
                b"pos_x,0,0,1,linear\nrelative_pos_y,9,0,1,bezier",
            )
            .err()
            .unwrap();
            assert!(format!("{err:#}").contains("bezier selects no native interpolator"));
            s.neko.advance(&mut s.scene, 16);
            assert_eq!(&s.scene.sprites[&1].pose[..2], &[6, 0]);
            s.neko.advance(&mut s.scene, 16);
            assert_eq!(&s.scene.sprites[&1].pose[..2], &[10, 0]);
        }
        Ok(())
    }

    #[test]
    fn bust_selector_two_is_serialized_only_for_emitted_tracks() -> Result<()> {
        let mut a = [0; 32];
        a[26] = 2;
        a[25] = 4;
        a[15] = 1;
        let prior = "bright,0,0,5,linear\n";
        assert_eq!(Motion::bust_commands(&a, prior)?, prior);
        a[0] = 7;
        let text = Motion::bust_commands(&a, prior)?;
        assert_eq!(text, format!("{prior}relative_pos_x,7,0,4,bezier\n"));
        let mut s = Scene::default();
        s.set_sprite(1, 0, 0);
        assert!(Motion::parse(1, &s.sprites[&1], &text, false).is_err());
        Ok(())
    }

    #[test]
    fn quadratic_frame_uses_the_native_integer_square_before_floating_division() -> Result<()> {
        let mut scene = Scene::default();
        scene.set_sprite(1, 0, 0);
        let sprite = &scene.sprites[&1];
        let motion = Motion::parse(1, sprite, "pos_x,100,0,50000,quadratic", true)?;
        let track = &motion.tracks[0];
        // 50000 squared as a signed dword is -1794967296.
        assert_eq!(track.sample(25000), Some(-34));
        assert_eq!(track.sample(50000), Some(100));
        assert!(Motion::parse(1, sprite, "pos_x,100,0,65536,quadratic", true).is_err());
        Ok(())
    }
}
