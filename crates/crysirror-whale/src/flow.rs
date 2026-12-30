// SPDX-License-Identifier: MPL-2.0
//! The script machine: where it is, its calls and loops, and the commands of
//! the language itself. Those take what they change first.
use crate::{
    expr::{apply, evaluate, place},
    files::{Answer, Halt},
    script::{Book, Command, Line, Script, arguments},
    text,
    value::{Place, Value, Variables, decode, lead},
    world::{Stop, World},
};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeSet, sync::Arc};

/// A place in the scripts: which one, its line and the command there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spot {
    pub script: usize,
    pub line: usize,
    pub command: usize,
}

#[derive(Clone, Debug)]
struct Call {
    back: Spot,
    loops: usize,
    chosen: bool,
}

#[derive(Clone, Debug)]
struct Loop {
    place: Place,
    end: f64,
    step: f64,
    body: Spot,
}

/// Commands passed over until the end of a loop.
#[derive(Clone, Copy, PartialEq)]
enum Skip {
    No,
    /// The loop is over; how many others began since.
    Past(usize),
    /// On to its next round.
    Next(usize),
}

pub(crate) struct Flow {
    pub book: Arc<Book>,
    pub at: Spot,
    calls: Vec<Call>,
    loops: Vec<Loop>,
    /// Whether the conditions here have found one that holds.
    chosen: bool,
    skip: Skip,
    /// Commands defined by scripts.
    defined: BTreeSet<String>,
    /// What the last of them was given.
    given: Vec<Vec<u8>>,
    pub ended: bool,
    /// Lines `getText` and the like work on.
    pub lines: Vec<Vec<u8>>,
    seed: u32,
}

/// Arguments of a native command. What cannot be read counts as missing until
/// it is asked for.
#[derive(Debug, Default)]
pub(crate) struct Args(pub Vec<std::result::Result<Value, String>>);

