// SPDX-License-Identifier: MPL-2.0
//! Bounded Lingo statements for the script-level do command. No external
//! evaluator. Only declared globals and fields in this movie are addressable.
use super::*;

#[derive(Debug)]
enum Flow {
    Next,
    Return,
    Continue,
    Break,
}
struct Scope<'a> {
    state: &'a mut State,
    movie: &'a Movie,
    budget: &'a mut u32,
    globals: BTreeMap<String, u16>,
    locals: BTreeMap<String, Value>,
}

fn split<'a>(line: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let mut quoted = false;
    for (at, c) in line.char_indices() {
        if c == '"' {
            quoted = !quoted
        }
        if !quoted
            && line[at..]
                .get(..sep.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(sep))
        {
            return Some((line[..at].trim(), line[at + sep.len()..].trim()));
        }
    }
    None
}
fn ident(s: &str) -> Result<String> {
    ensure!(
        !s.is_empty()
            && s.len() <= 128
            && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "invalid dynamic Lingo identifier"
    );
    Ok(s.to_ascii_lowercase())
}
fn field_name(expr: &str) -> Result<String> {
    let (name, lib) = split(expr, " of castlib ").unwrap_or((expr, "1"));
    ensure!(lib == "1", "unsupported external cast library");
    let (field, name) = split(name, " ").context("field expression")?;
    ensure!(field.eq_ignore_ascii_case("field"), "expected field");
    Ok(name.trim_matches('"').to_lowercase())
}
impl Scope<'_> {
    fn charge(&mut self) -> Result<()> {
        *self.budget = self.budget.checked_sub(1).context("dynamic Lingo budget")?;
        Ok(())
    }
    fn store(&mut self, name: &str, value: Value) -> Result<()> {
        let name = ident(name)?;
        if let Some(&slot) = self.globals.get(&name) {
            self.state.globals.insert(slot, value);
            ensure!(self.state.globals.len() <= 256, "global capacity")
        } else {
            self.locals.insert(name, value);
            ensure!(self.locals.len() <= 128, "dynamic locals")
        }
        Ok(())
    }
    fn field(&self, expr: &str) -> Result<u16> {
        let name = field_name(expr)?;
        self.state
            .dynamic_fields
            .iter()
            .find_map(|(&k, (n, _))| n.eq_ignore_ascii_case(&name).then_some(k))
            .context("unknown field name")
    }
    fn eval(&mut self, expr: &str, depth: u8) -> Result<Value> {
        self.charge()?;
        ensure!(depth < 24, "expression depth");
        let expr = expr.trim();
        for (token, op) in [(" & ", 10), (" + ", 5), (" * ", 4)] {
            if let Some((a, b)) = split(expr, token) {
                let lhs = self.eval(a, depth + 1)?;
                let rhs = self.eval(b, depth + 1)?;
                return binary(op, lhs, rhs, self.movie.lingo.windows, &self.state.lists);
            }
        }
        if let Some(s) = expr.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            ensure!(!s.contains('"'), "unsupported embedded quote");
            return Ok(Text(s.to_owned()));
        }
        if let Ok(v) = expr.parse::<i32>() {
            return Ok(Int(v));
        }
        let lowered = expr.to_ascii_lowercase();
        if let Some(property @ ("frametempo" | "frame" | "ticks" | "timer")) =
            lowered.strip_prefix("the ")
        {
            return self.state.builtin(self.movie, property, &[]);
        }
        let field = lowered.strip_prefix("the text of ").unwrap_or(&lowered);
        if field.starts_with("field ") {
            let k = self.field(field)?;
            return Ok(Text(self.state.dynamic_fields[&k].1.clone()));
        }
        let key = ident(expr)?;
        self.globals
            .get(&key)
            .and_then(|slot| self.state.globals.get(slot))
            .or_else(|| self.locals.get(&key))
            .cloned()
            .context("unknown dynamic variable")
    }
    fn word(&mut self, expr: &str, replacement: Option<String>) -> Result<()> {
        let (target, field) = split(expr, " of ").context("word selector")?;
        let (unit, n) = split(target, " ").context("word number")?;
        ensure!(unit.eq_ignore_ascii_case("word"), "unsupported selector");
        let k = self.field(field)?;
        let text = &mut self
            .state
            .dynamic_fields
            .get_mut(&k)
            .context("unknown field")?
            .1;
        let mut range = chunk(text, [0, 0, n.parse()?, 0, 0, 0, 0, 0])?;
        if replacement.is_none() {
            range.end += text[range.end..]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .map(char::len_utf8)
                .sum::<usize>();
        }
        let s = replacement.unwrap_or_default();
        ensure!(text.len() + s.len() <= 65536, "field limit");
        text.replace_range(range, &s);
        Ok(())
    }
    fn block(&mut self, lines: &[&str], depth: u8) -> Result<Flow> {
        ensure!(depth < 16, "dynamic Lingo nesting");
        let mut pos = 0;
        while pos < lines.len() {
            self.charge()?;
            let line = lines[pos];
            pos += 1;
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("global ") {
                for name in line[7..].split(',') {
                    let name = ident(name.trim())?;
                    let slot = self
                        .movie
                        .lingo
                        .names
                        .iter()
                        .position(|s| s == &name)
                        .context("unknown global")?;
                    self.globals.insert(name, slot.try_into()?);
                }
            } else if lower.starts_with("case ") && lower.ends_with(" of") {
                let test = self.eval(&line[5..line.len() - 3], 0)?;
                let mut nested = 0;
                let mut selected = None;
                let mut arm = Vec::new();
                loop {
                    self.charge()?;
                    let item = *lines.get(pos).context("missing end case")?;
                    pos += 1;
                    let label = item.to_ascii_lowercase();
                    if label == "end case" {
                        if nested == 0 {
                            break;
                        }
                        nested -= 1;
                    }
                    let (choices, stmt) = if nested == 0 && label == "otherwise" {
                        ("otherwise", "")
                    } else if nested == 0 {
                        split(item, ":").unwrap_or(("", item))
                    } else {
                        ("", item)
                    };
                    if !choices.is_empty() {
                        if selected != Some(true) && arm.is_empty() {
                            let mut hit = choices.eq_ignore_ascii_case("otherwise");
                            if !hit {
                                let mut remaining = choices;
                                loop {
                                    let (opt, next) =
                                        split(remaining, ",").unwrap_or((remaining, ""));
                                    if binary(
                                        15,
                                        test.clone(),
                                        self.eval(opt, 0)?,
                                        self.movie.lingo.windows,
                                        &self.state.lists,
                                    )?
                                    .truth()
                                    {
                                        hit = true;
                                        break;
                                    }
                                    if next.is_empty() {
                                        break;
                                    }
                                    remaining = next;
                                }
                            }
                            selected = Some(hit);
                        } else {
                            selected = Some(false)
                        }
                    }
                    if stmt.to_ascii_lowercase().starts_with("case ") {
                        nested += 1;
                    }
                    if selected == Some(true) && !stmt.is_empty() {
                        arm.push(stmt)
                    }
                }
                let flow = self.block(&arm, depth + 1)?;
                if !matches!(flow, Flow::Next) {
                    return Ok(flow);
                }
            } else if lower.starts_with("repeat with ") {
                let (var, bounds) = split(&line[12..], "=").context("loop counter")?;
                let (start, end) = split(bounds, " to ").context("loop range")?;
                let range = self.eval(start, 0)?.int()?..=self.eval(end, 0)?.int()?;
                let first = pos;
                let mut nested = 0;
                loop {
                    let next = lines
                        .get(pos)
                        .context("missing end repeat")?
                        .to_ascii_lowercase();
                    pos += 1;
                    if next == "end repeat" {
                        if nested == 0 {
                            break;
                        }
                        nested -= 1
                    }
                    if next.starts_with("repeat ") {
                        nested += 1
                    }
                }
                for i in range {
                    self.charge()?;
                    self.store(var, Int(i))?;
                    match self.block(&lines[first..pos - 1], depth + 1)? {
                        Flow::Break => break,
                        Flow::Return => return Ok(Flow::Return),
                        Flow::Continue | Flow::Next => {}
                    }
                }
            } else if lower == "return" {
                return Ok(Flow::Return);
            } else if lower == "exit repeat" {
                return Ok(Flow::Break);
            } else if lower == "next repeat" {
                return Ok(Flow::Continue);
            } else if lower.starts_with("set ") {
                let (name, exp) = split(&line[4..], "=").context("set assignment")?;
                let value = self.eval(exp, 0)?;
                self.store(name, value)?;
            } else if lower.starts_with("put ") {
                let (exp, target) = split(&line[4..], " into ").context("put destination")?;
                let value = self.eval(exp, 0)?;
                if target.to_ascii_lowercase().starts_with("word ") {
                    self.word(target, Some(value.text(&self.state.lists)))?
                } else {
                    self.store(target, value)?
                }
            } else if lower.starts_with("delete ") {
                self.word(&line[7..], None)?
            } else {
                bail!("unsupported dynamic Lingo statement")
            }
        }
        Ok(Flow::Next)
    }
}
pub(crate) fn execute(
    state: &mut State,
    movie: &Movie,
    budget: &mut u32,
    script: &str,
) -> Result<()> {
    ensure!(script.len() <= 8192, "dynamic Lingo source limit");
    let lines = script
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    // do resolves globals already declared by the running movie.
    let globals = state
        .globals
        .keys()
        .filter_map(|&id| {
            movie
                .lingo
                .names
                .get(id as usize)
                .map(|name| (name.clone(), id))
        })
        .collect();
    let flow = Scope {
        state,
        movie,
        budget,
        globals,
        locals: BTreeMap::new(),
    }
    .block(&lines, 0)?;
    ensure!(
        matches!(flow, Flow::Next | Flow::Return),
        "repeat control outside loop"
    );
    Ok(())
}
