// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 446E4C, 44B36C and 44B4E0. The star textures are system
//! assets, not filenames from the FL table.
use super::*;
const INDEX: [usize; 8] = [2, 0, 1, 0, 3, 1, 3, 0];
#[derive(Default)]
pub(crate) struct Stars {
    stars: [Option<(String, [i32; 2], [i32; 2])>; 4],
}
impl Stars {
    pub(crate) fn load(fs: &dyn ClientStorage, roots: &[String]) -> Result<Self> {
        let mut set = Self::default();
        for root in std::iter::once("").chain(roots.iter().map(String::as_str)) {
            let files = fs.list(Mount::Asset, root)?;
            let path = |n: &str| {
                if root.is_empty() {
                    n.to_owned()
                } else {
                    format!("{root}/{n}")
                }
            };
            for (i, star) in set.stars.iter_mut().enumerate() {
                if star.is_some() {
                    continue;
                }
                let name = format!("sys_starwipe0{}.def", i + 1);
                let Some(def) = files.iter().find(|n| n.eq_ignore_ascii_case(&name)) else {
                    continue;
                };
                let raw = fs.open_asset(&VfsPath::new(Mount::Asset, &path(def))?)?;
                let text = sjis(&read_all(raw.as_ref(), 65536)?)?;
                let field = |k: &str| {
                    text.lines()
                        .filter_map(|l| l.split_once('='))
                        .find(|(key, _)| key.trim().eq_ignore_ascii_case(k))
                        .map(|(_, v)| v.trim())
                        .context("invalid PJADV star definition")
                };
                let src = field("src")?;
                let Some(asset) = files.iter().find(|n| n.eq_ignore_ascii_case(src)) else {
                    continue;
                };
                let asset = path(asset);
                let size = crate::neko::size(fs, &asset)?;
                *star = Some((
                    asset,
                    size,
                    [field("xcenter")?.parse()?, field("ycenter")?.parse()?],
                ));
            }
        }
        Ok(set)
    }
    pub(crate) fn bind(&self, layers: &mut Layers) -> Result<()> {
        for (i, index) in INDEX.into_iter().enumerate() {
            let Some(l) = layers.get_mut(&(813020 + i as u32)) else {
                continue;
            };
            let (src, [w, h], [px, py]) = self.stars[index]
                .as_ref()
                .with_context(|| format!("missing PJADV sys_starwipe0{}", index + 1))?;
            let x = l["rect"][0].as_f64().unwrap_or(0.);
            let y = l["rect"][1].as_f64().unwrap_or(0.);
            l["rect"] = json!([x - *px as f64, y - *py as f64, w, h]);
            l["paint"] = json!({"kind":"image","asset":src});
            l["transform"]["pivot_x"] = json!(px);
            l["transform"]["pivot_y"] = json!(py);
        }
        Ok(())
    }
}

fn retain(old: &Layers, out: &mut Layers, base: u32, z: i64, clip: Option<[i32; 4]>) {
    for (&id, src) in old.iter().filter(|(id, _)| picture(**id)) {
        let mut l = src.clone();
        let key = base + id;
        l["id"] = json!(key);
        l["order"][0] = json!(l["order"][0].as_i64().unwrap_or(0).saturating_add(z));
        if let Some(c) = clip {
            l["clip"] = json!(c);
        }
        out.insert(key, l);
    }
}
pub(super) fn star(
    old: &Layers,
    out: &mut Layers,
    canvas: [u32; 2],
    duration: u32,
    t: f64,
    rgb: [u8; 3],
    reverse: bool,
) {
    let [r, g, b] = rgb.map(crysirror_image::color::srgb8_to_linear);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let limits = [-9, 111, 157, 235, 281, 441, 519, 679, 725];
    let sx = canvas[0] as f64 / 1280.;
    let sy = canvas[1] as f64 / 720.;
    let delta = (2560. + duration as f64 * 0.3) * t;
    let alpha = (288. * (1. - t) / 255.).clamp(0., 1.);
    for (i, start) in [1310., -640., 0., -960., -320., 2400., 1440., 2080.]
        .into_iter()
        .enumerate()
    {
        let start = if reverse { 1280. - start } else { start };
        let sign = if start <= 0. { 1. } else { -1. };
        let x = (start + sign * delta) * sx;
        let y = limits[i] as f64 * sy;
        let end = limits[i + 1] as f64 * sy;
        let width = canvas[0] as i32;
        let seam = (x as i32).clamp(0, width);
        let (left, w) = if sign > 0. {
            (seam, width - seam)
        } else {
            (0, seam)
        };
        let top = (y as i32).max(0);
        let h = (end as i32).min(canvas[1] as i32) - top;
        if w > 0 && h > 0 {
            retain(
                old,
                out,
                2000000 + i as u32 * 100000,
                10000,
                Some([left, top, w, h]),
            );
        }
        let strip = duration as f64 * 0.1 * sx * sign;
        for (u, v, a, c) in [
            (x, x - strip, 1., 1.),
            (x - strip, x - 3. * strip, 1., alpha),
            (
                x - 3. * strip,
                if sign > 0. { 0. } else { width as f64 },
                alpha,
                alpha,
            ),
        ] {
            if (u - v) * sign <= 0. {
                continue;
            }
            let base = vertices.len() as u32;
            for (px, py, opacity) in [(u, y, a), (v, y, c), (u, end, a), (v, end, c)] {
                vertices
                    .push(json!({"position":[px,py,0.5,1.],"uv":[0.,0.],"color":[r,g,b,opacity]}));
            }
            indices.extend([0, 1, 2, 2, 1, 3].map(|n| base + n));
        }
        let id = 813020 + i as u32;
        out.insert(id,json!({"id":id,"order":[20001,id],"rect":[x,(y+end)*0.5,1,1],"transform":{"rotate":(sign*delta%360.).to_radians(),"scale_x":sx,"scale_y":sy}}));
    }
    if !vertices.is_empty() {
        let part = json!({"texture":null,"vertices":vertices,"indices":indices});
        out.insert(813010,json!({"id":813010,"order":[20000,0],"rect":[0,0,canvas[0],canvas[1]],"paint":{"kind":"projected_mesh","frame":{"size":canvas,"parts":[part]}}}));
    }
}

