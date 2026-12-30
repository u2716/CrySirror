// SPDX-License-Identifier: MPL-2.0
//! Opening films, credits and the last poem: pictures moved to a song. The
//! program has a routine for each step of these; `film.txt` holds the same
//! steps as lists that this file runs.
//!
//! `#n` names a picture, `$n` a number, both by their place in the native
//! screen object. `clock` is the time since the song began. A step runs once a
//! round until it says `next`.
use crate::{
    files::{Answer, Picture},
    sound::{MUSIC, SOUND},
    stage::{Art, CANVAS, Id},
    transition::Request,
    world::{Screen, World, key},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock},
};

#[derive(Clone, Debug, PartialEq)]
enum Term {
    Atom(String),
    List(Vec<Term>),
}

struct Films {
    steps: HashMap<String, Vec<Term>>,
    /// The time a dot of the credits takes, or 0, and the steps.
    films: HashMap<String, (u64, Vec<String>)>,
}

static FILMS: LazyLock<Films> = LazyLock::new(|| parse(include_str!("film.txt")));

fn parse(text: &str) -> Films {
    let mut films = Films { steps: HashMap::new(), films: HashMap::new() };
    let mut steps = text.split("\nstep ");
    for line in steps.next().unwrap_or_default().lines() {
        let mut words = line.split_whitespace().skip(1).map(str::to_owned);
        if let (Some(name), Some(dot)) = (words.next(), words.next()) {
            films.films.insert(name, (dot.parse().unwrap_or(0), words.collect()));
        }
    }
    for step in steps {
        let (name, body) = step.split_once('\n').unwrap_or((step, ""));
        films.steps.insert(name.trim().to_owned(), terms(body));
    }
    films
}

fn terms(text: &str) -> Vec<Term> {
    let text = text.replace('(', " ( ").replace(')', " ) ");
    let mut open = vec![vec![]];
    for word in text.split_whitespace() {
        match word {
            "(" => open.push(vec![]),
            ")" if open.len() > 1 => {
                let list = open.pop().unwrap_or_default();
                open.last_mut().expect("one is left").push(Term::List(list));
            }
            _ => open.last_mut().expect("one is left").push(Term::Atom(word.to_owned())),
        }
    }
    open.swap_remove(0)
}

/// What a named picture holds: a file, or one colour.
#[derive(Clone)]
enum Held {
    File(Option<Arc<Picture>>),
    Plain(u8),
}

pub(crate) struct Film {
    name: &'static str,
    steps: VecDeque<String>,
    dot: u64,
    held: HashMap<i32, Held>,
    numbers: HashMap<String, i32>,
    began: u64,
    /// What it leaves with.
    end: [i32; 2],
}

/// What a step's end does with the ones after it.
#[derive(PartialEq)]
enum Flow {
    On,
    Return,
}

const CREDITS: i32 = 439;

