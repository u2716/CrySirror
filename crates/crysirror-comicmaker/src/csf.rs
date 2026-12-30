// SPDX-License-Identifier: MPL-2.0
//! Command lines of the first two generations: a name, parameters between
//! commas, and options of the form `"/NAME:value"`.
use crate::{block::Text, fonts::colour, vars::Vars};
use std::cmp::Ordering;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Command {
    pub name: String,
    pub args: Vec<String>,
    pub options: Vec<(String, String)>,
}

impl Command {
    /// `None` for remarks and lines without a command.
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            return None;
        }
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut own = Self { name: name.into(), ..Self::default() };
        let mut rest = rest.trim_start();
        while !rest.is_empty() {
            let (part, after) = match rest.strip_prefix('"') {
                Some(quoted) => {
                    let (part, after) = quoted.split_once('"').unwrap_or((quoted, ""));
                    (part, after.split_once(',').map_or("", |(_, after)| after))
                }
                None => {
                    let (part, after) = rest.split_once(',').unwrap_or((rest, ""));
                    (part.trim(), after)
                }
            };
            match part.strip_prefix('/').and_then(|option| option.split_once(':')) {
                Some((name, value)) if name.bytes().all(|c| c.is_ascii_uppercase()) => {
                    own.options.push((name.into(), value.into()));
                }
                _ => own.args.push(part.into()),
            }
            rest = after.trim_start();
        }
        Some(own)
    }
    pub fn new(name: &str, args: &[&str]) -> Self {
        Self { name: name.into(), args: args.iter().map(|arg| (*arg).into()).collect(), options: vec![] }
    }
    pub fn write(&self) -> String {
        let quoted = |text: &str| {
            if text.is_empty() || text.parse::<i32>().is_err() { format!("\"{text}\"") } else { text.to_owned() }
        };
        let args = self.args.iter().map(|arg| quoted(arg));
        let options = self.options.iter().map(|(name, value)| format!("\"/{name}:{value}\""));
        format!("{} {}", self.name, args.chain(options).collect::<Vec<_>>().join(","))
    }

    pub fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }
    pub fn text(&self, i: usize) -> &str {
        self.args.get(i).map_or("", String::as_str)
    }
    pub fn number(&self, i: usize, default: i32) -> i32 {
        self.text(i).trim().parse().unwrap_or(default)
    }
    pub fn on(&self, i: usize, default: bool) -> bool {
        self.number(i, i32::from(default)) == 1
    }
    pub fn option(&self, name: &str) -> Option<&str> {
        self.options.iter().find(|(own, _)| own == name).map(|(_, value)| value.as_str())
    }
    pub fn set_option(&mut self, name: &str, value: String) {
        match self.options.iter_mut().find(|(own, _)| own == name) {
            Some((_, own)) => *own = value,
            None => self.options.push((name.into(), value)),
        }
    }
    pub fn size(&self, name: &str) -> i32 {
        self.option(name).and_then(|value| value.trim().parse().ok()).unwrap_or(0)
    }
    /// Left, top, right and bottom.
    pub fn place(&self) -> [i32; 4] {
        let mut parts = self.option("POS").unwrap_or_default().split(',').map(|n| n.trim().parse().unwrap_or(0));
        std::array::from_fn(|_| parts.next().unwrap_or(0))
    }
    pub fn colour(&self) -> [u8; 3] {
        self.option("COLOR").and_then(colour).unwrap_or([255; 3])
    }

    /// Whether both of its conditions let it run.
    pub fn allowed(&self, vars: &mut Vars) -> bool {
        let part = |text: &str| -> Option<(String, String, String)> {
            let (name, rest) = text.trim().strip_prefix('%')?.split_once('%')?;
            let (sign, rest) = (rest.get(..2)?, &rest[2..]);
            Some((name.into(), sign.into(), rest.into()))
        };
        if let Some(condition) = self.option("IF") {
            let Some((name, sign, rest)) = part(condition) else { return false };
            let right = vars.number(&rest);
            let order = vars.value(&name).cmp(&right);
            let yes = match sign.as_str() {
                "==" => order == Ordering::Equal,
                "<>" => order != Ordering::Equal,
                ">=" => order != Ordering::Less,
                "<=" => order != Ordering::Greater,
                ">>" => order == Ordering::Greater,
                "<<" => order == Ordering::Less,
                _ => {
                    vars.faults.push("数値変数に対して使用できない\n比較演算子が使用されました".into());
                    false
                }
            };
            if !yes {
                return false;
            }
        }
        if let Some(condition) = self.option("IFS") {
            let Some((name, sign, rest)) = part(condition) else { return false };
            let left = vars.string(&name);
            let right = match rest.strip_prefix('%') {
                Some(name) => vars.string(name.strip_suffix('%').unwrap_or(name)),
                None => rest,
            };
            return match sign.as_str() {
                "==" => left == right,
                "<>" => left != right,
                "<-" => left.contains(&right),
                _ => {
                    vars.faults.push("文字列変数に対して使用できない\n比較演算子が使用されました".into());
                    false
                }
            };
        }
        true
    }
}

/// Name of a variable between two marks.
pub(crate) fn bare(name: &str) -> &str {
    let marks = ['%', '$', '&'];
    let name = name.trim();
    name.strip_prefix(marks).map_or(name, |name| name.strip_suffix(marks).unwrap_or(name))
}

/// A window of the script on the engine's one canvas.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub head: &'static str,
    /// What the script draws on.
    pub rect: [i32; 4],
    pub framed: bool,
}
pub(crate) const BORDER: i32 = 3;
pub(crate) const CAPTION: i32 = 16;

