// SPDX-License-Identifier: MPL-2.0
//! Which screen follows another, and what the chapters open.
use crate::{
    data::at,

    world::{Screen, World, screen},
};

impl World {
    /// Whether halves of chapter `n` are done: one of those asked about, or
    /// with `all` both. The second story counts from ten.
    pub fn done(&self, second: bool, n: i32, halves: [bool; 2], all: bool) -> bool {
        let base = if second { 10 } else { 0 } + 2 * n - 1;
        let done = [0, 1].map(|i| halves[i as usize] && self.data.chapter(base + i));
        if all { done[0] && done[1] } else { done[0] || done[1] }
    }
    pub fn all_done(&self) -> bool {
        [false, true].into_iter().all(|second| (1..=4).all(|n| self.done(second, n, [true; 2], true)))
    }
    /// Marks a chapter as done. The title it plays, or 0.
    pub fn finish_chapter(&mut self, n: i32) -> i32 {
        let film = match n {
            21 => 6,
            22 => 68,
            23 => 141,
            24 => 172,
            26 => 204,
            27 => 330,
            28 => 389,
            29 => 431,
            _ => 0,
        };
        if (1..32).contains(&n) {
            let chapters = self.data.int(at::CHAPTERS) | 1 << n;
            self.data.set_int(at::CHAPTERS, chapters);
        }
        let (second, half) = match n {
            1..=8 => (0, n),
            11..=18 => (1, n - 10),
            _ => return film,
        };
        let part = (half - 1) / 2;
        let (base, flag) = (10 * second + 2 * part + 1, 52 + 20 * second + 3 * part);
        if self.data.chapter(base) {
            self.data.set_flag(flag, 1);
        }
        if self.data.chapter(base + 1) {
            self.data.set_flag(flag + 1, 1);
            if part < 3 {
                self.data.set_flag(flag + 2, 1);
            }
        }
        0
    }
    /// The scenario a chapter starts with; a negative number is a title.
    fn start_chapter(&self, n: i32, second: bool) -> i32 {
        let seen = |a: i32, b: i32| self.data.seen_scenario(a) && self.data.seen_scenario(b);
        let half = |i: usize| self.done(second, n, [i == 0, i == 1], false);
        let pair = |first: i32, film: i32| {
            if seen(first, first + 1) { film } else { first + i32::from(half(1)) }
        };
        match (second, n) {
            (true, 1) if half(0) => -26,
            (true, 1) => 328,
            (true, 2) => pair(386, -27),
            (true, 3) => pair(428, -28),
            (true, 4) if !half(0) && !half(1) => 464,
            (true, 4) if seen(464, 464) => -29,
            (true, 4) => 428,
            (false, 1) if half(0) => -21,
            (false, 1) => 66,
            (false, 2) => pair(138, -22),
            (false, 3) => pair(169, -23),
            (false, 4) if !half(0) && !half(1) => 202,
            (false, 4) if seen(202, 202) => -24,
            (false, 4) => 169,
            _ => 0,
        }
    }

