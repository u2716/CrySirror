// SPDX-License-Identifier: MPL-2.0
//! TextGenerator.ValidateHtmlTag records the current character count at
//! <a ...> and <link=...>. TextEditor indices still include the source tags.
use std::{borrow::Cow, ops::Range};

pub(in super::super) struct Markup<'a> {
    pub text: Cow<'a, str>,
    pub links: Vec<Range<usize>>,
    hidden: Vec<Range<usize>>,
}

impl Markup<'_> {
    // Tag delimiters must never become line breaks or contribute to the
    // font metrics. Skip them before the shared generator sees the text.
    pub(super) fn offsets(&self) -> impl Iterator<Item = usize> + '_ {
        let mut hidden = self.hidden.iter().peekable();
        let mut pos = 0;
        self.text
            .chars()
            .map(char::len_utf16)
            .chain([0])
            .map(move |len| {
                while hidden.peek().is_some_and(|r| r.start == pos) {
                    pos = hidden.next().unwrap().end;
                }
                let start = pos;
                pos += len;
                start
            })
    }
}

fn link_tag(body: &str) -> Option<(&str, bool)> {
    let closing = body.starts_with('/');
    let body = body.strip_prefix('/').unwrap_or(body);
    let name = body.split([' ', '=']).next()?;
    let rest = &body[name.len()..];
    if closing {
        return (rest.is_empty()
            && (name.eq_ignore_ascii_case("a") || name.eq_ignore_ascii_case("link")))
        .then_some((name, true));
    }
    // IMGUI accepts the full attributes of <a> (including href and line).
    if name.eq_ignore_ascii_case("a") && (rest.is_empty() || rest.starts_with(' '))
        || name.eq_ignore_ascii_case("link") && rest.starts_with('=')
    {
        let mut quote = None;
        for ch in rest.chars() {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() && matches!(ch, '"' | '\'') {
                quote = Some(ch);
            }
        }
        if quote.is_none() {
            return Some((name, false));
        }
    }
    None
}

pub(in super::super) fn parse(text: &str, rich: bool) -> Markup<'_> {
    let mut parsed = Markup {
        text: Cow::Borrowed(text),
        links: Vec::new(),
        hidden: Vec::new(),
    };
    if !rich || !text.contains('<') {
        return parsed;
    }
    let mut output = String::new();
    let mut pending: Option<(&str, usize)> = None;
    let mut at = 0;
    let mut prev = 0;
    let mut offset = 0;
    while let Some(pos) = text[at..].find('<') {
        let start = at + pos;
        let Some(n) = text[start + 1..].find(['<', '>']) else {
            break;
        };
        let end = start + 1 + n;
        if text.as_bytes()[end] == b'<' {
            at = end;
            continue;
        }
        at = end + 1;
        let Some((kind, closing)) = link_tag(&text[start + 1..end]) else {
            continue;
        };
        if closing && pending.is_none_or(|(open, _)| !open.eq_ignore_ascii_case(kind)) {
            continue;
        }
        let visible = &text[prev..start];
        output.push_str(visible);
        let lo = offset + visible.encode_utf16().count();
        offset = lo + text[start..at].encode_utf16().count();
        parsed.hidden.push(lo..offset);
        if closing {
            let (_, first) = pending.take().unwrap();
            parsed.links.push(first..lo);
        } else {
            pending = Some((kind, offset));
        }
        prev = at;
    }
    if prev != 0 {
        output.push_str(&text[prev..]);
        parsed.text = Cow::Owned(output);
    }
    parsed
}