impl Args {
    pub fn values(values: Vec<Value>) -> Self {
        Self(values.into_iter().map(Ok).collect())
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Counted from one, as the native calls do.
    pub fn get(&self, n: usize) -> Result<Option<&Value>> {
        match self.0.get(n - 1) {
            None => Ok(None),
            Some(Ok(value)) => Ok(Some(value)),
            Some(Err(why)) => bail!("argument {n}: {why}"),
        }
    }
    pub fn int(&self, n: usize) -> Result<i32> {
        Ok(self.get(n)?.map_or(0, Value::int))
    }
    /// A number that may be missing.
    pub fn or(&self, n: usize, usual: i32) -> Result<i32> {
        Ok(match self.get(n)? {
            Some(Value::Text(text)) if text.is_empty() => usual,
            own => own.map_or(usual, Value::int),
        })
    }
    pub fn number(&self, n: usize) -> Result<f64> {
        Ok(self.get(n)?.map_or(0.0, Value::number))
    }
    pub fn text(&self, n: usize) -> Result<Vec<u8>> {
        Ok(self.get(n)?.map_or_else(Vec::new, Value::text))
    }
    pub fn on(&self, n: usize) -> Result<bool> {
        Ok(self.number(n)? != 0.0)
    }
}

/// What a native command gives back.
#[derive(Debug, PartialEq)]
pub(crate) enum Reply {
    Nothing,
    /// Values for the arguments from this one on.
    Out(usize, Vec<Value>),
}

impl Reply {
    pub fn one(n: usize, value: impl Into<Value>) -> Self {
        Self::Out(n, vec![value.into()])
    }
}

impl Flow {
    pub fn new(book: Arc<Book>, seed: u32) -> Self {
        // Names count as soon as a script is read, wherever they are defined.
        let lines = book.scripts.iter().flat_map(|script| &script.lines);
        let commands = lines.filter_map(|line| if let Line::Commands(own) = line { Some(own) } else { None }).flatten();
        let defined = commands.filter(|own| own.name == "defsub").filter_map(|own| own.args.first()).map(|name| decode(name)).collect();
        Self {
            book,
            at: Spot::default(),
            calls: vec![],
            loops: vec![],
            chosen: false,
            skip: Skip::No,
            defined,
            given: vec![],
            ended: false,
            lines: vec![],
            seed: seed | 1,
        }
    }
    pub fn script(&self) -> Arc<Script> {
        self.book.scripts[self.at.script].clone()
    }
    fn enter(&mut self, (script, line): (usize, usize)) {
        self.at = Spot { script, line, command: 0 };
    }
    fn find(&self, label: &[u8]) -> Result<(usize, usize)> {
        self.book.label(label).with_context(|| format!("no label {}", decode(label)))
    }
    pub fn goto(&mut self, label: &[u8]) -> Result<()> {
        let to = self.find(label)?;
        self.enter(to);
        Ok(())
    }
    /// Calls a label and comes back to where the machine is now.
    pub fn gosub(&mut self, label: &[u8]) -> Result<()> {
        ensure!(self.calls.len() < 4096, "labels call each other without end");
        let to = self.find(label)?;
        self.calls.push(Call { back: self.at, loops: self.loops.len(), chosen: self.chosen });
        self.chosen = false;
        self.enter(to);
        Ok(())
    }
    fn back(&mut self) -> Result<()> {
        let call = self.calls.pop().context("nothing to return to")?;
        self.loops.truncate(call.loops);
        self.chosen = call.chosen;
        self.at = call.back;
        Ok(())
    }
    /// Forgets all calls and loops and stands at a place of the story.
    pub fn restart(&mut self, at: (usize, usize)) {
        self.calls.clear();
        self.loops.clear();
        (self.chosen, self.skip) = (false, Skip::No);
        self.enter(at);
    }
    /// Where the outermost call came from.
    pub fn outside(&self) -> Spot {
        self.calls.first().map_or(self.at, |call| call.back)
    }
    pub fn random(&mut self, low: i32, high: i32) -> i32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let width = (i64::from(high) - i64::from(low)).unsigned_abs() + 1;
        (i64::from(low.min(high)) + (u64::from(self.seed) % width) as i64) as i32
    }
    pub fn describe(&self) -> String {
        let (label, line) = self.book.place(self.at.script, self.at.line);
        format!("*{}+{line} (script {} line {}, command {})", decode(&label), self.at.script, self.at.line + 1, self.at.command)
    }
}

/// A variable, and what stands behind its equals sign.
fn declared(arg: &[u8]) -> (&[u8], Option<&[u8]>) {
    let mut at = 0;
    while at < arg.len() {
        match arg[at] {
            b'"' => at += arg[at + 1..].iter().position(|b| *b == b'"').map_or(arg.len(), |n| n + 1),
            b'=' => return (arg[..at].trim_ascii(), Some(arg[at + 1..].trim_ascii())),
            b if lead(b) => at += 1,
            _ => {}
        }
        at += 1;
    }
    (arg, None)
}

fn quoted(arg: &[u8]) -> bool {
    arg.first().is_some_and(|b| b"%$\"'(*+-!".contains(b))
}

impl World {
    pub fn value(&self, arg: &[u8]) -> Result<Value> {
        evaluate(arg, &self.variables).with_context(|| decode(arg))
    }
    fn place(&self, arg: &[u8]) -> Result<Place> {
        place(arg, &self.variables).with_context(|| decode(arg))
    }
    fn store(&mut self, arg: &[u8], value: impl Into<Value>) -> Result<()> {
        let place = self.place(arg)?;
        self.variables.set(&place, value.into());
        Ok(())
    }
    /// Arguments that may be left out.
    fn argument(&self, args: &[Vec<u8>], n: usize) -> Result<Option<Value>> {
        args.get(n).filter(|arg| !arg.is_empty()).map(|arg| self.value(arg)).transpose()
    }
    fn number_or(&self, args: &[Vec<u8>], n: usize, usual: i32) -> Result<i32> {
        Ok(self.argument(args, n)?.map_or(usual, |value| value.int()))
    }
    fn text_of(&self, args: &[Vec<u8>], n: usize) -> Result<Vec<u8>> {
        Ok(self.argument(args, n)?.map_or_else(Vec::new, |value| value.text()))
    }