impl Film {
    pub fn new(name: &'static str, end: [i32; 2]) -> Self {
        let (dot, steps) = FILMS.films.get(name).cloned().unwrap_or_default();
        Self {
            name,
            steps: steps.into(),
            dot,
            held: HashMap::new(),
            numbers: HashMap::new(),
            began: 0,
            end,
        }
    }
    fn number(&self, name: &str) -> i32 {
        self.numbers.get(name).copied().unwrap_or(0)
    }
    fn value(&self, w: &World, term: &Term) -> anyhow::Result<i32> {
        let list = match term {
            Term::Atom(word) => {
                return Ok(match word.as_bytes()[0] {
                    b'$' => self.number(&word[1..]),
                    b'#' => word[1..].parse()?,
                    _ if word == "clock" => w.now.saturating_sub(self.began) as i32,
                    _ => word.parse().map_err(|_| anyhow::anyhow!("film {}: what is {word}?", self.name))?,
                });
            }
            Term::List(list) => list,
        };
        let [Term::Atom(op), terms @ ..] = &list[..] else { anyhow::bail!("film {}: {list:?}", self.name) };
        let values = terms.iter().map(|term| self.value(w, term)).collect::<anyhow::Result<Vec<_>>>()?;
        Ok(match (op.as_str(), &values[..]) {
            ("+", [a, b]) => a + b,
            ("-", [a, b]) => a - b,
            ("^", [a, b]) => a ^ b,
            (">=", [a, b]) => i32::from(a >= b),
            ("<=", [a, b]) => i32::from(a <= b),
            ("==", [a, b]) => i32::from(a == b),
            ("&&", [a, b]) => i32::from(*a != 0 && *b != 0),
            ("pic", [first, each, n]) => first + each * n,
            ("high", [n]) => match self.held.get(n) {
                Some(Held::File(Some(picture))) => picture.size[1],
                Some(Held::Plain(_)) => CANVAS[1],
                _ => 0,
            },
            _ => anyhow::bail!("film {}: no operation {op} of {}", self.name, values.len()),
        })
    }
    fn art(&self, n: i32) -> Option<Art> {
        match self.held.get(&n)? {
            Held::File(picture) => picture.as_deref().map(Art::picture),
            Held::Plain(level) => Some(Art::solid(CANVAS, [*level; 3], 255)),
        }
    }
    fn run(&mut self, w: &mut World, list: &[Term]) -> Answer<Flow> {
        for term in list {
            let Term::List(call) = term else { return Err(anyhow::anyhow!("film {}: {term:?}", self.name).into()) };
            let [Term::Atom(op), terms @ ..] = &call[..] else {
                return Err(anyhow::anyhow!("film {}: {call:?}", self.name).into());
            };
            match (op.as_str(), terms) {
                ("if", [when, then @ ..]) => {
                    let other = Term::Atom("else".into());
                    let (then, or) = match then.iter().position(|term| *term == other) {
                        Some(at) => (&then[..at], &then[at + 1..]),
                        None => (then, &[][..]),
                    };
                    let list = if self.value(w, when)? != 0 { then } else { or };
                    if self.run(w, list)? == Flow::Return {
                        return Ok(Flow::Return);
                    }
                    continue;
                }
                ("set", [Term::Atom(name), value]) => {
                    let value = self.value(w, value)?;
                    self.numbers.insert(name[1..].to_owned(), value);
                    continue;
                }
                ("load", [at, Term::Atom(name)]) => {
                    let at = self.value(w, at)?;
                    let picture = w.picture(&format!("{name}.cpb"))?;
                    self.held.insert(at, Held::File(picture));
                    continue;
                }
                ("end", []) => return Ok(Flow::Return),
                _ => {}
            }
            let values = terms.iter().map(|term| self.value(w, term)).collect::<anyhow::Result<Vec<_>>>()?;
            let layer = |n: i32| -> Id { (1, n) };
            match (op.as_str(), &values[..]) {
                ("fill", [n, level]) => {
                    self.held.insert(*n, Held::Plain(*level as u8));
                    if w.stage.get(layer(*n)).is_some() {
                        w.stage.redraw(layer(*n), self.art(*n).into_iter().collect());
                    }
                }
                ("add", [n, x, y, order]) => {
                    if let Some(art) = self.art(*n) {
                        w.stage.add(layer(*n), [*x, *y], *order, art.size, vec![art]);
                    }
                }
                ("alpha", [n, alpha]) => w.stage.fade(layer(*n), *alpha),
                ("fade", [n, by]) => w.stage.fade_by(layer(*n), *by),
                ("move", [n, x, y]) => w.stage.shift(layer(*n), [*x, *y]),
                ("order", [n, order]) => w.stage.order(layer(*n), *order),
                ("drop", names) => names.iter().for_each(|n| w.stage.remove(layer(*n))),
                ("draw", [n, x, y]) => {
                    if let Some(art) = self.art(*n) {
                        w.stage.blit(art.moved([*x, *y]));
                    }
                }
                ("draw", [n, x, y, top, height]) => match self.held.get(n) {
                    Some(Held::File(Some(picture))) => {
                        w.stage.blit(Art::part(picture, [0, *top, picture.size[0], *height], [*x, *y]));
                    }
                    Some(Held::Plain(level)) => {
                        w.stage.blit(Art::solid([CANVAS[0], *height], [*level; 3], 255).moved([*x, *y]));
                    }
                    _ => {}
                },
                ("turn", [kind, interval, effect]) => {
                    w.turn(Request::new(*kind, [*interval, *effect, 0, 0]));
                }
                ("play", [track]) => {
                    w.sounds.stop(MUSIC, false);
                    w.play_song(&format!("track_{track:02}.ogg"));
                    self.began = w.now;
                }
                ("hush", []) => w.sounds.stop(MUSIC, true),
                ("next", []) => {
                    self.steps.pop_front();
                }
                ("stop", []) => self.steps.clear(),
                _ => return Err(anyhow::anyhow!("film {}: no operation {op} of {}", self.name, values.len()).into()),
            }
        }
        Ok(Flow::On)
    }
    /// Files a step loads, asked for together.
    fn files(list: &[Term], names: &mut Vec<String>) {
        for term in list {
            if let Term::List(list) = term {
                match &list[..] {
                    [Term::Atom(op), _, Term::Atom(name)] if op == "load" => names.push(format!("{name}.cpb")),
                    _ => Self::files(list, names),
                }
            }
        }
    }
    fn round(&mut self, w: &mut World) -> Answer {
        let Some(name) = self.steps.front().cloned() else {
            w.leave(self.end[0], self.end[1]);
            return Ok(());
        };
        if self.dot > 0 && self.number("1432") == 1 && self.value(w, &Term::Atom("clock".into()))? >= self.number("1433") {
            w.stage.shift((1, CREDITS), [0, -1]);
            *self.numbers.entry("1433".into()).or_default() += self.dot as i32;
            *self.numbers.entry("1434".into()).or_default() -= 1;
        }
        let films: &'static Films = &FILMS;
        let step = films.steps.get(&name).ok_or_else(|| anyhow::anyhow!("film {}: no step {name}", self.name))?;
        let mut names = vec![];
        Self::files(step, &mut names);
        // Files are there before anything changes, so a step never runs half.
        w.need(&names.iter().map(String::as_str).collect::<Vec<_>>())?;
        self.run(w, step)?;
        Ok(())
    }
    /// Goes to the last step, which ends it.
    fn skip(&mut self) {
        let last = self.steps.len().saturating_sub(1);
        self.steps.drain(..last);
    }
}

