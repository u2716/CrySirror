// SPDX-License-Identifier: MPL-2.0
//! CGameStaffrollScene (2017). The image names are player data, not
//! arguments of CTalkEnd. Resolve them from the mounted PE as data only.
use super::*;

const COUNT: usize = 16;
const LEAD_IN: u32 = 60;
const FADE: u32 = 180;
const ROLL: u32 = LEAD_IN + 2 * FADE;
const PERIOD: u32 = 600 + 60 + 60;
const SKIP: u32 = 120;

#[derive(Serialize, Deserialize)]
pub(super) struct Credits {
    files: Vec<String>,
    sizes: [[i32; 2]; 2],
    transition: u32,
    time: u32,
    scroll: f32,
    skip: Option<u32>,
    final_fade: Option<u32>,
}

impl ContextState {
    pub(crate) fn credit_names(fs: &dyn ClientStorage) -> Result<Vec<String>> {
        let found = player_table(fs, table)?;
        found.context("missing Neko staff roll table in the mounted player")
    }

    pub(crate) fn bind_credits(&mut self, files: Vec<String>, sizes: [[i32; 2]; 2]) -> Result<()> {
        let Some(Modal::Credits(roll)) = &mut self.flags.modal else {
            anyhow::bail!("Neko staff roll images without pending TalkEnd")
        };
        ensure!(roll.files.is_empty(), "duplicate Neko staff roll load");
        ensure!(
            valid_assets(&files, &sizes),
            "invalid Neko staff roll images"
        );
        roll.files = files;
        roll.sizes = sizes;
        Ok(())
    }
}

// 41BE76 through 41BFD9 load the black mask, overlay, logo and scrolling
// sheet. 41CA26 formats the next field with indices 0 through 15. All
// five file strings follow the CP932 diagnostic at a four-byte alignment.
fn table(data: &[u8]) -> Result<Option<Vec<String>>> {
    let marker = b"\x81\x5a\x83\x58\x83\x5e\x83\x62\x83\x74\x83\x8d\x81\x5b\x83\x8b\0";
    let mut matches = data
        .windows(marker.len())
        .enumerate()
        .filter(|(_, s)| *s == marker);
    let Some((i, _)) = matches.next() else {
        return Ok(None);
    };
    ensure!(matches.next().is_none(), "ambiguous staff roll table");
    let mut at = (i + marker.len()).next_multiple_of(4);
    let mut files = Vec::new();
    for _ in 0..5 {
        let bytes = data.get(at..).context("missing staff roll filename")?;
        let n = bytes
            .iter()
            .take(260)
            .position(|b| *b == 0)
            .context("unterminated staff roll filename")?;
        let name = sjis(&bytes[..n])?.replace('\\', "/");
        VfsPath::new(Mount::Asset, &name)?;
        ensure!(
            name.to_ascii_lowercase().ends_with(".bmp"),
            "unexpected staff roll image"
        );
        files.push(name);
        at = (at + n + 1).next_multiple_of(4);
    }
    let format = files.pop().unwrap();
    ensure!(
        format.matches('%').count() == 1 && format.contains("%03d"),
        "invalid staff roll image format"
    );
    files.extend((0..COUNT).map(|i| format.replace("%03d", &format!("{i:03}"))));
    Ok(Some(files))
}

fn valid_assets(files: &[String], sizes: &[[i32; 2]; 2]) -> bool {
    files.len() == 4 + COUNT
        && files.iter().all(|p| VfsPath::new(Mount::Asset, p).is_ok())
        && sizes.iter().flatten().all(|n| (1..=16384).contains(n))
}

impl Credits {
    pub(super) fn new(transition: u32) -> Self {
        Self {
            files: Vec::new(),
            sizes: [[0; 2]; 2],
            transition,
            time: 0,
            scroll: 0.,
            skip: None,
            final_fade: None,
        }
    }
    pub(super) fn valid(&self) -> bool {
        valid_assets(&self.files, &self.sizes)
            && self.transition <= i32::MAX as u32 / 1000
            && self.time <= self.transition + 12500
            && (0.0..3481.0).contains(&self.scroll)
            && self.skip.is_none_or(|t| t <= SKIP)
            && self.final_fade.is_none_or(|t| t <= FADE)
    }

    pub(super) fn tick(&mut self) {
        if self.files.is_empty() {
            return;
        }
        self.time += 1;
        if self.time <= self.transition + ROLL {
            return;
        }
        if let Some(t) = &mut self.skip {
            *t = (*t + 1).min(SKIP);
        }
        if let Some(t) = &mut self.final_fade {
            *t = (*t + 1).min(FADE);
            return;
        }
        // 41C27D waits for both the sheet and the slideshow to finish.
        let ticks = self.time - self.transition - ROLL;
        if self.scroll > 3480. && ticks >= (COUNT as u32 - 1) * PERIOD {
            self.final_fade = Some(0);
        }
        self.scroll += 0.3;
    }

