// SPDX-License-Identifier: MPL-2.0
//! Counted 31 records belong to the preceding panel (410EF0). Disabled
//! rows consume a record and a map flag even though they have no hit area.
use super::*;
use crate::script::Vars;

pub(super) enum Panel {
    Buttons(super::map_buttons::Buttons),
    Map {
        base: String,
        day: String,
        icons: Vec<(i32, i32)>,
    },
    Tree {
        base: String,
        items: Vec<Node>,
        path: Vec<u8>,
    },
}
pub(super) struct Node {
    path: Vec<u8>,
    caption: String,
    dest: Vec<u8>,
}

impl Menu {
    pub fn panel(op: u8, header: &[u8], lines: &[Vec<u8>], vars: &Vars) -> Result<(Self, usize)> {
        let mut fields = header.split(|&c| c == b',');
        let prefix = fields.next().unwrap();
        let count = prefix
            .get(usize::from(op == 0x2e))
            .and_then(|x| x.checked_sub(20))
            .context("panel count")? as usize;
        ensure!(
            (1..=100).contains(&count) && lines.len() >= count,
            "invalid panel length"
        );
        let base = key(fields.next().context("panel background")?)?;
        let mut rows = vec![];
        let mut panel = if op == 0x2e {
            Panel::Map {
                base,
                day: key(fields.next().context("day badge")?)?,
                icons: vec![],
            }
        } else {
            Panel::Tree {
                base,
                items: vec![],
                path: vec![],
            }
        };
        for (i, row) in lines[..count].iter().enumerate() {
            let [0x31, b'0', b'0', kind, b @ ..] = row.as_slice() else {
                bail!("invalid panel record")
            };
            let enabled = vars.read(format!("$map{i:03}").as_bytes())? != 0;
            match (&mut panel, kind) {
                (Panel::Map { icons, .. }, b'2') => {
                    // 410850: source left, width and horizontal hotspot.
                    const ICONS: [(i32, i32, i32); 15] = [
                        (2, 61, 30),
                        (78, 32, 18),
                        (140, 39, 20),
                        (211, 31, 14),
                        (268, 39, 20),
                        (332, 45, 20),
                        (398, 33, 18),
                        (465, 30, 15),
                        (528, 35, 16),
                        (576, 64, 32),
                        (640, 64, 32),
                        (704, 64, 32),
                        (768, 64, 32),
                        (832, 64, 32),
                        (896, 64, 32),
                    ];
                    let [id, plate, pos @ ..] = b else {
                        bail!("short map row")
                    };
                    let &(sx, w, anchor) = id
                        .checked_sub(21)
                        .and_then(|k| ICONS.get(k as usize))
                        .context("map icon")?;
                    let x = number(part(pos, 0, 3)?, 16)? - anchor;
                    let y = number(part(pos, 3, 3)?, 16)? - 64;
                    ensure!(
                        pos.get(6) == Some(&b',') && pos.len() > 7,
                        "missing map label"
                    );
                    if enabled {
                        rows.push(Row {
                            source: None,
                            rect: [x, y, w, 64],
                            caption: String::new(),
                            dest: pos[7..].to_vec(),
                        });
                        icons.push((sx, i32::from(*plate) - 20));
                    }
                }
                (Panel::Tree { items, .. }, b'1') => {
                    let [a, b, c, _, b',', data @ ..] = b else {
                        bail!("short tree row")
                    };
                    let mut fields = data.splitn(3, |&x| x == b',');
                    let gate = fields.next().unwrap();
                    let caption = text(fields.next().context("tree caption")?)?;
                    let dest = fields.next().context("tree label")?.to_vec();
                    let mut path = vec![];
                    for &n in [a, b, c] {
                        if n == 20 {
                            break;
                        }
                        path.push(n.checked_sub(20).context("tree index")?);
                    }
                    ensure!(!path.is_empty() && !dest.is_empty(), "missing tree node");
                    if enabled && vars.read(gate)? != 0 {
                        items.push(Node {
                            path,
                            caption,
                            dest,
                        })
                    }
                }
                _ => bail!("wrong panel row kind"),
            }
        }
        let mut menu = Self {
            images: None,
            atlas: [800, 600],
            rows,
            focus: Some(0),
            pointer: None,
            panel: Some(panel),
        };
        menu.tree_rows();
        ensure!(!menu.rows.is_empty(), "no selectable SRP panel entries");
        Ok((menu, count))
    }
    fn tree_rows(&mut self) {
        let Some(Panel::Tree { items, path, .. }) = &self.panel else {
            return;
        };
        self.rows.clear();
        for item in items
            .iter()
            .filter(|n| n.path.len() == path.len() + 1 && n.path.starts_with(path))
        {
            let root = i32::from(item.path[0]);
            let x = 170 - 24 * root + 188 * path.len() as i32;
            let y =
                44 + 48 * (root - 1) + 48 * (self.rows.len() as i32) * i32::from(!path.is_empty());
            self.rows.push(Row {
                source: None,
                rect: [x, y, 188, 40],
                caption: item.caption.clone(),
                dest: item.dest.clone(),
            });
        }
        self.focus = Some(0);
    }
    pub(super) fn select(&mut self, index: usize) -> Option<Vec<u8>> {
        if let Some(Panel::Tree { items, path, .. }) = &mut self.panel {
            let next = items
                .iter()
                .filter(|n| n.path.len() == path.len() + 1 && n.path.starts_with(path))
                .nth(index)?;
            if items
                .iter()
                .any(|n| n.path.len() == next.path.len() + 1 && n.path.starts_with(&next.path))
            {
                *path = next.path.clone();
                self.tree_rows();
                return None;
            }
        }
        Some(self.rows[index].dest.clone())
    }
    pub(super) fn back(&mut self) {
        if let Some(Panel::Tree { path, .. }) = &mut self.panel {
            path.pop();
            self.tree_rows();
        }
    }
}
impl Stage {
    pub(super) fn map(&mut self, m: &Menu, base: &str, day: &str, icons: &[(i32, i32)]) {
        self.image(UI, base, FULL);
        self.image(UI + 1, day, [0, 42, 160, 40]);
        for (i, (row, &(sx, plate))) in m.rows.iter().zip(icons).enumerate() {
            let id = UI + 2 + i as u32;
            let [x, y, w, _] = row.rect;
            let selected = m.focus == Some(i);
            self.image(id, "mapselect_charactor", row.rect);
            let v = if selected { 0.25 } else { 0. };
            self.layers.get_mut(&id).unwrap()["uv"] =
                json!([sx as f32 / 960., v, (sx + w) as f32 / 960., v + 0.25]);
            if selected && (1..=17).contains(&plate) {
                let hover = UI + 102;
                self.image(
                    hover,
                    "mapselect_plate",
                    [(x + w / 2 - 80).clamp(0, 640), (y - 40).max(0), 160, 40],
                );
                self.layers.get_mut(&hover).unwrap()["uv"] =
                    json!([0., (plate - 1) as f32 / 17., 1., plate as f32 / 17.]);
            }
        }
    }
}
