// SPDX-License-Identifier: MPL-2.0
use super::*;
use std::collections::VecDeque;

// 44AE30 counts single-byte characters as half cells. _n waits at the cursor,
// whereas _r and backslash-n move to the next row without waiting.
#[derive(Debug, Default)]
pub(super) struct Part {
    pub text: String,
    pub calls: Vec<i32>,
    readings: Vec<Ruby>,
}
#[derive(Debug)]
pub(super) struct Ruby {
    pub offset: usize,
    pub base: String,
    pub reading: String,
}
#[derive(Default)]
pub(super) struct Breaks<'a> {
    pub no_start: &'a str,
    pub no_end: &'a str,
}
fn cells(ch: char) -> usize {
    if ch.is_ascii() || matches!(ch, '\u{ff61}'..='\u{ff9f}') {
        1
    } else {
        2
    }
}
pub(super) fn parts(text: &str, columns: i32) -> VecDeque<Part> {
    wrap(text, columns, Breaks::default())
}
pub(super) fn wrap(mut text: &str, columns: i32, rules: Breaks<'_>) -> VecDeque<Part> {
    let mut parts = VecDeque::new();
    let mut part = Part::default();
    let width = if columns <= 0 {
        usize::MAX
    } else {
        2 * columns as usize
    };
    let mut col = 0;
    while !text.is_empty() {
        if let Some(rest) = text.strip_prefix("_n") {
            parts.push_back(std::mem::take(&mut part));
            text = rest;
            continue;
        }
        if let Some(rest) = text
            .strip_prefix("_r")
            .or_else(|| text.strip_prefix("\\n"))
            .or_else(|| text.strip_prefix("\r\n"))
        {
            part.text.push('\n');
            col = 0;
            text = rest;
            continue;
        }
        let mut token = None;
        let mut ruby = None;
        if let Some((pair, tail)) = text.strip_prefix('<').and_then(|s| s.split_once('>'))
            && let Some((base, reading)) = pair.split_once(',')
            && !base.is_empty()
            && !reading.is_empty()
            && !pair.contains(['\r', '\n'])
        {
            let advance: usize = base.chars().map(cells).sum();
            if col != 0 && col + advance > width {
                part.text.push('\n');
                col = 0;
            }
            if advance <= width {
                ruby = Some((base, reading));
            }
            token = Some((base, tail));
        } else if let Some((fields, tail)) = text.strip_prefix('[').and_then(|s| s.split_once(']'))
        {
            let mut fields = fields.split(',');
            if let (Some(base), Some(label)) = (fields.next(), fields.next()) {
                if let Some(id) = label.strip_prefix('*').and_then(|s| s.parse::<i32>().ok()) {
                    part.calls.push(id)
                }
                token = Some((base, tail))
            }
        }
        let (s, rest) =
            token.unwrap_or_else(|| text.split_at(text.chars().next().unwrap().len_utf8()));
        // 44AE30 moves an opening bracket or the character preceding a
        // run of closing punctuation to the next line with its neighbour.
        let advance = s.chars().map(cells).sum::<usize>();
        let mut reserve = 0;
        if col > 0 && col + advance <= width {
            if s.ends_with(|c| rules.no_end.contains(c)) {
                reserve = rest.chars().next().map_or(0, cells);
            }
            for c in rest.chars().take_while(|&c| rules.no_start.contains(c)) {
                reserve += cells(c);
                if col + advance + reserve > width {
                    break;
                }
            }
        }
        if col > 0 && col + advance + reserve > width {
            part.text.push('\n');
            col = 0
        }
        if let Some((base, reading)) = ruby {
            part.readings.push(Ruby {
                offset: part.text.len(),
                base: base.into(),
                reading: reading.into(),
            });
        }
        for ch in s.chars() {
            if ch == '\n' {
                col = 0
            } else {
                let step = cells(ch);
                if col + step > width {
                    part.text.push('\n');
                    col = 0
                }
                col += step;
            }
            part.text.push(ch);
        }
        text = rest;
    }
    if parts.is_empty() || !part.text.is_empty() || !part.calls.is_empty() {
        parts.push_back(part)
    }
    parts
}

