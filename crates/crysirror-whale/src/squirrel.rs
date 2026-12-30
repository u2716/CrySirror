// SPDX-License-Identifier: MPL-2.0
//! Screens and helpers written in Squirrel, or in Lua. The native commands
//! are functions there. A Squirrel function rests whenever one of them has to
//! wait, and goes on in a later frame.
use crate::{
    files::{Answer, Halt},
    flow::{Args, Reply},
    natives::NAMES,
    settings::Settings,
    text,
    value::{Place, Value, decode, encode},
    world::{Stop, World},
};
use anyhow::{Context, Result, anyhow, bail};
use crysirror_lua::{Lua, Value as L};
use crysirror_squirrel::{Argument, Callable, Export, Interpreter};
use serde_json::{Value as Json, json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// Instructions a function may run between two rests.
const BUDGET: u64 = 20_000_000;

enum Wanted {
    Load(Vec<u8>),
    Call(String, Vec<Value>),
}
/// What scripts know about the screens and want of them.
#[derive(Default)]
pub(crate) struct Screens {
    /// The kind of result of each function, and whether it is one of Lua.
    defined: HashMap<String, (i32, bool)>,
    wanted: Option<(Wanted, bool)>,
    done: Option<Value>,
    running: bool,
    /// The story went elsewhere while a function ran: nobody takes its result.
    left: bool,
}
impl Screens {
    /// 1 for a function that gives a number, 2 for one that gives a text.
    pub fn kind(&self, name: &str) -> Option<i32> {
        self.defined.get(name).map(|(kind, _)| *kind)
    }
    pub fn define(&mut self, name: String, kind: i32, lua: bool) {
        self.defined.insert(name, (kind, lua));
    }
    pub fn load(&mut self, name: Vec<u8>, lua: bool) {
        self.wanted = Some((Wanted::Load(name), lua));
    }
    pub fn call(&mut self, name: &str, values: Vec<Value>) {
        let lua = self.defined.get(name).is_some_and(|(_, lua)| *lua);
        self.wanted = Some((Wanted::Call(name.to_owned(), values), lua));
    }
    pub fn leave(&mut self) {
        self.done = None;
        self.left = self.running;
    }
    fn finish(&mut self, value: Value) {
        self.running = false;
        self.done = (!std::mem::take(&mut self.left)).then_some(value);
    }
    /// The result of what was wanted, once.
    pub fn finished(&mut self) -> Option<Value> {
        self.done.take()
    }
}

/// Functions besides the native commands.
const MORE: [&str; 19] = [
    "getScriptInteger", "getScriptString", "setScriptInteger", "setScriptString", "newScriptInteger", "newScriptString",
    "variableExist", "variableErase", "labelExist", "compilestring", "regexp_replace", "regexp_trans", "regexp_count", "error",
    "print", "split", "regexp_split", "regexp_match", "match",
];

/// Screens see the bytes of a text one by one.
fn wide(bytes: &[u8]) -> String {
    bytes.iter().map(|b| *b as char).collect()
}
fn narrow(text: &str) -> Vec<u8> {
    text.chars().flat_map(|c| u8::try_from(c).map_or_else(|_| encode(c.encode_utf8(&mut [0; 4])), |b| vec![b])).collect()
}
/// A script. The native reader takes the two bytes of a character together, so
/// a second one that looks like a backslash is none.
fn source(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes.iter();
    while let Some(&b) = rest.next() {
        out.push(b as char);
        if matches!(b, 0x81..=0x9f | 0xe0..=0xff)
            && let Some(&next) = rest.next()
        {
            out.push(next as char);
            if next == b'\\' {
                out.push('\\');
            }
        }
    }
    out
}
fn taken(own: Export) -> Result<Value> {
    Ok(match own {
        Export::Null => Value::Text(vec![]),
        Export::Bool(b) => b.into(),
        Export::Integer(n) => Value::Number(n as f64),
        Export::Float(n) => Value::Number(n),
        Export::String(text) => Value::Text(narrow(&text)),
        other => bail!("{other:?} cannot be given to a command"),
    })
}
fn given(value: Value) -> Json {
    match value {
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => json!(n as i64),
        Value::Number(n) => json!(n),
        Value::Text(text) => json!(wide(&text)),
    }
}

/// All functions there are, by their numbers.
fn functions() -> Vec<String> {
    NAMES.iter().chain(&MORE).map(|name| (*name).to_owned()).chain(Settings::commands()).collect()
}

enum Done {
    Values(Vec<Value>),
    /// Values that are an array whatever their number.
    List(Vec<Value>),
    /// A script to be run in place of the call.
    Script(String),
}

fn answer(w: &mut World, name: &str, args: Vec<Value>) -> Answer<Done> {
    let args = Args::values(args);
    let place = |text: bool| -> Result<Place> {
        let own = args.text(1)?;
        let name = own.strip_prefix(b"%").or_else(|| own.strip_prefix(b"$")).unwrap_or(&own);
        Ok(Place { text: text || own.first() == Some(&b'$'), name: name.to_vec() })
    };
    let one = |value: Value| Ok(Done::Values(vec![value]));
    match name {
        "getScriptInteger" => return one(w.variables.get(&place(false)?)?.int().into()),
        "getScriptString" => return one(Value::Text(w.variables.get(&place(true)?)?.text())),
        "setScriptInteger" | "newScriptInteger" => w.variables.set(&place(false)?, args.int(2)?.into()),
        "setScriptString" | "newScriptString" => w.variables.set(&place(true)?, Value::Text(args.text(2)?)),
        "variableExist" => return one(w.variables.exists(&place(false)?).into()),
        "variableErase" => w.variables.erase(&place(false)?),
        "labelExist" => return one(w.flow.book.label(&args.text(1)?).is_some().into()),
        "compilestring" => return Ok(Done::Script(format!("return function(){{ {} }}", source(&args.text(1)?)))),
        "loadSqu" => {
            let file = args.text(1)?;
            let bytes = w.bytes(&file)?.with_context(|| format!("no file {}", decode(&file)))?;
            return Ok(Done::Script(source(&bytes)));
        }
        "regexp_replace" | "regexp_trans" | "regexp_count" => {
            let (text, count) = text::Pattern::parse(&args.text(2)?)?.replace(&args.text(1)?);
            return one(if name == "regexp_count" { (count as i32).into() } else { Value::Text(text) });
        }
        "split" | "splitU" => {
            let parts = text::split(&args.text(1)?, &args.text(2)?);
            return Ok(Done::List(parts.into_iter().map(Value::Text).collect()));
        }
        "regexp_split" => {
            let parts = text::Pattern::parse(&args.text(2)?)?.split(&args.text(1)?);
            return Ok(Done::List(parts.into_iter().map(Value::Text).collect()));
        }
        "match" => {
            let sign = args.text(2)?;
            let at = text::position(&args.text(1)?, &sign);
            let found = [Value::from(at), 1.into(), Value::Text(sign)];
            return Ok(if at < 0 { Done::Values(vec![]) } else { Done::List(found.into()) });
        }
        "regexp_match" => {
            let found = text::Pattern::parse(&args.text(2)?)?.find(&args.text(1)?);
            return Ok(found.map_or(Done::Values(vec![]), |(at, own)| {
                Done::List(vec![(at as i32).into(), (own.len() as i32).into(), Value::Text(own)])
            }));
        }
        "error" => log::error!("Whale {}: {}", w.whereabouts(), decode(&args.text(1)?)),
        "print" => log::debug!("Whale: {}", decode(&args.text(1)?).trim_end()),
        name => {
            return Ok(Done::Values(match w.native(name, &args)? {
                Reply::Nothing => vec![],
                Reply::Out(_, values) => values,
            }));
        }
    }
    Ok(Done::Values(vec![]))
}

struct Guest {
    vm: Interpreter,
    job: Option<u32>,
}
impl Guest {
    fn new(world: Rc<RefCell<World>>) -> Result<Self> {
        let names = functions();
        let mut compiler = Interpreter::with_exports(|_, _| Ok(Argument::Owned(Json::Null)))?.with_utf16_strings();
        let own = names.clone();
        let mut vm = Interpreter::with_exports(move |id, args| {
            let name = own.get(id as usize).context("an unknown function")?;
            let args = args.into_iter().map(taken).collect::<Result<Vec<_>>>().with_context(|| name.clone())?;
            match answer(&mut world.borrow_mut(), name, args) {
                Err(Halt::Wait) => Ok(Argument::Pending),
                // The machine keeps only the first line of an error.
                Err(Halt::Fail(error)) => Err(anyhow!("{name}: {error:#}")),
                Ok(Done::Script(text)) => Ok(Argument::Chunk(compiler.bytecode(&text, false).map_err(|error| anyhow!("{name}: {error:#}"))?)),
                Ok(Done::List(values)) => Ok(Argument::Owned(values.into_iter().map(given).collect())),
                Ok(Done::Values(mut values)) => Ok(match values.len() {
                    0 => Argument::Owned(Json::Null),
                    1 => Argument::Owned(given(values.remove(0))),
                    _ => Argument::Owned(values.into_iter().map(given).collect()),
                }),
            }
        })?
        .with_utf16_strings();
        for (id, name) in names.iter().enumerate() {
            vm.bind(name, Argument::Host(id as u32))?;
        }
        Ok(Self { vm, job: None })
    }
}

/// Lua functions cannot rest, so commands that wait are errors there.
struct Host(Rc<RefCell<World>>, Rc<Vec<String>>);
impl crysirror_lua::Host for Host {
    fn call(&mut self, _: &mut Lua, id: u32, args: Vec<L>) -> Result<Vec<L>> {
        let name = self.1.get(id as usize).context("an unknown function")?;
        let args = args.into_iter().map(from_lua).collect::<Result<Vec<_>>>()?;
        match answer(&mut self.0.borrow_mut(), name, args) {
            Ok(Done::Values(values) | Done::List(values)) => Ok(values.into_iter().map(to_lua).collect()),
            Ok(Done::Script(_)) => Err(anyhow!("{name} is not there in Lua")),
            Err(Halt::Wait) => Err(anyhow!("{name} cannot wait in Lua")),
            Err(Halt::Fail(error)) => Err(error.context(name.clone())),
        }
    }
}
fn from_lua(own: L) -> Result<Value> {
    Ok(match own {
        L::Nil => Value::Text(vec![]),
        L::Bool(b) => b.into(),
        L::Int(n) => Value::Number(n as f64),
        L::Num(n) => Value::Number(n),
        L::Str(text) => Value::Text(text.to_vec()),
        _ => bail!("a Lua object cannot be given to a command"),
    })
}
fn to_lua(own: Value) -> L {
    match own {
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => L::Int(n as i64),
        Value::Number(n) => L::Num(n),
        Value::Text(text) => L::Str(text.into()),
    }
}

/// The interpreters, each made when it is first wanted.
#[derive(Default)]
pub(crate) struct Guests {
    squirrel: Option<Guest>,
    lua: Option<(Lua, Host)>,
}

impl Guests {
    /// Goes on with what scripts want. False when it has to rest.
    pub fn run(&mut self, world: &Rc<RefCell<World>>) -> Result<bool> {
        let done = if let Some(guest) = self.squirrel.as_mut().filter(|guest| guest.job.is_some()) {
            guest.step()?
        } else {
            let mut w = world.borrow_mut();
            let Some((wanted, lua)) = w.screens.wanted.take() else {
                w.stop = Stop::No;
                return Ok(true);
            };
            let script = match &wanted {
                Wanted::Call(..) => None,
                Wanted::Load(name) => match w.bytes(name) {
                    Ok(Some(bytes)) => Some(bytes),
                    Ok(None) => bail!("no file {}", decode(name)),
                    Err(Halt::Fail(error)) => return Err(error),
                    Err(Halt::Wait) => {
                        w.screens.wanted = Some((wanted, lua));
                        return Ok(false);
                    }
                },
            };
            w.screens.running = true;
            drop(w);
            if lua { Some(self.lua(world, wanted, script.as_deref())?) } else { self.begin(world, wanted, script.as_deref())? }
        };
        let Some(value) = done else { return Ok(false) };
        let mut w = world.borrow_mut();
        w.screens.finish(value);
        w.stop = Stop::No;
        Ok(true)
    }
    fn begin(&mut self, world: &Rc<RefCell<World>>, wanted: Wanted, script: Option<&[u8]>) -> Result<Option<Value>> {
        let guest = match &mut self.squirrel {
            Some(guest) => guest,
            none => none.insert(Guest::new(world.clone())?),
        };
        guest.job = Some(match wanted {
            Wanted::Load(name) => {
                let text = source(script.unwrap_or_default());
                guest.vm.fork_callable(Callable::Source(&text), &[]).with_context(|| decode(&name))?
            }
            Wanted::Call(name, values) => {
                let args: Vec<_> = values
                    .into_iter()
                    .map(|value| match value {
                        Value::Number(n) => Argument::Owned(json!(n)),
                        text => Argument::Owned(given(text)),
                    })
                    .collect();
                guest.vm.fork_callable(Callable::Global(&name), &args).with_context(|| name.clone())?
            }
        });
        guest.step()
    }
    fn lua(&mut self, world: &Rc<RefCell<World>>, wanted: Wanted, script: Option<&[u8]>) -> Result<Value> {
        if self.lua.is_none() {
            let mut vm = Lua::new();
            vm.budget = BUDGET;
            let names = functions();
            for (id, name) in names.iter().enumerate() {
                let own = vm.host_function(id as u32);
                vm.set_global(name, own)?;
            }
            self.lua = Some((vm, Host(world.clone(), Rc::new(names))));
        }
        let (vm, host) = self.lua.as_mut().context("no Lua")?;
        let (own, args) = match wanted {
            Wanted::Load(name) => (vm.load_any(script.unwrap_or_default(), &decode(&name))?, vec![]),
            Wanted::Call(name, values) => (vm.global(&name), values.into_iter().map(to_lua).collect()),
        };
        let first = vm.call(&own, args, host)?.into_iter().next().unwrap_or(L::Nil);
        from_lua(first)
    }
}
impl Guest {
    fn step(&mut self) -> Result<Option<Value>> {
        let job = self.job.context("no function runs")?;
        let (paused, value) = self.vm.step_typed(job, &Json::Null, BUDGET)?;
        if paused {
            return Ok(None);
        }
        self.job = None;
        Ok(Some(taken(value).unwrap_or(Value::Text(vec![]))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_keep_their_bytes() {
        let own = encode("表示A");
        assert_eq!(narrow(&wide(&own)), own);
        assert_eq!(narrow(&source(&own)), [&own[..2], b"\\", &own[2..]].concat());
        assert_eq!(given(Value::Number(2.0)), json!(2));
    }
}