    /// Runs until something has to be waited for. `false` when so much was
    /// done that the screen should have its turn.
    pub fn run(&mut self) -> Answer<bool> {
        for _ in 0..200_000 {
            if self.flow.ended {
                return Ok(true);
            }
            if self.stop == Stop::Squirrel {
                return Ok(true);
            }
            self.step()?;
        }
        Ok(false)
    }
    fn step(&mut self) -> Answer {
        if self.enter_story()? {
            return Ok(());
        }
        let script = self.flow.script();
        let Some(line) = script.lines.get(self.flow.at.line) else {
            self.flow.ended = true;
            return Ok(());
        };
        let mut next = self.flow.at;
        match line {
            Line::Empty | Line::Label => (next.line, next.command) = (next.line + 1, 0),
            Line::Text(text) => {
                if self.flow.skip == Skip::No {
                    return self.speak(text);
                }
                (next.line, next.command) = (next.line + 1, 0);
            }
            Line::Commands(commands) => {
                if self.flow.calls.is_empty() {
                    self.talking = None;
                }
                let Some(command) = commands.get(next.command) else {
                    self.flow.at = Spot { line: next.line + 1, command: 0, ..next };
                    return Ok(());
                };
                if self.flow.skip != Skip::No {
                    self.pass(command)?;
                    if self.flow.at == next {
                        self.flow.at.command += 1;
                    }
                    return Ok(());
                }
                return self.command(command);
            }
        }
        self.flow.at = next;
        Ok(())
    }
    fn pass(&mut self, command: &Command) -> Result<()> {
        let flow = &mut self.flow;
        match (command.name.as_str(), flow.skip) {
            ("for", Skip::Past(n)) => flow.skip = Skip::Past(n + 1),
            ("for", Skip::Next(n)) => flow.skip = Skip::Next(n + 1),
            ("next", Skip::Past(0)) => flow.skip = Skip::No,
            ("next", Skip::Next(0)) => {
                flow.skip = Skip::No;
                self.round()?;
            }
            ("next", Skip::Past(n)) => flow.skip = Skip::Past(n - 1),
            ("next", Skip::Next(n)) => flow.skip = Skip::Next(n - 1),
            _ => {}
        }
        Ok(())
    }
    /// The next round of the innermost loop, if there is one.
    fn round(&mut self) -> Result<()> {
        let Loop { place, end, step, body } = self.flow.loops.last().context("no loop to go on with")?.clone();
        let value = self.variables.get(&place)?.number() + step;
        self.variables.set(&place, Value::Number(value));
        if if step < 0.0 { value >= end } else { value <= end } {
            self.flow.at = body;
        } else {
            self.flow.loops.pop();
        }
        Ok(())
    }
    /// The rest of the line does not count.
    fn leave_line(&mut self) {
        self.flow.at = Spot { line: self.flow.at.line + 1, command: 0, ..self.flow.at };
    }

