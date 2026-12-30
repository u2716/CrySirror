// SPDX-License-Identifier: MPL-2.0
//! 41FEC0 reads four x0 vectors. 412E70 displays two banks of thumbnails
//! in three columns. 45A8F0 calls each selected scene in order and writes
//! the queue state to its A operand before transferring control.
use super::*;
use crysirror_core::service::EngineQuery;
use crysirror_resource::io::read_all_checked;
use serde_json::Value;
use std::collections::VecDeque;
const ROOT: u32 = 0x5000;
const START: u32 = ROOT + 101;
const BACK: u32 = ROOT + 102;

pub(super) struct Library {
    images: Vec<i32>,
    scenes: Vec<i32>,
    variables: Vec<i32>,
}
impl Library {
    pub fn parse(d: &[u8]) -> Result<Self> {
        ensure!(
            d.len() <= 65536 && d.len().is_multiple_of(4),
            "invalid x0 size"
        );
        let mut it = d.as_chunks::<4>().0.iter().copied().map(i32::from_le_bytes);
        let mut read = || -> Result<Vec<i32>> {
            let n = usize::try_from(it.next().context("missing x0 count")?)?;
            ensure!(n <= it.len(), "short x0 list");
            Ok(it.by_ref().take(n).collect())
        };
        let images = read()?;
        let scenes = read()?;
        let variables = read()?;
        let params = read()?;
        ensure!(
            it.len() == 0
                && (1..=100).contains(&scenes.len())
                && scenes.len() == variables.len()
                && images.len() == 15 + 2 * scenes.len()
                && params.len() == 3,
            "invalid x0 layout"
        );
        ensure!(
            images.iter().chain(&scenes).all(|&i| i >= 0),
            "negative x0 ID"
        );
        Ok(Self {
            images,
            scenes,
            variables,
        })
    }
    pub fn len(&self) -> usize {
        self.scenes.len()
    }
}

pub(super) struct Gallery {
    library: Library,
    pictures: String,
    selected: Vec<usize>,
}
impl Gallery {
    fn enabled(&self, n: usize, vars: &Vars) -> bool {
        self.library
            .variables
            .get(n)
            .is_some_and(|&address| vars.value(script::Arg::Address(address)) != 0)
    }
    fn toggle(&mut self, n: usize, vars: &Vars) {
        if !self.enabled(n, vars) {
            return;
        }
        if let Some(i) = self.selected.iter().position(|&x| x == n) {
            self.selected.remove(i);
        } else if self.selected.len() < 6 {
            self.selected.push(n)
        }
    }
    fn queue(&self, vars: &Vars) -> VecDeque<i32> {
        self.selected
            .iter()
            .filter(|&&n| self.enabled(n, vars))
            .map(|&n| self.library.scenes[n])
            .collect()
    }
    pub fn draw(
        &self,
        h: &mut dyn HostServices,
        id: ClientId,
        vars: &Vars,
        [w, height]: [u32; 2],
    ) -> Result<()> {
        let mut ops = vec![
            json!({"op":"put","widget":{"id":ROOT,"kind":"panel","rect":[0,0,w,height],"modal":true,
            "key_events":[{"buttons":buttons::ESCAPE|buttons::MOUSE_RIGHT,"event":"back"}],"key_event_scope":true}}),
        ];
        let cw = (w / 3).max(1);
        let footer = (height / 10).max(1);
        let count = self.library.len();
        let rh = ((height - footer) / (count as u32).div_ceil(3)).max(1);
        for i in 0..count {
            let selected = self.selected.iter().position(|&x| x == i);
            let rect = [i as u32 % 3 * cw, i as u32 / 3 * rh, cw, rh];
            let enabled = self.enabled(i, vars);
            let mut spec = json!({"id":ROOT+1+i as u32,"parent":ROOT,"kind":"button","rect":rect,
                "text":selected.map(|v|(v+1).to_string()).unwrap_or_default(),"font":"default",
                "enabled":enabled,"activate_on_press":true});
            if enabled {
                let number = self.library.images[15 + i + usize::from(selected.is_some()) * count];
                let path = VfsPath::new(Mount::Asset, &format!("{}/{number}.png", self.pictures))?;
                spec["bitmap"] = json!({"asset":path.relative()});
            }
            ops.push(json!({"op":"put","widget":spec}));
        }
        for (button, text, left) in [(START, "Play", 0), (BACK, "Back", w / 2)] {
            ops.push(json!({"op":"put","widget":{"id":button,"kind":"button","parent":ROOT,"text":text,
                "font":"default","rect":[left,height-footer,(w/2).max(1),footer],"activate_on_press":true}}));
        }
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":ops}))?)?;
        Ok(())
    }
    pub fn update(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        vars: &Vars,
        canvas: [u32; 2],
    ) -> Result<Option<VecDeque<i32>>> {
        let events: Vec<Value> =
            serde_json::from_slice(&h.query_engine(id, EngineQuery::UiSubtreeEvents(ROOT))?)?;
        for event in events {
            let button = match event["kind"].as_str() {
                Some("back") => BACK,
                Some("activate") => u32::try_from(
                    event["widget"]["id"]
                        .as_u64()
                        .context("bad gallery activation")?,
                )?,
                _ => continue,
            };
            match button {
                START | BACK => {
                    h.submit_engine(
                        id,
                        1,
                        &serde_json::to_vec(&json!({"ui":[{"op":"remove","id":ROOT}]}))?,
                    )?;
                    return Ok(Some(if button == START {
                        self.queue(vars)
                    } else {
                        VecDeque::new()
                    }));
                }
                n if n > ROOT && n < START => {
                    self.toggle((n - ROOT - 1) as usize, vars);
                    self.draw(h, id, vars, canvas)?;
                }
                _ => bail!("unknown gallery control"),
            }
        }
        Ok(None)
    }
}
impl Player {
    pub(super) fn gallery(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let store = h.storage(self.id)?;
        let id = self.config.gallery.context("no x0 gallery")?;
        let pictures = self.config.picture_root()?.to_owned();
        let picture_ids = self.picture_ids.clone();
        let path = VfsPath::new(Mount::Asset, &format!("{}/{id}.dat", self.config.scripts))?;
        self.state = State::PreparingGallery(self.pool.spawn(move |cancel| {
            let d = read_all_checked(store.open_asset(&path)?.as_ref(), 65536, &|| cancel.check())?;
            let mut library = Library::parse(&d)?;
            for number in &mut library.images {
                *number = stage::picture_id(&picture_ids, *number)?;
            }
            Ok(Gallery {
                library,
                pictures,
                selected: vec![],
            })
        })?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_order_capacity_and_disabled_buttons() -> Result<()> {
        let mut g = Gallery {
            library: Library {
                images: vec![],
                scenes: (10..18).collect(),
                variables: (0..8).collect(),
            },
            pictures: String::new(),
            selected: vec![],
        };
        let mut vars = Vars::default();
        for i in 1..8 {
            vars.set(i, 1)?;
        }
        for i in 0..8 {
            g.toggle(i, &vars);
        }
        assert_eq!(g.queue(&vars), VecDeque::from([11, 12, 13, 14, 15, 16]));
        g.toggle(2, &vars);
        g.toggle(7, &vars);
        vars.set(5, 0)?;
        assert_eq!(g.queue(&vars), VecDeque::from([11, 13, 14, 16, 17]));
        Ok(())
    }
}