impl stage::Stage {
    pub(super) fn visible_message(&self) -> &str {
        let Some((offset, start, step)) = self.reveal else {
            return &self.text;
        };
        let Some(part) = self.text.get(offset..) else {
            return &self.text;
        };
        let count = self.now.saturating_sub(start) / step.max(1) + 1;
        let Some((end, _)) = part.char_indices().nth(count as usize) else {
            return &self.text;
        };
        &self.text[..offset + end]
    }
    pub(super) fn cursor(&self) -> [i32; 2] {
        let size = self.message[3].clamp(8, 128);
        let mut pos = [self.message[1], self.message[2]];
        for c in self.text.chars() {
            if c == '\n' {
                pos[0] = self.message[1];
                pos[1] = pos[1].saturating_add(size + 11);
            } else {
                pos[0] = pos[0].saturating_add(if cells(c) == 1 { (size + 1) / 2 } else { size });
            }
        }
        pos
    }
    pub(super) fn clear_message(&mut self) {
        self.reveal = None;
        self.text.clear();
        self.ruby.clear();
    }
    pub(super) fn append_part(&mut self, part: &mut Part) {
        for mut r in part.readings.drain(..) {
            r.offset += self.text.len();
            self.ruby.push(r)
        }
        self.text.push_str(&part.text);
    }
}
impl Vm {
    pub(super) fn message_parts(&self, text: &str) -> VecDeque<Part> {
        let rule = |i| self.strings.get(&(11, i)).map_or("", |v| v[0].as_str());
        wrap(
            text,
            self.bands.get(&10).map_or(0, |a| a[0]),
            Breaks {
                no_start: rule(0),
                no_end: rule(1),
            },
        )
    }
    pub(super) fn reveal_part(&mut self) -> Result<()> {
        let mut part = self.parts.pop_front().context("MSC message segment")?;
        // 44AE30 selects normal, auto or script-forced text speed. 451C10
        // uses the separate post-message delay in units of 0.7 seconds.
        let offset = self.stage.text.len();
        self.stage.append_part(&mut part);
        let setting = |id| self.settings.get(&(id, 0)).copied().unwrap_or(0);
        let fast = setting(19) == 1;
        let forced = self.bands.get(&155).filter(|a| a[0] != 0);
        let speed = forced.map_or_else(|| setting(i32::from(self.auto)), |a| a[1]);
        let delay = forced.map_or_else(|| setting(2), |a| a[2]);
        let step = if self.skip || setting(19) == 2 {
            0
        } else {
            speed.clamp(0, 1000) as u64 * if fast { 3 } else { 6 }
        };
        let duration = step * (part.text.chars().count() as u64).saturating_sub(1);
        self.stage.reveal = (duration > 0).then_some((offset, self.clock, step));
        self.stage.auto_at =
            self.clock + duration + delay.clamp(0, 3600) as u64 * if fast { 560 } else { 700 };
        self.wait = Wait::Message;
        if !part.calls.is_empty() {
            ensure!(
                part.calls.len() <= 32 && self.suspended.len() < 16,
                "MSC inline script limit"
            );
            let source = self.frames.last().context("inline MSC context")?.clone();
            self.suspended.push((self.frames.len(), Wait::Message));
            for label in part.calls.into_iter().rev() {
                let mut call = source.label(label)?;
                call.inline = true;
                self.frames.push(call)
            }
            self.wait = Wait::Run;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_wait_and_line_controls() {
        let parts = parts("AB字_n_r<空,そら>[,*12,,]_n", 4);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].text, "AB字");
        assert_eq!(parts[1].text, "\n空");
        assert_eq!(parts[1].calls, [12]);
    }
    #[test]
    fn punctuation_and_ruby_across_clicks() {
        let mut parts = wrap(
            "前文。、_n「<空,そら>」",
            3,
            Breaks {
                no_start: "。、」",
                no_end: "「",
            },
        );
        let mut stage = stage::Stage::default();
        for part in &mut parts {
            stage.append_part(part)
        }
        assert_eq!(stage.text, "前\n文。、\n「空」");
        assert_eq!(&stage.text[stage.ruby[0].offset..], "空」");
        assert_eq!(stage.ruby[0].reading, "そら");
        stage.clear_message();
        assert!(stage.ruby.is_empty());
    }
    #[test]
    fn timed_segments_keep_utf8_boundaries_and_the_click_cursor() -> Result<()> {
        let mut vm = Vm::default();
        vm.stage.message = [1, 20, 15, 25, 1, 0, 0, 0];
        vm.settings.insert((0, 0), 5);
        vm.parts = parts("空A_r山", 8);
        vm.reveal_part()?;
        assert_eq!(vm.stage.visible_message(), "空");
        vm.stage.now = 30;
        assert_eq!(vm.stage.visible_message(), "空A");
        assert_eq!(vm.stage.cursor(), [45, 51]);
        vm.input(InputFrame {
            buttons_pressed: buttons::ENTER,
            ..Default::default()
        })?;
        assert_eq!(vm.stage.visible_message(), "空A\n山");
        assert!(matches!(vm.wait, Wait::Message));
        vm.bands.insert(155, [1, 0, 2, 0, 0, 0, 0, 0]);
        vm.parts = parts("終", 8);
        vm.reveal_part()?;
        vm.clock = 1399;
        vm.input(InputFrame::default())?;
        assert!(matches!(vm.wait, Wait::Message));
        vm.clock += 1;
        vm.input(InputFrame::default())?;
        assert!(matches!(vm.wait, Wait::Run));
        Ok(())
    }
    #[test]
    fn full_width_cells_are_not_split() {
        let p = parts("ab字次\\n末", 2);
        assert_eq!(p[0].text, "ab字\n次\n末");
    }
}