const WINDOWS: [(&str, [i32; 4]); 6] = [
    ("Comic", [0, 0, 640, 480]),
    ("MessageWindow", [60, 350, 520, 110]),
    ("SelectWindow", [80, 220, 400, 110]),
    ("UserWindow1", [0, 0, 100, 100]),
    ("UserWindow2", [0, 0, 100, 100]),
    ("UserWindow3", [0, 0, 100, 100]),
];
/// Side of the picture of the time that is left.
pub(crate) const GAUGE: i32 = 150;

/// Where the windows of a script and its count down are, and the size of the
/// canvas that has room for all it uses.
pub(crate) fn layout(script: &Text) -> (Vec<Place>, [i32; 2], [i32; 2]) {
    let mut places: Vec<Place> = WINDOWS
        .iter()
        .enumerate()
        .map(|(i, (head, [x, y, w, h]))| {
            let number = |name: &str, default| script.number(head, name, default);
            let size = [number("ImageWidth", *w).clamp(1, 4096), number("ImageHeight", *h).clamp(1, 4096)];
            let framed = i > 0 && number("TitleBar", 1) != 0;
            let edge = if framed { [BORDER, BORDER + CAPTION] } else { [0; 2] };
            let at = if i == 0 { [0; 2] } else { [number("RelativeToMainX", *x), number("RelativeToMainY", *y)] };
            Place { head, rect: [at[0] + edge[0], at[1] + edge[1], size[0], size[1]], framed }
        })
        .collect();
    let mut used = [true, false, false, false, false, false];
    let mut timed = false;
    for line in script.books.iter().flat_map(|book| &book.pages).flat_map(|page| &page.lines) {
        let Some(command) = Command::parse(line) else { continue };
        if command.is("WindowShow") && command.on(0, true) {
            if let Some(used) = used.get_mut(command.size("WIN").max(0) as usize) {
                *used = true;
            }
        }
        timed |= command.size("TIME") > 0;
    }
    let mut gauge =
        [script.number("TimerWindow", "RelativeToMainX", 0), script.number("TimerWindow", "RelativeToMainY", 0)];
    let main = places[0].rect;
    let mut bounds = [0, 0, main[2], main[3]];
    let mut grow = |[x, y, w, h]: [i32; 4], framed: bool| {
        let edge = if framed { [BORDER, BORDER + CAPTION] } else { [0; 2] };
        // Something far away is a slip of the author, not a place to look at.
        if x.abs().max(y.abs()) <= 2048 {
            bounds[0] = bounds[0].min(x - edge[0]);
            bounds[1] = bounds[1].min(y - edge[1]);
            bounds[2] = bounds[2].max(x + w + edge[0]);
            bounds[3] = bounds[3].max(y + h + edge[0]);
        }
    };
    places.iter().zip(used).filter(|(_, used)| *used).for_each(|(place, _)| grow(place.rect, place.framed));
    if timed {
        grow([gauge[0] + BORDER, gauge[1] + BORDER + CAPTION, GAUGE, GAUGE], true);
    }
    for place in &mut places {
        place.rect[0] -= bounds[0];
        place.rect[1] -= bounds[1];
    }
    gauge = [gauge[0] - bounds[0] + BORDER, gauge[1] - bounds[1] + BORDER + CAPTION];
    (places, gauge, [bounds[2] - bounds[0], bounds[3] - bounds[1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_taken_apart_and_put_together() {
        let line = "MsgDlg \"a,b#\",1,\"KeyWait\",\"Normal\",0,1,0,\"/POS:5,6,7,8\",\"/IF:%x%>=2\",\"/COLOR:clRed\"";
        let command = Command::parse(line).unwrap();
        assert_eq!((command.text(0), command.args.len(), command.place()), ("a,b#", 7, [5, 6, 7, 8]));
        assert_eq!((command.on(5, false), command.colour()), (true, [255, 0, 0]));
        assert_eq!(command.write(), line);
        assert_eq!(Command::parse("// x"), None);
        assert_eq!(Command::parse("ClickAbleClear ,").unwrap().args, [""]);
    }

    #[test]
    fn conditions_compare_values_and_strings() {
        let mut vars = Vars::default();
        vars.values.insert("x".into(), 2);
        vars.strings.insert("s".into(), "abc".into());
        let mut check = |option: &str| Command::parse(&format!("A \"/{option}\"")).unwrap().allowed(&mut vars);
        assert!(check("IF:%x%==2") && check("IF:%x%>>1") && check("IF:%x%<=%x%") && check("IFS:%s%<-bc"));
        assert!(!check("IF:%x%<<2") && !check("IFS:%s%==bc") && !check("IF:%y%==1"));
        assert_eq!(vars.faults.len(), 1);
    }

    #[test]
    fn the_canvas_has_room_for_the_windows_in_use() {
        let mut script = Text::default();
        script.set("Comic", "ImageWidth", "308");
        script.set("Comic", "ImageHeight", "340");
        for (name, value) in [("ImageWidth", "95"), ("ImageHeight", "343"), ("RelativeToMainX", "-102"), ("RelativeToMainY", "-22")] {
            script.set("MessageWindow", name, value);
        }
        assert_eq!(layout(&script).2, [308, 340]);
        let lines = vec!["WindowShow 1,\"/WIN:1\"".into()];
        script.put_book(crate::block::Book { name: "a".into(), pages: vec![crate::block::Page { name: "b".into(), lines }] });
        let (places, _, canvas) = layout(&script);
        assert_eq!((canvas, places[0].rect), ([410, 365], [102, 22, 308, 340]));
        assert_eq!(places[1].rect, [3, 19, 95, 343]);
    }
}
