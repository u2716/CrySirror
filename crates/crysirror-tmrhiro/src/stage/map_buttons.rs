// SPDX-License-Identifier: MPL-2.0
//! 410380 / 410400. Map bits are indexed before disabled rows are removed.
use super::*;
use crate::script::Vars;

pub(super) struct Buttons {
    overlay: String,
    tiles: Vec<(Rect, String)>,
    flags: Vec<usize>,
}
impl Menu {
    pub fn buttons(b: &[u8], vars: &Vars) -> Result<Self> {
        let [count @ 1..=40, _, rest @ ..] = b else {
            bail!("bad map button count")
        };
        let mut records = rest.split(|&v| v == b' ');
        let mut header = records.next().unwrap().split(|&v| v == b',').skip(1);
        let mut name = || key(header.next().context("button menu asset")?);
        let (base, disabled, overlay, hover) = (name()?, name()?, name()?, name()?);
        let mut panel = Buttons {
            overlay,
            tiles: vec![],
            flags: vec![],
        };
        let mut rows = vec![];
        for i in 0..usize::from(*count) {
            let row = records.next().context("button row")?;
            ensure!(row.get(13) == Some(&b',') && row[0] > 0, "button header");
            let rect = gallery::bounds(&row[1..])?;
            let mut fields = row[14..].splitn(2, |&v| v == b',');
            let asset = key(fields.next().unwrap())?;
            let dest = fields
                .next()
                .filter(|d| !d.is_empty())
                .context("button label")?;
            if vars.read(format!("$map{i:03}").as_bytes())? == 0 {
                panel.tiles.push((rect, disabled.clone()));
                continue;
            }
            panel.tiles.push((rect, asset));
            panel.flags.push(i);
            rows.push(Row {
                rect,
                source: Some([(i32::from(row[0]) - 1) * rect[2], 0]),
                caption: String::new(),
                dest: dest.to_vec(),
            });
        }
        ensure!(
            records.next().is_none() && !rows.is_empty(),
            "bad or disabled map menu"
        );
        Ok(Self {
            rows,
            panel: Some(Panel::Buttons(panel)),
            images: Some((base, hover)),
            atlas: [800, 600],
            focus: Some(0),
            pointer: None,
        })
    }
    pub fn consume_flag(&self, vars: &mut Vars) {
        if let (Some(Panel::Buttons(panel)), Some(i)) = (&self.panel, self.focus) {
            vars.0.insert(("$map".into(), panel.flags[i]), 0);
        }
    }
}
impl Stage {
    pub(super) fn button_tiles(&mut self, panel: &Buttons) {
        self.image(UI + 2, &panel.overlay, FULL);
        for (i, (rect, name)) in panel.tiles.iter().enumerate() {
            self.image(UI + 3 + i as u32, name, *rect);
        }
        if let Some(layer) = self.layers.get_mut(&(UI + 1)) {
            layer["order"] = json!([UI + 50, 0]);
        }
    }
}
