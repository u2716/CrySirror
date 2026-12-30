// SPDX-License-Identifier: MPL-2.0
//! Scene operations using the shared image presenter, clock and movie transport.
use super::*;
use crate::{Player, Wait, script::Vars};
use crysirror_core::{
    image_processing::{ImageJob, ImageProcessState},
    path::{Mount, VfsPath},
    service::{MediaPhase, MediaRequest},
};
use crysirror_scene::animation::sample_integer_line;

const MOVIE: u32 = 1;
const OVERLAY: u32 = 62;

pub struct Sequence {
    pub frames: Vec<String>,
    pub size: [i32; 2],
}

// 425920 calls wsprintfA once per frame with a single one-based integer.
fn expand(template: &str, frame: usize) -> Result<String> {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    let mut used = false;
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'%') {
            chars.next();
            out.push('%');
            continue;
        }
        ensure!(!used, "multiple frame placeholders");
        used = true;
        let zero = chars.peek() == Some(&'0');
        let mut width = 0;
        while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
            width = width * 10 + d as usize;
            ensure!(width <= 32, "invalid frame width");
            chars.next();
        }
        let n = match chars.next() {
            Some('d' | 'i' | 'u') => frame.to_string(),
            Some('x') => format!("{frame:x}"),
            _ => bail!("invalid frame template"),
        };
        out.extend(std::iter::repeat_n(
            if zero { '0' } else { ' ' },
            width.saturating_sub(n.len()),
        ));
        out.push_str(&n);
    }
    ensure!(out.len() <= 255, "frame name too long");
    Ok(out)
}

impl Sequence {
    pub fn parse(b: &[u8]) -> Result<Self> {
        let read = |i| number(part(b, i, 3)?, 16);
        let (count, w, h) = (read(0)?, read(3)?, read(6)?);
        ensure!(count > 0 && w > 0 && h > 0, "invalid animation geometry");
        let template = key(&b[9..])?;
        let frames = (1..=count)
            .map(|i| expand(&template, i as usize))
            .collect::<Result<_>>()?;
        Ok(Self {
            frames,
            size: [w, h],
        })
    }
    pub fn show(&self, stage: &mut Stage, ms: u64, interval: u64) -> bool {
        let i = ms / interval;
        if let Some(name) = self.frames.get(i as usize) {
            let [w, h] = self.size;
            stage.image(OVERLAY, name, [0, 600 - h, w, h]);
            false
        } else {
            stage.layers.remove(&OVERLAY);
            true
        }
    }
}