    fn command(&mut self, command: &Command) -> Answer {
        let at = self.flow.at;
        let args = &command.args;
        match command.name.as_str() {
            "if" => {
                self.flow.chosen = self.value(&args[0])?.number() != 0.0;
                if !self.flow.chosen {
                    self.leave_line();
                }
            }
            "elseif" => {
                if self.flow.chosen {
                    self.leave_line();
                } else {
                    self.flow.chosen = self.value(&args[0])?.number() != 0.0;
                    if !self.flow.chosen {
                        self.leave_line();
                    }
                }
            }
            "else" => {
                if self.flow.chosen {
                    self.leave_line();
                }
            }
            "goto" => {
                let label = self.text_of(args, 0)?;
                self.flow.goto(&label)?;
                return Ok(());
            }
            "gosub" => {
                let label = self.text_of(args, 0)?;
                self.flow.at.command += 1;
                self.flow.gosub(&label)?;
                return Ok(());
            }
            "return" => {
                let label = self.text_of(args, 0)?;
                self.flow.back()?;
                if !label.is_empty() {
                    self.flow.goto(&label)?;
                }
                return Ok(());
            }
            "for" => {
                let place = self.place(args.first().context("a loop without a variable")?)?;
                let begin = self.argument(args, 1)?.context("a loop without a beginning")?;
                let end = self.argument(args, 2)?.context("a loop without an end")?.number();
                let step = self.argument(args, 3)?.map_or(1.0, |step| step.number());
                let past = if step < 0.0 { begin.number() < end } else { begin.number() > end };
                self.variables.set(&place, begin);
                if past {
                    self.flow.skip = Skip::Past(0);
                } else {
                    let body = Spot { command: at.command + 1, ..at };
                    self.flow.loops.push(Loop { place, end, step, body });
                }
            }
            "next" => {
                self.round()?;
                if self.flow.at != at {
                    return Ok(());
                }
            }
            "break" => {
                self.flow.loops.pop().context("no loop to leave")?;
                self.flow.skip = Skip::Past(0);
            }
            "continue" => self.flow.skip = Skip::Next(0),
            "defsub" => {
                self.flow.defined.insert(decode(args.first().context("no name to define")?));
            }
            "undefsub" => {
                self.flow.defined.remove(&decode(args.first().context("no name to forget")?));
            }
            name if self.flow.defined.contains(name) => {
                self.flow.given.clone_from(args);
                self.flow.at.command += 1;
                self.flow.gosub(&crate::value::encode(name))?;
                return Ok(());
            }
            name => {
                if !self.language(name, args)? {
                    self.call(name, args)?;
                    if self.moved {
                        // Loading a state has put the machine elsewhere.
                        self.moved = false;
                        return Ok(());
                    }
                }
            }
        }
        if self.flow.at == at {
            self.flow.at.command += 1;
        }
        Ok(())
    }
    /// Has a native command, or a function of the screens, called by name.
    fn call(&mut self, name: &str, args: &[Vec<u8>]) -> Answer {
        let old = self.old;
        let (name, order) = crate::natives::known(name, old, args);
        if let Some(kind) = self.screens.kind(name) {
            return self.call_screens(name, kind, args);
        }
        let order: Vec<Option<usize>> = order.map_or_else(
            || (0..args.len()).map(Some).collect(),
            |order| order.iter().map(|n| (*n > 0).then(|| *n as usize - 1)).collect(),
        );
        let raw: Vec<Option<&Vec<u8>>> = order.iter().map(|n| n.and_then(|n| args.get(n))).collect();
        let read = |arg: &Option<&Vec<u8>>| match arg {
            Some(arg) if !arg.is_empty() => evaluate(arg, &self.variables).map_err(|error| format!("{}: {error:#}", decode(arg))),
            // Empty text stands for a missing one.
            _ => Ok(Value::Text(vec![])),
        };
        let mut values: Vec<_> = raw.iter().map(read).collect();
        while values.len() > args.len() && raw[values.len() - 1].is_none() {
            values.pop();
        }
        let reply = self.native(name, &Args(values));
        let reply = match reply {
            Err(Halt::Fail(error)) => return Err(Halt::Fail(error.context(name.to_owned()))),
            reply => reply?,
        };
        if let Reply::Out(first, values) = reply {
            for (n, value) in values.into_iter().enumerate() {
                if let Some(Some(arg)) = raw.get(first - 1 + n)
                    && !arg.is_empty()
                {
                    self.store(arg, value)?;
                }
            }
        }
        Ok(())
    }
    /// Functions of the screens are called like commands. The last argument
    /// of one with a result is where that goes.
    fn call_screens(&mut self, name: &str, kind: i32, args: &[Vec<u8>]) -> Answer {
        if let Some(value) = self.screens.finished() {
            if let Some(arg) = args.last().filter(|_| kind != 0) {
                self.store(arg, if kind == 1 { value.int().into() } else { Value::Text(value.text()) })?;
            }
            return Ok(());
        }
        let given = &args[..args.len() - usize::from(kind != 0 && !args.is_empty())];
        let values = given.iter().map(|arg| self.value(arg)).collect::<Result<Vec<_>>>()?;
        self.screens.call(name, values);
        self.stop = Stop::Squirrel;
        Err(Halt::Wait)
    }

