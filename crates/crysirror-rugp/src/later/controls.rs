// SPDX-License-Identifier: MPL-2.0
//! Pictures, texts and areas to choose that scripts lay on a box by numbers,
//! and how they move.
use super::cells::Cell;
use serde::{Deserialize, Serialize};

/// Neither seen nor chosen.
const HIDDEN: i32 = 8;
const OFF: i32 = 0x100;
/// Numbers from here on mean areas to choose.
const PICKS: i32 = 0x8000;
/// Shown half of the time.
const BLINKS: i32 = 0x4_0000;
/// Its picture fills the second rectangle.
pub(crate) const FILLS: i32 = 0x2000;
const FULL: i32 = 256;
const ONE: i32 = 0x1_0000;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Image,
    Text,
    /// Pictures that follow each other.
    Film,
    Owner,
    Sound,
    /// Others are seen inside of it only.
    Clip,
    Pick,
}

/// What an animation changes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Part {
    Opacity,
    X,
    Y,
    Turn,
    Scale,
    Tilt,
    /// Of the second rectangle.
    Side(usize),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Motion {
    part: Part,
    amount: i32,
    time: i32,
    easing: i32,
    delay: i32,
    flags: i32,
    /// The amount is where it ends, not how far it goes.
    target: bool,
    /// When it began, and how much of it was done.
    since: Option<u64>,
    done: i32,
}
impl Motion {
    fn endless(&self) -> bool {
        self.flags & 0x8000 != 0
    }
}