    fn begin_story(&mut self) -> (i32, [i32; 2]) {
        self.sounds.stop_all();
        self.new_game();
        (screen::STORY, [0; 2])
    }
    /// What follows when the present screen leaves with two values.
    pub fn follow(&mut self, [a, b]: [i32; 2]) -> anyhow::Result<Option<(i32, [i32; 2])>> {
        use screen::*;
        let title = Some((TITLE, [0; 2]));
        Ok(match self.id {
            LOGO => {
                if self.data.on(at::CLEARED) { title } else { Some(self.begin_story()) }
            }
            OPENING => {
                self.data.set_byte(at::PROLOGUE_SEEN, 1);
                let scenario = self.finish_chapter(a);
                self.data.set_half(at::SCENARIO, scenario);
                self.data.set_int(at::RECORD, 0);
                Some((STORY, [0; 2]))
            }
            OPENING_AGAIN => {
                self.data.set_byte(at::PROLOGUE_SEEN, 1);
                Some((TALES, [0; 2]))
            }
            ENDING => match (a, self.ending_poem(a)) {
                (8 | 18, _) => Some((PAGES, [4, a])),
                (_, 0) => Some((EYECATCH, [a, 0])),
                (_, 3) => None,
                (_, poem) => Some((POEM, [a, poem])),
            },
            PAGES | POEM => Some((EYECATCH, [a, 0])),
            LAST_POEM => Some((LOGO, [0; 2])),
            EYECATCH => {
                self.data.set_half(at::EPISODE, 0);
                self.end_game()?;
                Some(if self.all_done() { (LAST_POEM, [a, 0]) } else { (LOGO, [0; 2]) })
            }
            TITLE => match a {
                STORY => {
                    if self.done(false, 1, [true; 2], false) || self.done(true, 1, [true; 2], false) {
                        Some((ROUTES, [0; 2]))
                    } else {
                        self.sounds.stop(0, true);
                        Some(self.begin_story())
                    }
                }
                0 => None,
                to => Some((to, [0; 2])),
            },
            LOAD => match (a, b) {
                (1, _) => Some((STORY, [1, 1])),
                (_, STORY) => Some((STORY, [1, 0])),
                _ => title,
            },
            SAVE => Some((STORY, [1, 0])),
            GALLERY => if a == 1 { Some((VIEWER, [0; 2])) } else { title },
            VIEWER => Some((GALLERY, [1, 0])),
            MUSIC | FIT => title,
            TALES | EVENTS | EXTRA => match (a, b) {
                (1, -1) => Some((OPENING_AGAIN, [0; 2])),
                (1, scenario) => {
                    self.new_game();
                    self.data.set_half(at::SCENARIO, scenario);
                    Some((self.id + 1, [0; 2]))
                }
                _ => title,
            },
            TALE | EVENT | EXTRA_TALE => match a {
                LOG => Some((LOG, [0; 2])),
                back => {
                    self.data.reset_places();
                    Some((back, [1, 0]))
                }
            },
            ROUTES => {
                if !(1..=4).contains(&a) {
                    return Ok(title);
                }
                self.new_game();
                match self.start_chapter(a, b == 1) {
                    0 => None,
                    film if film < 0 => Some((OPENING, [-film, 0])),
                    scenario => {
                        self.data.set_half(at::SCENARIO, scenario);
                        Some((STORY, [0; 2]))
                    }
                }
            }
            DIARY => if a == 0 { title } else { Some((DIARY_PAGES, [a, b])) },
            DIARY_PAGES => Some((DIARY, [self.with[1], 0])),
            STORY => match a {
                5 => {
                    self.data.reset_places();
                    self.data.set_byte(at::WINDOW_SHOWN, 0);
                    Some(if self.finish_chapter(b) != 0 {
                        (OPENING, [b, 0])
                    } else {
                        match b {
                            3 | 8 | 11 | 18 => (ENDING, [b, 0]),
                            2 | 4 | 6 | 12 | 14 | 16 => (PAGES, [b % 10 / 2, b]),
                            _ => (EYECATCH, [b, 0]),
                        }
                    })
                }
                LOAD | SAVE => Some((a, [STORY, 0])),
                LOG => Some((LOG, [0; 2])),
                _ => title,
            },
            LOG => Some((a, [1, 0])),
            _ => None,
        })
    }
    /// The poem after an ending: 1 or 2, 3 when everything is over.
    fn ending_poem(&self, a: i32) -> i32 {
        match a {
            3 => 2,
            7 | 8 | 17 | 18 if self.all_done() => 3,
            11 => 1,
            _ => 0,
        }
    }
}

/// Makes the screen a number stands for.
pub(crate) fn make(w: &World) -> anyhow::Result<Box<dyn Screen>> {
    use crate::screens::*;
    Ok(match w.id {
        screen::LOGO => Box::new(logo::Logo::default()),
        screen::TITLE => Box::new(title::Title),
        screen::LOAD => Box::new(slots::Slots::new(false)),
        screen::SAVE => Box::new(slots::Slots::new(true)),
        screen::LOG => Box::new(history::History::default()),
        screen::STORY | screen::TALE | screen::EVENT | screen::EXTRA_TALE => Box::new(crate::adv::Adv::new()),
        screen::GALLERY => Box::new(gallery::Gallery::default()),
        screen::VIEWER => Box::new(gallery::Viewer::default()),
        screen::MUSIC => Box::new(music::Music::default()),
        screen::EVENTS => Box::new(lists::Events::default()),
        screen::TALES => Box::new(lists::Tales::default()),
        screen::EXTRA => Box::new(lists::Extra),
        screen::ROUTES => Box::new(pairs::Pairs::new(false)),
        screen::DIARY => Box::new(pairs::Pairs::new(true)),
        screen::FIT => Box::new(fit::Fit::default()),
        screen::EYECATCH => Box::new(eyecatch::Eyecatch::default()),
        screen::OPENING => {
            // Two films of each story, and longer ones the second time.
            let film = match w.with[0] {
                23 | 24 => "film23",
                26 | 27 => "film26",
                28 | 29 => "film28",
                _ => "film21",
            };
            Box::new(film::Film::new(film, [w.with[0], 0]))
        }
        screen::OPENING_AGAIN => Box::new(film::Film::new("opening", [0; 2])),
        screen::ENDING => {
            let film = match w.with[0] {
                3 => "chimari",
                8 => "rea",
                11 => "madoka",
                _ => "rio",
            };
            Box::new(film::Film::new(film, w.with))
        }
        screen::LAST_POEM => Box::new(film::Film::new("poem", w.with)),
        screen::POEM => Box::new(reader::Reader::poem(w.with[1] == 1, w.with)),
        screen::PAGES => Box::new(reader::Reader::diary(w.with[0], w.with[1] > 10, [w.with[1], 0])),
        screen::DIARY_PAGES => Box::new(reader::Reader::diary(w.with[0], w.with[1] == 1, [w.with[1], 0])),
        id => anyhow::bail!("AZ System has no screen {id}"),
    })
}