    /// The arguments of a call or a name go to variables.
    fn receive(&mut self, args: &[Vec<u8>], given: &[Vec<u8>]) -> Result<()> {
        for (n, arg) in args.iter().enumerate().filter(|(_, arg)| !arg.is_empty()) {
            let (name, usual) = declared(arg);
            let place = self.place(name)?;
            let value = match given.get(n).filter(|own| !own.is_empty()) {
                Some(own) if place.text && !quoted(own) => Value::Text(own.clone()),
                Some(own) => self.value(own)?,
                None => match usual {
                    Some(usual) => self.value(usual)?,
                    None if place.text => Value::Text(vec![]),
                    None => 0.into(),
                },
            };
            self.variables.set(&place, value);
        }
        Ok(())
    }
    /// The text between the brackets a line begins with.
    pub fn receive_tag(&mut self, args: &[Vec<u8>], tag: &[u8]) -> Result<()> {
        let given = arguments(tag);
        for (n, arg) in args.iter().enumerate().filter(|(_, arg)| !arg.is_empty()) {
            let (name, usual) = declared(arg);
            let place = self.place(name)?;
            let value = match (given.get(n), usual) {
                (Some(own), _) if !own.is_empty() => Value::Text(own.clone()),
                (_, Some(usual)) => self.value(usual)?,
                _ => Value::Text(vec![]),
            };
            let value = if place.text { value } else { value.number().max(f64::MIN).into_value() };
            self.variables.set(&place, value);
        }
        Ok(())
    }