    pub(super) fn input(&mut self, keys: u64) -> bool {
        if self.time >= self.transition + ROLL
            && self.final_fade.is_none()
            && self.skip.is_none()
            && keys & (buttons::MOUSE_LEFT | buttons::MOUSE_RIGHT) != 0
        {
            self.skip = Some(0);
        }
        self.skip == Some(SKIP) || self.final_fade == Some(FADE)
    }

    pub(super) fn draw(&self, layers: &mut Layers, canvas: [u32; 2]) {
        if self.time < self.transition {
            blackout(layers, canvas, self.time, self.transition);
            return;
        }
        let elapsed = self.time - self.transition;
        layers.clear();
        blackout(layers, canvas, 1, 1);
        if self.files.is_empty() || elapsed < LEAD_IN {
            return;
        }
        let scale = canvas[0] as f32 / 1280.;
        let full = [0, 0, 1280, 720];
        let mut put = |z: u32, index: usize, rect: [i32; 4], alpha: u32| {
            let id = 91010 + z;
            let rect = rect.map(|v| (v as f32 * scale) as i32);
            layers.insert(
                id,
                json!({"id":id,"order":[90010+z,0],"rect":rect,
                "paint":{"kind":"image","asset":self.files[index],"tint":[255,255,255,alpha]}}),
            );
        };
        let [lw, lh] = self.sizes[0];
        let logo = [681, 273, lw, lh];
        let ramp = |t: u32, d: u32| t.min(d) * 255 / d;
        if elapsed < ROLL {
            let t = elapsed - LEAD_IN;
            if t >= FADE {
                let a = ramp(t - FADE, FADE);
                put(1, 4, full, a);
                put(2, 1, full, a);
            }
            put(3, 2, logo, ramp(t, FADE));
            return;
        }
        // 41CAA0 holds each slide 600 ticks, fades it out in 60 and
        // fades the next one in over 60. The last slide stays on screen.
        let t = elapsed - ROLL;
        let phase = t % PERIOD;
        let slide = ((t / PERIOD + u32::from(phase >= 660)) as usize).min(COUNT - 1);
        if let Some(fade) = self.final_fade {
            let a = 255 - ramp(fade, FADE);
            put(1, 4 + slide, full, a);
            put(2, 1, full, a);
        } else {
            let opacity = match phase {
                _ if t >= (COUNT as u32 - 1) * PERIOD => 255,
                600..660 => 255 - ramp(phase - 600, 60),
                660.. => ramp(phase - 660, 60),
                _ => 255,
            };
            put(1, 4 + slide, full, opacity);
            let angle = ((t % 240) as f32 * 1.5).to_radians();
            put(2, 1, full, (240. + 15. * angle.cos()) as u32);
            put(3, 2, logo, 255 - ramp(t, FADE));
            let [w, h] = self.sizes[1];
            put(4, 3, [452, (660. - self.scroll) as i32, w, h], 255);
        }
        if let Some(t) = self.skip {
            put(5, 0, full, ramp(t, SKIP));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staff_roll_table_reads_mounted_names_and_rejects_unsafe_or_truncated_fields() -> Result<()> {
        fn build(pattern: &str) -> Vec<u8> {
            let mut data = vec![];
            for s in [
                "〇スタッフロール",
                "bg/black.bmp",
                "obj/frame.bmp",
                "obj/logo.bmp",
                "obj/strip.bmp",
                pattern,
            ] {
                data.extend_from_slice(&encoding_rs::SHIFT_JIS.encode(s).0);
                data.push(0);
                data.resize(data.len().next_multiple_of(4), 0);
            }
            data
        }
        let data = build("obj\\slide%03d.bmp");
        let names = table(&data)?.unwrap();
        assert_eq!(names.len(), 20);
        assert_eq!(&names[4], "obj/slide000.bmp");
        assert_eq!(&names[19], "obj/slide015.bmp");
        assert!(table(&data[..data.len() - 5]).is_err());
        assert!(table(&build("../outside%03d.bmp")).is_err());
        assert!(table(&build("obj/slide%s.bmp")).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires the local 2017 player"]
    fn mounted_player_staff_roll_table() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2017")?)?;
        let pe = crysirror_resource::pe::PeData::parse(&exe)?;
        let data = pe
            .sections()
            .iter()
            .find(|s| s.name.starts_with(b".rdata\0"))
            .unwrap();
        let names = table(pe.rva_slice(data.rva, data.file_size as usize)?)?.unwrap();
        assert_eq!(names.len(), 20);
        assert!(names[19].ends_with("015.bmp"));
        Ok(())
    }
}
