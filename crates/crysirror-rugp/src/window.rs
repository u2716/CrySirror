// SPDX-License-Identifier: MPL-2.0
//! What the window of the messages looks like, and pictures that the player
//! draws itself.
use crate::{
    files::{Answer, Halt},
    machine::Machine,
    model::{Kind, Object},
    stage::HIDDEN,
    talk::{Caret, caret},
};
use crysirror_core::service::HostServices;
use crysirror_runtime::classic::sheet::{Art, Picture, Rect};
use std::{f32::consts::TAU, sync::Arc};

/// Colours of the window above and below.
const ABOVE: [u8; 3] = [0x78, 0x78, 0xFF];
const BELOW: [u8; 3] = [0, 0, 0x50];
/// Steps of the turning triangle, and how far it turns in a millisecond.
const TURNS: u32 = 32;
const TURN: f32 = 1.0 / 512.0;

/// Pictures that a clock shows for the time of the day, a month and a day.
pub(crate) fn dial([time, month, day]: [i32; 3]) -> Vec<String> {
    const MONTHS: [&str; 13] = ["", "jan", "2", "mar", "apr", "5", "6", "7", "aug", "sep", "oct", "11", "dec"];
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    /// Days of the year before a month.
    const BEFORE: [i32; 13] = [0, 365, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    if !(1..=31).contains(&day) || !(0..=12).contains(&month) || !(0..=4).contains(&time) {
        return vec![];
    }
    let mut out = vec![];
    if time > 0 {
        out.push(format!("time_{time}"));
    }
    // The months whose name is a number have no picture of their own.
    let name = MONTHS[month as usize];
    if name.len() == 3 {
        out.push(name.to_owned());
    }
    out.push(DAYS[((BEFORE[month as usize] + day + 4) % 7) as usize].to_owned());
    out.push(day.to_string());
    out
}

impl Machine {
    pub fn first_edges(&self) -> Option<String> {
        if self.first {
            return self.world.class("DataOcean/Frame/L_t.rip").map(|_| "DataOcean/Frame".to_owned());
        }
        let i = self.stage.talk()?;
        match self.world.object(&self.stage.boards[i].key) {
            Some(Object::Frame(own)) => own.edges.as_ref().map(|refer| self.world.key(refer)),
            _ => None,
        }
    }
    /// Its parts: the corners, and the sides above, left, right and below.
    fn parts(&self) -> Option<[String; 8]> {
        let edges = self.edges.as_ref()?;
        if let Some(Object::Edges { parts, .. }) = self.world.object(edges) {
            let mut parts = parts.iter().map(|part| part.as_ref().map(|refer| self.world.key(refer)).unwrap_or_default());
            return Some(std::array::from_fn(|_| parts.next().unwrap_or_default()));
        }
        Some(["L_t", "R_t", "L_b", "R_d", "t", "l", "r", "b"].map(|name| format!("{edges}/{name}.rip")))
    }
    /// What the frame takes on the left, above, on the right and below.
    pub fn inner(&self) -> [i32; 4] {
        if self.edges.is_some() { [6; 4] } else { [4, 22, 4, 4] }
    }
    /// A picture that is drawn by the player, by its name.
    pub fn make(&mut self, h: &mut dyn HostServices, key: &str) -> Answer<Arc<Picture>> {
        let parts: Vec<&str> = key.split(':').collect();
        Ok(match *parts {
            ["@shade", height] => {
                let height: u32 = height.parse()?;
                self.files.made(h, key, || {
                    let mix = |y: u32, n: usize| {
                        let (a, b) = (i64::from(ABOVE[n]), i64::from(BELOW[n]));
                        (a + (b - a) * i64::from(y) / i64::from(height.max(1))) as u8
                    };
                    ([1, height.max(1)], (0..height.max(1)).flat_map(|y| [mix(y, 0), mix(y, 1), mix(y, 2), 128]).collect())
                })?
            }
            ["@caret", kind, step] => {
                let step: u32 = step.parse()?;
                let kind = if kind == "more" { Caret::More } else { Caret::Page };
                self.files.made(h, key, || caret(kind, step as f32 * TAU / TURNS as f32))?
            }
            ["@area", rbx, index, light, alpha] => {
                let (rbx, index) = (rbx.to_owned(), index.parse::<u8>()?);
                let (light, alpha) = (light.parse::<u8>()?, alpha.parse::<u8>()?);
                let Some(map) = self.map(&rbx)? else { return Err(anyhow::anyhow!("no map of {rbx}").into()) };
                self.files.made(h, key, || {
                    let rgba = map.picture.pixels.chunks_exact(4);
                    let rgba = rgba.flat_map(|p| [light, light, light, if p[0] == index { alpha } else { 0 }]);
                    (map.picture.size.map(|n| n as u32), rgba.collect())
                })?
            }
            _ => return Err(Halt::Fail(anyhow::anyhow!("no way to draw {key}"))),
        })
    }

    /// Draws the window for a place. The screen shows it when it is drawn
    /// there the next time.
    pub fn dress(&mut self, h: &mut dyn HostServices, place: Option<Rect>) -> Answer {
        let Some(i) = self.stage.boards.iter().position(|own| own.kind == Kind::Talk) else { return Ok(()) };
        let place = place.unwrap_or(self.stage.boards[i].place);
        let [x, y, w, h_] = place;
        if w <= 0 || h_ <= 0 {
            self.stage.window.clear();
            return Ok(());
        }
        let shade = self.make(h, &format!("@shade:{h_}"))?;
        let mut out = vec![Art { rect: place, ..Art::picture(&shade, [x, y]) }];
        let mut inner = [0; 4];
        if let Some(parts) = self.parts() {
            let mut images = Vec::with_capacity(8);
            for part in &parts {
                images.push(if part.is_empty() { None } else { self.files.image(part)? });
            }
            let size = |i: usize| images[i].as_ref().map_or([0; 2], |own| own.size);
            inner = [size(5)[0], size(4)[1], size(6)[0], size(7)[1]];
            let corners = [size(0), size(1), size(2), size(3)];
            let mut tile = |i: usize, area: Rect| {
                let Some(image) = &images[i] else { return };
                let [tw, th] = image.size;
                let mut top = area[1];
                while top < area[1] + area[3] {
                    let mut left = area[0];
                    while left < area[0] + area[2] {
                        out.extend(Art::picture(&image.picture, [left, top]).cut(area));
                        left += tw.max(1);
                    }
                    top += th.max(1);
                }
            };
            let [a, b, c, d] = corners;
            tile(4, [x + a[0], y, w - a[0] - b[0], inner[1]]);
            tile(7, [x + c[0], y + h_ - inner[3], w - c[0] - d[0], inner[3]]);
            tile(5, [x, y + a[1], inner[0], h_ - a[1] - c[1]]);
            tile(6, [x + w - inner[2], y + b[1], inner[2], h_ - b[1] - d[1]]);
            tile(0, [x, y, a[0], a[1]]);
            tile(1, [x + w - b[0], y, b[0], b[1]]);
            tile(2, [x, y + h_ - c[1], c[0], c[1]]);
            tile(3, [x + w - d[0], y + h_ - d[1], d[0], d[1]]);
        } else if !self.first {
            // Without a frame the window of the second version is bare.
        } else {
            inner = self.inner();
            for side in [[x, y, w, inner[1]], [x, y, inner[0], h_], [x + w - inner[2], y, inner[2], h_], [x, y + h_ - inner[3], w, inner[3]]] {
                out.push(Art::solid(side, [255; 3], 255));
            }
        }
        let text = [x + inner[0], y + inner[1], w - inner[0] - inner[2], h_ - inner[1] - inner[3]];
        self.talk.resize([text[2], text[3]]);
        let step = ((self.now as f32 * TURN / TAU).fract() * TURNS as f32) as u32 % TURNS;
        let triangle = match self.talk.caret {
            Some(own @ (Caret::More | Caret::Page | Caret::Full)) => {
                let kind = if own == Caret::More { "more" } else { "page" };
                Some(self.make(h, &format!("@caret:{kind}:{step}"))?)
            }
            _ => None,
        };
        let caret = |_| triangle.as_ref().map(|picture| Art::picture(picture, [0; 2]));
        out.extend(self.talk.draw(&mut self.fonts, text, self.now, &caret));
        self.stage.window = out;
        Ok(())
    }
    /// The same, and shows it.
    pub fn show_talk(&mut self, h: &mut dyn HostServices) -> Answer {
        let Some(i) = self.stage.talk() else { return Ok(()) };
        match self.dress(h, None) {
            Err(Halt::Wait) => return Ok(()),
            done => done?,
        }
        let own = &self.stage.boards[i];
        if own.style & HIDDEN == 0 {
            self.stage.refresh(i);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_knows_its_days() {
        // The first of January is a Wednesday there.
        assert_eq!(dial([1, 1, 1]), ["time_1", "sat", "1"].iter().map(|s| s.to_string()).fold(vec![], |mut all, own| {
            all.push(own);
            if all.len() == 1 {
                all.push("jan".into());
            }
            all
        }));
        assert_eq!(dial([0, 7, 32]), Vec::<String>::new());
        assert_eq!(dial([0, 7, 31]).len(), 2);
    }
}