    /// Commands of the language. `false` when the name is none of them.
    fn language(&mut self, name: &str, args: &[Vec<u8>]) -> Answer<bool> {
        let first = args.first().map_or(&[][..], |arg| &arg[..]);
        match name {
            "getParam" => {
                let given = std::mem::take(&mut self.flow.given);
                let done = self.receive(args, &given);
                self.flow.given = given;
                done?;
            }
            "getTag" => {
                let tag = self.message.name().to_vec();
                self.receive_tag(args, &tag)?;
            }
            "getTagLog" if self.build == crate::world::Build::Late => {
                let back = self.value(first)?.int();
                let tag = self.message.past(back).map_or_else(Vec::new, |page| page.tag.clone());
                self.receive_tag(args.get(1..).unwrap_or(&[]), &tag)?;
            }
            "int" | "string" => {
                for arg in args.iter().filter(|arg| !arg.is_empty()) {
                    let (own, value) = declared(arg);
                    let own = if own.first() == Some(&b'"') || quoted(own) { self.value(own)?.text() } else { own.to_vec() };
                    let place = Place { text: name == "string", name: own };
                    if let Some(value) = value {
                        let value = self.value(value)?;
                        self.variables.set(&place, value);
                    } else if !self.variables.known(&place) {
                        self.variables.set(&place, if place.text { Value::Text(vec![]) } else { 0.into() });
                    }
                }
            }
            "cal" => {
                for arg in args.iter().filter(|arg| !arg.is_empty()) {
                    self.calculate(arg)?;
                }
            }
            "variableExist" => {
                let place = self.named(args.get(1).context("no variable")?)?;
                self.store(first, self.variables.exists(&place))?;
            }
            "variableErase" => {
                let place = self.named(first)?;
                self.variables.erase(&place);
            }
            "labelExist" => {
                let label = self.text_of(args, 1)?;
                self.store(first, self.flow.book.label(&label).is_some())?;
            }
            "len" => self.store(first, self.text_of(args, 1)?.len() as i32)?,
            "mid" => {
                let text = self.text_of(args, 1)?;
                let from = (self.number_or(args, 2, 0)?.max(0) as usize).min(text.len());
                let count = self.number_or(args, 3, -1)?;
                let end = if count < 0 { text.len() } else { (from + count as usize).min(text.len()) };
                self.store(first, text[from..end].to_vec())?;
            }
            "rand" => {
                let (low, high) = (self.number_or(args, 1, 0)?, self.number_or(args, 2, 0)?);
                let n = self.flow.random(low, high);
                self.store(first, n)?;
            }
            "itos16" => {
                let n = self.number_or(args, 1, 0)?;
                self.store(first, format!("{n:X}").into_bytes())?;
            }
            "upper" | "lower" => {
                let mut text = self.value(args.get(1).map_or(first, |arg| arg))?.text();
                text::change_case(&mut text, name == "upper");
                self.store(first, text)?;
            }
            "kana" => {
                let to = self.text_of(args, 1)?;
                let text = text::kana(&self.value(first)?.text(), &to);
                self.store(first, text)?;
            }
            "match" => {
                // The place comes last here.
                let (text, sign) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                let found = text::position(&text, &sign);
                self.store(args.get(2).context("no variable")?, found)?;
            }
            "count" => {
                let (text, sign) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                self.store(args.get(2).context("no variable")?, text::count(&text, &sign))?;
            }
            "split" => {
                let (text, by) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                let parts = text::split(&text, &by);
                self.scatter(&args[2..], parts)?;
            }
            "regexp_split" => {
                let (text, by) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                let parts = text::Pattern::parse(&by)?.split(&text);
                self.scatter(&args[2..], parts)?;
            }
            "regexp_match" => {
                let (text, pattern) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                let found = text::Pattern::parse(&pattern)?.find(&text);
                let (at, size, own) = found.map_or((-1, 0, vec![]), |(at, own)| (at as i32, own.len() as i32, own));
                for (n, value) in [Value::from(at), size.into(), own.into()].into_iter().enumerate() {
                    if let Some(arg) = args.get(n + 2) {
                        self.store(arg, value)?;
                    }
                }
            }
            "regexp_replace" | "regexp_trans" | "regexp.replace" | "regexp.trans" => {
                let (text, pattern) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                let (text, _) = text::Pattern::parse(&pattern)?.replace(&text);
                self.store(args.get(2).map_or(first, |arg| arg), text)?;
            }
            "regexp_count" => {
                let (text, pattern) = (self.text_of(args, 0)?, self.text_of(args, 1)?);
                let (_, count) = text::Pattern::parse(&pattern)?.replace(&text);
                self.store(args.get(2).context("no variable")?, count as i32)?;
            }
            "loadText" => {
                let name = self.text_of(args, 0)?;
                let bytes = self.bytes(&name)?.with_context(|| format!("no file {}", decode(&name)))?;
                self.flow.lines = text::lines(&bytes);
                if let Some(arg) = args.get(1) {
                    self.store(arg, self.flow.lines.len() as i32)?;
                }
            }
            "saveText" => {
                let name = self.text_of(args, 0)?;
                let from = (self.number_or(args, 1, 1)?.max(1) as usize - 1).min(self.flow.lines.len());
                let to = self.number_or(args, 2, i32::MAX)?.max(0) as usize;
                let to = to.clamp(from, self.flow.lines.len());
                let own: Vec<u8> = self.flow.lines[from..to].iter().flat_map(|line| [line, &b"\r\n"[..]].concat()).collect();
                let mut whole = if self.number_or(args, 3, 0)? != 0 { self.saved(&name) } else { vec![] };
                whole.extend(own);
                self.put_file(&name, whole);
            }
            "getText" => {
                let n = self.number_or(args, 1, 1)?;
                let line = self.flow.lines.get((n - 1).max(0) as usize).cloned().unwrap_or_default();
                let whole = self.number_or(args, 2, 0)? != 0;
                self.store(first, if whole { line } else { line.trim_ascii().to_vec() })?;
            }
            "setText" | "insertText" | "addText" => {
                let text = self.text_of(args, 0)?;
                let (n, lines) = (self.number_or(args, 1, 0)?, &mut self.flow.lines);
                if name == "addText" {
                    if n != 0 || lines.is_empty() {
                        lines.push(vec![]);
                    }
                    lines.last_mut().context("no text")?.extend(text);
                    if self.number_or(args, 2, 0)? != 0 {
                        self.flow.lines.push(vec![]);
                    }
                } else {
                    let n = (n - 1).max(0) as usize;
                    ensure_lines(lines, n)?;
                    if name == "insertText" {
                        lines.insert(n, text);
                    } else {
                        ensure_lines(lines, n + 1)?;
                        lines[n] = text;
                    }
                }
            }
            "sortText" => {
                let flags = self.number_or(args, args.len().saturating_sub(1), 0)?;
                let count = self.flow.lines.len();
                let from = if args.len() > 1 { self.number_or(args, 0, 1)? } else { 1 };
                let to = if args.len() > 2 { self.number_or(args, 1, i32::MAX)? } else { i32::MAX };
                let from = (from.max(1) as usize - 1).min(count);
                let mut own: Vec<_> = self.flow.lines.drain(from..(to.max(0) as usize).clamp(from, count)).collect();
                own.sort();
                if flags & 2 != 0 {
                    own.reverse();
                }
                if flags & 1 != 0 {
                    own.dedup();
                }
                self.flow.lines.splice(from..from, own);
            }
            "clearText" => self.flow.lines.clear(),
            "end" => {
                self.flow.ended = true;
                return Ok(true);
            }
            // The oldest build draws with it.
            "print" if self.old && args.is_empty() => return Ok(false),
            "print" | "console" => {
                let text = self.text_of(args, 0)?;
                log::debug!("Whale: {}", decode(&text));
            }
            "error" => {
                let text = self.text_of(args, 0)?;
                log::error!("Whale {}: {}", self.flow.describe(), decode(&text));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    /// A variable given by its name, with its sign or as a text that has it.
    fn named(&self, arg: &[u8]) -> Result<Place> {
        match arg.first() {
            Some(b'%' | b'$') => self.place(arg),
            _ => {
                let text = self.value(arg)?.text();
                self.place(&text)
            }
        }
    }
    fn scatter(&mut self, targets: &[Vec<u8>], parts: Vec<Vec<u8>>) -> Result<()> {
        let mut parts = parts.into_iter();
        for arg in targets {
            let own = parts.next().filter(|part| !part.is_empty());
            if arg.is_empty() {
                continue;
            }
            let (name, usual) = declared(arg);
            let place = self.place(name)?;
            let value = match (own, usual) {
                (Some(own), _) => Value::Text(own),
                (None, Some(usual)) => self.value(usual)?,
                (None, None) if place.text => Value::Text(vec![]),
                (None, None) => 0.into(),
            };
            self.variables.set(&place, value);
        }
        Ok(())
    }
    /// One `variable operator value`.
    fn calculate(&mut self, arg: &[u8]) -> Result<()> {
        let mut at = 0;
        let mut depth = 0;
        while at < arg.len() {
            match arg[at] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'=' if depth == 0 => break,
                b if lead(b) => at += 1,
                _ => {}
            }
            at += 1;
        }
        ensure!(at < arg.len(), "{} changes nothing", decode(arg));
        let signs = b"+-*/\\%&|^<>";
        let mut from = at;
        while from > 0 && signs.contains(&arg[from - 1]) && at - from < 2 {
            from -= 1;
        }
        let sign = &arg[from..at];
        let place = self.place(arg[..from].trim_ascii())?;
        let mut value = self.value(&arg[at + 1..])?;
        if !sign.is_empty() {
            value = apply(sign, self.variables.get(&place)?, value)?;
        }
        self.variables.set(&place, value);
        Ok(())
    }
}

fn ensure_lines(lines: &mut Vec<Vec<u8>>, count: usize) -> Result<()> {
    ensure!(count <= 1 << 20, "too many lines of text");
    if lines.len() < count {
        lines.resize(count, vec![]);
    }
    Ok(())
}

trait IntoValue {
    fn into_value(self) -> Value;
}
impl IntoValue for f64 {
    fn into_value(self) -> Value {
        Value::Number(self)
    }
}

impl Variables {
    /// Set by a script, also for names that are numbers.
    fn known(&self, place: &Place) -> bool {
        if place.text { self.texts.contains_key(&place.name) } else { self.numbers.contains_key(&place.name) }
    }
}