#[derive(Clone)]
pub struct Region {
    pub duration: u64,
    source: Rect,
    target: Rect,
    fade: u8,
}
impl Region {
    pub fn parse(b: &[u8]) -> Result<Self> {
        ensure!(b.len() == 26 && matches!(b[0], 1..=3), "invalid capture");
        let duration = number(&b[1..5], 16)?.try_into()?;
        let v = |i| number(part(b, i, 3)?, 16);
        let (x, y, w, h) = (v(11)?, v(14)?, v(17)?, v(20)?);
        ensure!(
            x >= 0 && y >= 0 && w > 0 && h > 0 && x + w <= 800 && y + h <= 600,
            "capture outside screen"
        );
        let scale = v(23)?;
        ensure!(scale >= 0, "invalid capture zoom");
        let (tw, th) = (w * scale / 100, h * scale / 100);
        let target = [
            v(5)? - 1000 + (w - tw) / 2,
            v(8)? - 1000 + (h - th) / 2,
            tw,
            th,
        ];
        Ok(Self {
            duration,
            source: [x, y, w, h],
            target,
            fade: b[0],
        })
    }
    pub fn show(&self, stage: &mut Stage, path: &str, ms: u64) {
        let [x, y, w, h] = self.source;
        let lerp = |from: i32, to: i32| {
            if ms >= self.duration {
                to
            } else {
                sample_integer_line(ms as i64, 0, from.into(), self.duration as i64, to.into())
                    as i32
            }
        };
        let rect = std::array::from_fn(|i| lerp(self.source[i], self.target[i]));
        let alpha = match self.fade {
            2 => lerp(0, 255),
            3 => lerp(255, 0),
            _ => 255,
        };
        if rect[2] == 0 || rect[3] == 0 || alpha == 0 {
            stage.layers.remove(&11);
            return;
        }
        stage.put(11, rect, json!({"kind":"image","asset":path}));
        let layer = stage.layers.get_mut(&11).unwrap();
        layer["uv"] = json!([
            x as f32 / 800.,
            y as f32 / 600.,
            (x + w) as f32 / 800.,
            (y + h) as f32 / 600.
        ]);
        layer["opacity"] = json!(alpha);
    }
}
impl Stage {
    pub fn capture(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<ImageJob> {
        self.publish(h, id)?;
        Ok(h.begin_layer_prefix_image(id, [800, 600], [UI as i32, 0])?)
    }
    pub fn retire_capture(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        force: bool,
    ) -> Result<()> {
        if let Some(path) = &self.captured
            && (force
                || self
                    .layers
                    .get(&11)
                    .and_then(|l| l["paint"]["asset"].as_str())
                    != Some(path))
        {
            h.release_image_resource(id, path)?;
            self.captured = None;
        }
        Ok(())
    }
    pub fn poll_capture(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        job: &mut ImageJob,
    ) -> Result<bool> {
        let image = match job.poll()? {
            ImageProcessState::Pending => return Ok(false),
            ImageProcessState::Failed(e) => bail!("capture failed: {e}"),
            ImageProcessState::Ready(image) => image,
        };
        self.retire_capture(h, id, true)?;
        self.captured = Some(
            h.publish_image_resource(id, 11, image)?
                .path
                .relative()
                .to_owned(),
        );
        Ok(true)
    }
    // 4174A0: the three character switches live at SYS[120..=122].
    pub fn switch_variant(&mut self, vars: &mut Vars, slot: u8) {
        let flag = vars
            .0
            .entry(("$sys".into(), 119 + usize::from(slot)))
            .or_default();
        *flag = u8::from(*flag == 0);
        if let Some((id, pair)) = &self.variant
            && *id == slot
        {
            let name = pair[usize::from(*flag)].clone();
            if !name.is_empty() {
                self.image(1, &name, FULL);
            }
        }
    }
    pub fn variant(&mut self, b: &[u8], vars: &Vars) -> Result<Option<u64>> {
        let [b'0', b'0', b'2', slot @ 1..=3, mode, b' ', names @ ..] = b else {
            bail!("invalid background switch")
        };
        let mut pair = names.split(|&v| v == b' ');
        let a = key(pair.next().unwrap())?;
        let b = key(pair.next().context("missing alternate background")?)?;
        ensure!(pair.next().is_none(), "too many backgrounds");
        if a == "null" && b == "null" {
            self.variant = None;
            return Ok(None);
        }
        let mut assets = self
            .variant
            .take()
            .map(|(_, assets)| assets)
            .unwrap_or_default();
        for (dst, src) in assets.iter_mut().zip([a, b]) {
            if src != "null" {
                *dst = src;
            }
        }
        let index = usize::try_from(vars.read(format!("$sys{}", 119 + slot).as_bytes())?)?;
        let selected = assets
            .get(index)
            .filter(|s| !s.is_empty())
            .context("missing selected background")?;
        let mut args = vec![*mode];
        args.extend_from_slice(&encoding_rs::SHIFT_JIS.encode(selected).0);
        let ms = self.picture(0x32, &args)?;
        self.variant = Some((*slot, assets));
        Ok(ms)
    }
}
pub(crate) fn movie_path(b: &[u8]) -> Result<VfsPath> {
    // A Windows path separator before 'n' is not a dialogue newline.
    let (name, bad) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(b);
    ensure!(!bad, "bad movie filename");
    Ok(VfsPath::new(Mount::Asset, &name.replace('\\', "/"))?)
}
impl Player {
    pub fn movie(&mut self, h: &mut dyn HostServices, b: &[u8]) -> Result<()> {
        let path = movie_path(b)?;
        for i in 0..4 {
            self.audio.stop(h, i, 0.)?;
        }
        self.music = None;
        let texture = h.media_request(
            self.id,
            MediaRequest::Play {
                id: MOVIE,
                asset: path.relative().into(),
                looping: false,
                audio: true,
                gain: 1.,
            },
        )?;
        self.wait = Wait::Movie(texture.relative().into());
        Ok(())
    }
    pub fn poll_movie(&mut self, h: &mut dyn HostServices, skip: bool) -> Result<()> {
        let Wait::Movie(path) = &self.wait else {
            unreachable!()
        };
        let info = h.media_info(self.id, MOVIE)?;
        if !skip && matches!(info.phase, MediaPhase::Loading | MediaPhase::Playing) {
            if info.published_frames > 0 {
                self.stage
                    .put(OVERLAY, FULL, json!({"kind":"image","asset":path}));
            }
            return Ok(());
        }
        self.stage.layers.remove(&OVERLAY);
        self.stage.publish(h, self.id)?;
        h.media_request(self.id, MediaRequest::Remove { id: MOVIE })?;
        self.wait = Wait::Run;
        ensure!(info.phase != MediaPhase::Failed, "movie decoding failed");
        Ok(())
    }
}