/// How far a motion is at a time, both from 0 to 1.
fn ease(kind: i32, t: f64) -> f64 {
    use std::f64::consts::PI;
    match kind {
        1 => ((t + 1.0) - (1.0 - t).powi(2)) / 2.0,
        2 => 1.0 - (1.0 - t).powi(2),
        4 => 1.0 - (1.0 - t).powi(4),
        0x11 => t * (t + 1.0) / 2.0,
        0x12 => t * t,
        0x14 => t.powi(4),
        0x20 => (PI * t / 2.0).sin(),
        0x21 => (PI * t).sin(),
        0x22 => (2.0 * PI * t).sin(),
        0x30 => 1.0 - (PI * t / 2.0).cos(),
        0x31 => (1.0 - (PI * t).cos()) / 2.0,
        0x32 => (1.0 - (2.0 * PI * t).cos()) / 2.0,
        _ => t,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Control {
    pub id: i32,
    pub kind: Kind,
    /// What is smaller lies over the others.
    pub order: i32,
    pub parent: i32,
    pub flags: i32,
    pub look: i32,
    /// Where it can be chosen, and where it is seen.
    pub rect: [i32; 4],
    pub shown: [i32; 2],
    pub second: [i32; 4],
    pub text: String,
    /// Normal, chosen, pressed and forbidden.
    pub pictures: [Cell; 4],
    pub colours: [i32; 2],
    pub scale: i32,
    pub turn: i32,
    pub tilt: i32,
    pub opacity: i32,
    pub since: u64,
    pub size: i32,
    pub font: i32,
    pub style: i32,
    /// Shown, or played, while this is chosen.
    pub friends: [i32; 4],
    /// Areas to go to by keys.
    pub ways: [i32; 2],
    motions: Vec<Motion>,
}
impl Control {
    fn new(id: i32, kind: Kind, order: i32, now: u64) -> Self {
        Self {
            id,
            kind,
            order,
            parent: -1,
            flags: 0,
            look: 0,
            rect: [0; 4],
            shown: [0; 2],
            second: [0; 4],
            text: String::new(),
            pictures: Default::default(),
            colours: [0xFF_FFFF; 2],
            scale: ONE,
            turn: 0,
            tilt: 0,
            opacity: FULL,
            since: now,
            size: 0,
            font: 0,
            style: 0,
            friends: [0; 4],
            ways: [0; 2],
            motions: vec![],
        }
    }
    pub fn visible(&self, now: u64) -> bool {
        self.flags & (HIDDEN | OFF) == 0 && self.opacity > 0 && (self.look & BLINKS == 0 || now & 0x200 == 0)
    }
    fn motion(&mut self, part: Part) -> &mut Motion {
        let at = self.motions.iter().position(|own| own.part == part && own.since.is_none()).unwrap_or_else(|| {
            let (time, easing, delay) = (0, 0, 0);
            self.motions.push(Motion { part, amount: 0, time, easing, delay, flags: 0, target: true, since: None, done: 0 });
            self.motions.len() - 1
        });
        &mut self.motions[at]
    }
    fn aim(&mut self, part: Part, amount: i32, more: i32) {
        let own = self.motion(part);
        (own.amount, own.target) = (amount, more == 0);
    }
    fn part(&mut self, part: Part) -> &mut i32 {
        match part {
            Part::Opacity => &mut self.opacity,
            Part::X => &mut self.shown[0],
            Part::Y => &mut self.shown[1],
            Part::Turn => &mut self.turn,
            Part::Scale => &mut self.scale,
            Part::Tilt => &mut self.tilt,
            Part::Side(i) => &mut self.second[i],
        }
    }
    fn start(&mut self, parts: &[Part], time: i32, now: u64) {
        for part in parts {
            let own = self.motion(*part);
            (own.time, own.since, own.done) = (time, Some(now), 0);
            if std::mem::take(&mut own.target) {
                let amount = own.amount;
                let by = amount - *self.part(*part);
                if let Some(own) = self.motions.iter_mut().rev().find(|own| own.part == *part) {
                    own.amount = by;
                }
            }
        }
    }
    /// Moves on; at no time everything comes to its end.
    fn step(&mut self, now: Option<u64>) {
        let mut motions = std::mem::take(&mut self.motions);
        motions.retain_mut(|own| {
            let Some(since) = own.since else { return true };
            if now.is_none() && own.endless() {
                return true;
            }
            let past = now.map_or(f64::INFINITY, |now| now.saturating_sub(since) as f64 - f64::from(own.delay));
            if past < 0.0 {
                return true;
            }
            let mut t = if own.time <= 0 { 1.0 } else { past / f64::from(own.time) };
            let over = t >= 1.0 && (!own.endless() || own.time <= 0);
            if own.endless() && !over {
                let there_and_back = own.flags & 0x4000 != 0;
                t %= if there_and_back { 2.0 } else { 1.0 };
                t = if t > 1.0 { 2.0 - t } else { t };
            }
            let done = (f64::from(own.amount) * ease(own.easing, t.min(1.0))).round() as i32;
            *self.part(own.part) += done - own.done;
            own.done = done;
            !over
        });
        self.motions = motions;
        self.opacity = self.opacity.clamp(0, FULL);
    }
    fn moving(&self) -> bool {
        self.motions.iter().any(|own| own.since.is_some() && !own.endless())
    }
    fn rest(&mut self) {
        self.motions.clear();
        (self.scale, self.turn, self.tilt, self.opacity) = (ONE, 0, 0, FULL);
    }
}

/// What becomes of a command.
#[derive(Debug, PartialEq)]
pub(crate) enum Done {
    Yes,
    /// A value that was asked for.
    Read(i32),
    /// The program has no such command.
    Unknown,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Controls {
    /// Back to front.
    pub all: Vec<Control>,
    /// The number of the area that is chosen, and whether it is held down.
    pub focus: Option<i32>,
    pub pressed: bool,
    next: i32,
}

impl Controls {
    fn enter(&mut self, own: Control) {
        let at = self.all.iter().position(|other| other.order < own.order).unwrap_or(self.all.len());
        self.all.insert(at, own);
    }
    pub fn get(&self, id: i32) -> Option<&Control> {
        self.all.iter().find(|own| own.id == id)
    }
    /// The places of what a number means; two numbers mean all between them.
    fn meant(&self, id: i32, until: Option<i32>) -> Vec<usize> {
        let is = |own: &Control| match (id, until) {
            (_, Some(until)) => (id..=until).contains(&own.id),
            (-1, _) => own.kind == Kind::Pick,
            (-2, _) => own.kind != Kind::Pick,
            (0, _) => own.kind == Kind::Pick && own.id == PICKS + self.next - 1,
            _ => own.id == id,
        };
        (0..self.all.len()).filter(|at| is(&self.all[*at])).collect()
    }
    pub fn command(&mut self, command: i32, id: i32, value: &Cell, more: i32, now: u64) -> Done {
        let (command, until) = if command >= 0x8000 { (command - 0x8000, Some(more)) } else { (command, None) };
        let n = value.number();
        let made = match command {
            64 | 68 | 69 => Some(Kind::Image),
            65 => Some(Kind::Text),
            66 => Some(Kind::Film),
            67 => Some(Kind::Owner),
            72 => Some(Kind::Sound),
            80 | 81 => Some(Kind::Clip),
            _ => None,
        };
        if let Some(kind) = made {
            let old = self.all.iter().position(|own| own.id == id).map(|at| self.all.remove(at));
            let own = match old.filter(|own| own.kind == kind) {
                // It is the same one again, where it was.
                Some(own) => Control {
                    order: n,
                    parent: -1,
                    colours: [Control::new(id, kind, n, now).colours[0], own.colours[1]],
                    scale: ONE,
                    turn: 0,
                    tilt: 0,
                    opacity: FULL,
                    motions: vec![],
                    ..own
                },
                None => {
                    let flags = HIDDEN | match command { 68 => 0xC0, 69 => 0x10, _ => 0 };
                    Control { flags, ..Control::new(id, kind, n, now) }
                }
            };
            self.enter(own);
            return Done::Yes;
        }
        match command {
            // These name what they change by their value.
            102 => {
                let last = more;
                self.all.iter_mut().filter(|own| (n..=last).contains(&own.id)).for_each(|own| own.parent = id);
                return Done::Yes;
            }
            226 => {
                self.all.iter_mut().filter(|own| (n..=more).contains(&own.id)).for_each(|own| own.step(None));
                return Done::Yes;
            }
            224 => return Done::Yes,
            _ => {}
        }
        let meant = self.meant(id, until);
        if command == 122 {
            let gone: Vec<i32> = meant.iter().map(|at| self.all[*at].id).collect();
            self.all.retain(|own| !gone.contains(&own.id));
            if self.focus.is_some_and(|own| gone.contains(&own)) {
                self.focus = None;
            }
            // Areas are counted anew once there are none.
            if !self.all.iter().any(|own| own.kind == Kind::Pick) {
                self.next = 0;
            }
            return Done::Yes;
        }
        let mut done = Done::Yes;
        for at in &meant {
            done = Self::change(&mut self.all[*at], command, value, more, now);
        }
        if command == 100 {
            self.all.sort_by_key(|own| std::cmp::Reverse(own.order));
        }
        done
    }
    fn change(own: &mut Control, command: i32, value: &Cell, more: i32, now: u64) -> Done {
        use Part::{Opacity, Scale, Side, Tilt, Turn, X, Y};
        let n = value.number();
        let short = i32::from(n as i16);
        match command {
            8 => own.flags |= n,
            12 => own.look |= n,
            30 => return Done::Read(own.rect[2]),
            31 => return Done::Read(own.rect[3]),
            32 | 34 => own.ways[(command as usize - 32) / 2] = n,
            36 => own.flags |= HIDDEN,
            38 => own.flags &= !HIDDEN,
            40 => own.look = own.look & !0x30_0000 | (n & 3) << 20,
            42 | 44 | 46 | 48 => own.friends[(command as usize - 42) / 2] = n,
            100 => own.order = n,
            101 => return Done::Read(own.order),
            104 => own.style = own.style & !(3 << 16) | (n & 3) << 16,
            120 | 121 => own.rest(),
            128 => (own.rect[0], own.shown[0]) = (short, short),
            129 => return Done::Read(own.shown[0]),
            130 => (own.rect[1], own.shown[1]) = (short, short),
            131 => return Done::Read(own.shown[1]),
            132 | 260 => own.rect[2] = short,
            134 | 262 => own.rect[3] = short,
            136 => own.aim(X, n, more),
            138 => own.aim(Y, n, more),
            144 | 146 => own.text = value.text(),
            160 => own.colours[0] = n,
            162 => own.size = n,
            164 => own.font = n,
            166 => own.style = own.style & !0x10FF | n & 0x10FF,
            176 => own.start(&[X, Y], short, now),
            180 => [X, Y].into_iter().for_each(|part| own.motion(part).easing = short),
            184 => [X, Y].into_iter().for_each(|part| own.motion(part).delay = short),
            192 | 193 => own.pictures[0] = value.clone(),
            196 => own.pictures[1] = value.clone(),
            208 => own.opacity = n.clamp(0, FULL),
            210 => own.aim(Opacity, n, more),
            212 => own.start(&[Opacity], short, now),
            214 => own.motion(Opacity).easing = short,
            216 => own.motion(Opacity).delay = short,
            218 => own.motion(Opacity).flags = n & 0xFFFF,
            240 => own.look |= BLINKS,
            244 => own.since = u64::from(n as u32),
            256 => own.rect[0] = short,
            258 => own.rect[1] = short,
            272 | 274 | 276 | 278 => own.second[(command as usize - 272) / 2] = short,
            288 | 290 | 292 | 294 => own.aim(Side((command as usize - 288) / 2), n, more),
            304 => own.start(&[Side(0), Side(1)], short, now),
            306 => own.start(&[Side(2), Side(3)], short, now),
            308 => [0, 1].into_iter().for_each(|i| own.motion(Side(i)).easing = short),
            310 => [2, 3].into_iter().for_each(|i| own.motion(Side(i)).easing = short),
            312 => [0, 1].into_iter().for_each(|i| own.motion(Side(i)).delay = short),
            314 => [2, 3].into_iter().for_each(|i| own.motion(Side(i)).delay = short),
            320 => own.turn = short,
            322 => own.aim(Turn, n, more),
            324 => own.start(&[Turn], short, now),
            326 => own.motion(Turn).easing = short,
            328 => own.motion(Turn).delay = short,
            330 => own.motion(Turn).flags = n & 0xFFFF,
            336 => own.scale = n,
            337 => return Done::Read(own.scale),
            338 => own.aim(Scale, n, more),
            340 => own.start(&[Scale], short, now),
            342 => own.motion(Scale).easing = short,
            344 => own.motion(Scale).delay = short,
            352 => own.colours[0] = n,
            354 => own.colours[1] = n,
            356 => own.tilt = short,
            358 => own.aim(Tilt, n, more),
            360 => own.start(&[Tilt], short, now),
            362 => own.motion(Tilt).easing = short,
            364 => own.motion(Tilt).delay = short,
            _ => return Done::Unknown,
        }
        Done::Yes
    }

    /// Adds an area to choose and returns its number among them.
    pub fn add_pick(&mut self, text: String, rect: [i32; 4], shown: [i32; 2], style: i32, pictures: [Cell; 4], now: u64) -> i32 {
        let mut own = Control::new(PICKS + self.next, Kind::Pick, 0, now);
        (own.text, own.rect, own.style, own.pictures) = (text, rect, style, pictures);
        own.shown = [rect[0] + shown[0], rect[1] + shown[1]];
        self.next += 1;
        self.enter(own);
        self.next - 1
    }
    /// An area by its number or by what its text says, or another control by
    /// its number; nothing means the last area.
    pub fn pick(&mut self, name: &str) -> Option<&mut Control> {
        let last = PICKS + self.next - 1;
        let number = name.parse::<i32>().ok();
        self.all.iter_mut().find(|own| match number {
            _ if name.is_empty() => own.id == last,
            Some(n) if n < 999 => own.id == PICKS + n,
            Some(n) => own.id == n,
            None => own.kind == Kind::Pick && own.text == name,
        })
    }
    /// Takes all areas away.
    pub fn clear_picks(&mut self) {
        self.all.retain(|own| own.kind != Kind::Pick);
        (self.focus, self.pressed, self.next) = (None, false, 0);
    }
    pub fn picks(&self) -> impl DoubleEndedIterator<Item = &Control> {
        self.all.iter().filter(|own| own.kind == Kind::Pick && own.flags & HIDDEN == 0)
    }
    /// The area under a point of the box.
    pub fn hit(&self, [x, y]: [i32; 2]) -> Option<i32> {
        let within = |[left, top, w, h]: [i32; 4]| (left..left + w).contains(&x) && (top..top + h).contains(&y);
        self.picks().rev().find(|own| own.flags & 2 == 0 && within(own.rect)).map(|own| own.id)
    }
    /// The next area for a key, around and around.
    pub fn beside(&self, forward: bool) -> Option<i32> {
        let all: Vec<i32> = self.picks().filter(|own| own.flags & 2 == 0).map(|own| own.id).collect();
        let at = self.focus.and_then(|own| all.iter().position(|other| *other == own));
        let count = all.len();
        let next = match (at, forward) {
            _ if count == 0 => return None,
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        Some(all[next])
    }
    /// Another area is chosen: what belongs to it shows, and what belonged to
    /// the one before does not.
    pub fn look_at(&mut self, focus: Option<i32>) {
        if self.focus == focus {
            return;
        }
        for (id, shows) in [(self.focus, false), (focus, true)] {
            let Some(friends) = id.and_then(|id| self.get(id)).map(|own| own.friends) else { continue };
            for own in self.all.iter_mut().filter(|own| own.id != 0 && friends.contains(&own.id)) {
                own.flags = if shows { own.flags & !HIDDEN } else { own.flags | HIDDEN };
            }
        }
        self.focus = focus;
    }
    pub fn step(&mut self, now: u64) {
        self.all.iter_mut().for_each(|own| own.step(Some(now)));
    }
    pub fn finish(&mut self) {
        self.all.iter_mut().for_each(|own| own.step(None));
    }
    pub fn moving(&self) -> bool {
        self.all.iter().any(Control::moving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(own: &mut Controls, command: i32, id: i32, n: i32, now: u64) -> Done {
        own.command(command, id, &Cell::Number(n), 0, now)
    }

    #[test]
    fn a_control_moves_to_its_target_and_rests() {
        let mut own = Controls::default();
        for (command, n) in [(64, 0), (128, 16), (130, 680), (38, 0), (208, 0), (136, 16), (138, 640), (184, 100), (176, 80), (210, 256), (212, 80)] {
            assert_eq!(send(&mut own, command, 1030, n, 1000), Done::Yes);
        }
        own.step(1040);
        assert_eq!((own.all[0].shown, own.all[0].opacity), ([16, 680], 128));
        own.step(1140);
        assert_eq!((own.all[0].shown, own.all[0].opacity), ([16, 660], 256));
        assert!(own.moving());
        own.step(1200);
        assert_eq!((own.all[0].shown, own.moving()), ([16, 640], false));
        assert_eq!(send(&mut own, 131, 1030, 0, 0), Done::Read(640));
        assert_eq!(send(&mut own, 5000, 1030, 0, 0), Done::Unknown);
    }

    #[test]
    fn relative_and_endless_motions() {
        let mut own = Controls::default();
        send(&mut own, 64, 1, 0, 0);
        send(&mut own, 128, 1, 10, 0);
        own.command(136, 1, &Cell::Number(5), 1, 0);
        send(&mut own, 176, 1, 100, 0);
        own.command(322, 1, &Cell::Number(1000), 1, 0);
        send(&mut own, 330, 1, 0x8000, 0);
        send(&mut own, 324, 1, 100, 0);
        own.step(150);
        assert_eq!((own.all[0].shown[0], own.all[0].turn, own.moving()), (15, 500, false));
        own.finish();
        assert_eq!(own.all[0].turn, 500);
    }

    #[test]
    fn order_numbers_and_ranges() {
        let mut own = Controls::default();
        for (id, order) in [(1024, 5), (1025, 1), (1026, 5)] {
            send(&mut own, 64, id, order, 0);
        }
        assert_eq!(own.all.iter().map(|own| own.id).collect::<Vec<_>>(), [1024, 1026, 1025]);
        own.command(0x8000 + 38, 1024, &Cell::None, 1025, 0);
        assert_eq!(own.all.iter().filter(|own| own.visible(0)).count(), 2);
        send(&mut own, 122, -2, 0, 0);
        assert!(own.all.is_empty());
    }

    #[test]
    fn a_control_made_again_keeps_its_place() {
        let mut own = Controls::default();
        for (command, n) in [(64, 3), (272, 40), (12, FILLS), (208, 9), (64, 0)] {
            send(&mut own, command, 1024, n, 0);
        }
        let same = own.get(1024).unwrap();
        assert_eq!((same.second[0], same.look, same.opacity, same.order), (40, FILLS, 256, 0));
        send(&mut own, 65, 1024, 0, 0);
        assert_eq!(own.get(1024).unwrap().second[0], 0);
    }

    #[test]
    fn areas_are_found_and_show_their_friends() {
        let mut own = Controls::default();
        for x in [0, 100] {
            own.add_pick(String::new(), [x, 0, 50, 50], [0; 2], 0, Default::default(), 0);
            send(&mut own, 64, 1030 + x, 0, 0);
            send(&mut own, 42, 0, 1030 + x, 0);
            own.pick(&(1030 + x).to_string()).unwrap().flags |= HIDDEN;
        }
        assert_eq!((own.hit([120, 10]), own.hit([70, 10])), (Some(0x8001), None));
        own.look_at(own.hit([120, 10]));
        let seen = |id| own.get(id).unwrap().visible(0);
        assert_eq!((seen(1030), seen(1130)), (false, true));
        assert_eq!((own.beside(true), own.beside(false)), (Some(0x8000), Some(0x8000)));
        own.pick("").unwrap().flags |= 2;
        assert_eq!(own.hit([120, 10]), None);
        own.clear_picks();
        assert_eq!(own.all.len(), 2);
    }
}