// 447A76..448AD6 builds two 128-level ramps, summed at 45A7C6.
pub(super) fn pair(
    old: &Layers,
    out: &mut Layers,
    canvas: [u32; 2],
    duration: u32,
    elapsed: u32,
    a: u32,
    b: u32,
    delay: u32,
) {
    retain(old, out, 300000, -100000, None);
    let span = duration.saturating_sub(delay).max(1);
    let lanes = [(a, elapsed), (b, elapsed.saturating_sub(delay))].map(|(direction, ms)| {
        let axis = usize::from(direction >= 4);
        let len = canvas[axis] as f64;
        let t = ms.min(span) as f64 / span as f64;
        let edge = if direction == 1 {
            128. * t
        } else {
            (len + 128.) * t
        };
        let backwards = matches!(direction, 3 | 5);
        (
            axis,
            edge.trunc(),
            if backwards { len } else { 0. },
            if direction == 1 {
                0.
            } else if backwards {
                -1.
            } else {
                1.
            },
        )
    });
    for (&id, l) in out.iter_mut() {
        if !picture(id) || l["paint"]["kind"] != "image" {
            continue;
        }
        let [x, y, w, h]: [f64; 4] = std::array::from_fn(|i| l["rect"][i].as_f64().unwrap_or(0.));
        if w <= 0. || h <= 0. {
            continue;
        }
        let mut cuts = [vec![0., w], vec![0., h]];
        for (axis, edge, start, sign) in lanes {
            if sign != 0. {
                for d in [edge, edge - 128.] {
                    let point = start + d * sign - [x, y][axis];
                    if point > 0. && point < [w, h][axis] {
                        cuts[axis].push(point);
                    }
                }
            }
        }
        for v in &mut cuts {
            v.sort_by(f64::total_cmp);
            v.dedup();
        }
        let [u, v, r, b]: [f64; 4] =
            std::array::from_fn(|i| l["uv"][i].as_f64().unwrap_or(if i < 2 { 0. } else { 1. }));
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for xx in cuts[0].windows(2) {
            for yy in cuts[1].windows(2) {
                let base = vertices.len() as u32;
                for &py in yy {
                    for &px in xx {
                        let alpha = lanes
                            .iter()
                            .map(|&(axis, edge, start, sign)| {
                                (edge - ([px + x, py + y][axis] - start) * sign).clamp(0., 128.)
                            })
                            .sum::<f64>()
                            .min(255.)
                            / 255.;
                        vertices.push(json!({"position":[px,py,0.5,1.],"uv":[u+(r-u)*px/w,v+(b-v)*py/h],"color":[1.,1.,1.,alpha]}));
                    }
                }
                indices.extend([0, 1, 2, 2, 1, 3].map(|n| base + n));
            }
        }
        let part = json!({"texture":l["paint"]["asset"],"vertices":vertices,"indices":indices});
        l.as_object_mut().unwrap().remove("uv");
        l["paint"] =
            json!({"kind":"projected_mesh","frame":{"size":[w as u32,h as u32],"parts":[part]}});
    }
}