impl Screen for Film {
    fn create(&mut self, _: &mut World) -> Answer {
        Ok(())
    }
    fn tick(&mut self, w: &mut World) -> Answer {
        // The native loop turns faster than a step's clock; steps that are
        // late run several times until they are not.
        for _ in 0..64 {
            let before = (self.steps.len(), self.numbers.clone());
            self.round(w)?;
            if w.turning() || w.ask.is_some() || before == (self.steps.len(), self.numbers.clone()) {
                break;
            }
        }
        Ok(())
    }
    fn click(&mut self, _: &mut World) -> Answer {
        self.skip();
        Ok(())
    }
    fn key(&mut self, _: &mut World, code: i32) -> Answer {
        // Films do not listen to Enter, credits do.
        let enter = code == key::ENTER && (self.dot > 0 || self.name == "poem");
        if enter || matches!(code, key::ESCAPE | key::SPACE) {
            self.skip();
        }
        Ok(())
    }
    fn leave(&mut self, w: &mut World) {
        w.sounds.stop(MUSIC, false);
        w.sounds.stop(SOUND, false);
    }
    fn describe(&self) -> serde_json::Value {
        serde_json::json!({"film": self.name, "step": self.steps.front(), "left": self.steps.len()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_of_the_films_is_there() {
        assert_eq!(FILMS.films.len(), 10);
        for (name, (_, steps)) in &FILMS.films {
            assert!(steps.len() > 10, "{name}");
            for step in steps {
                assert!(!FILMS.steps[step].is_empty(), "{name} {step}");
            }
        }
    }
}
