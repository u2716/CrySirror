// SPDX-License-Identifier: MPL-2.0
//! The block text of scripts and saves: heads of `name=value` lines, and books
//! of pages of command lines.
use std::fmt::Write as _;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Page {
    pub name: String,
    pub lines: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Book {
    pub name: String,
    pub pages: Vec<Page>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Head {
    pub name: String,
    pub values: Vec<(String, String)>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Text {
    pub heads: Vec<Head>,
    pub books: Vec<Book>,
}

pub(crate) fn decode(bytes: &[u8]) -> String {
    encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes).0.into_owned()
}
pub(crate) fn encode(text: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
}

/// `<kind="name">`, in any case.
fn opens<'a>(line: &'a str, kind: &str) -> Option<&'a str> {
    let rest = line.trim().strip_prefix('<')?;
    let head = rest.get(..kind.len())?;
    let rest = rest[kind.len()..].trim_start();
    let name = head.eq_ignore_ascii_case(kind).then(|| rest.strip_prefix('='))??;
    let name = name.trim().strip_suffix('>')?.trim();
    Some(name.strip_prefix('"').and_then(|name| name.strip_suffix('"')).unwrap_or(name))
}
fn closes(line: &str, kind: &str) -> bool {
    let line = line.trim();
    line.strip_prefix('<')
        .and_then(|line| line.strip_suffix('>'))
        .and_then(|line| line.split_once(' '))
        .is_some_and(|(own, end)| own.eq_ignore_ascii_case(kind) && end.trim().eq_ignore_ascii_case("end"))
}

enum In {
    Nothing,
    Head,
    Page,
}

impl Text {
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        let mut place = In::Nothing;
        for line in text.lines() {
            if let Some(name) = opens(line, "Head") {
                out.heads.push(Head { name: name.into(), values: vec![] });
                place = In::Head;
            } else if let Some(name) = opens(line, "Book") {
                out.books.push(Book { name: name.into(), pages: vec![] });
                place = In::Nothing;
            } else if let Some(name) = opens(line, "Page") {
                if out.books.is_empty() {
                    out.books.push(Book::default());
                }
                if let Some(book) = out.books.last_mut() {
                    book.pages.push(Page { name: name.into(), lines: vec![] });
                }
                place = In::Page;
            } else if ["Head", "Book", "Page"].iter().any(|kind| closes(line, kind)) {
                place = In::Nothing;
            } else {
                match place {
                    In::Nothing => {}
                    In::Head => {
                        if let (Some(head), Some((name, value))) = (out.heads.last_mut(), line.split_once('=')) {
                            head.values.push((name.trim().into(), value.into()));
                        }
                    }
                    In::Page => {
                        if let Some(page) = out.books.last_mut().and_then(|book| book.pages.last_mut()) {
                            page.lines.push(line.into());
                        }
                    }
                }
            }
        }
        out
    }
    pub fn write(&self) -> String {
        let mut out = String::new();
        for head in &self.heads {
            let _ = write!(out, "<Head=\"{}\">\r\n", head.name);
            for (name, value) in &head.values {
                let _ = write!(out, "{name}={value}\r\n");
            }
            out += "<Head End>\r\n";
        }
        for book in &self.books {
            let _ = write!(out, "<Book=\"{}\">\r\n", book.name);
            for page in &book.pages {
                let _ = write!(out, "<Page=\"{}\">\r\n", page.name);
                for line in &page.lines {
                    let _ = write!(out, "{line}\r\n");
                }
                out += "<Page End>\r\n";
            }
            out += "<Book End>\r\n";
        }
        out
    }

    pub fn head(&self, name: &str) -> Option<&Head> {
        self.heads.iter().find(|head| head.name.eq_ignore_ascii_case(name))
    }
    pub fn value(&self, head: &str, name: &str) -> Option<&str> {
        let head = self.head(head)?;
        head.values.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
    pub fn text(&self, head: &str, name: &str, default: &str) -> String {
        self.value(head, name).unwrap_or(default).to_owned()
    }
    pub fn number(&self, head: &str, name: &str, default: i32) -> i32 {
        self.value(head, name).and_then(|value| value.trim().parse().ok()).unwrap_or(default)
    }
    pub fn set(&mut self, head: &str, name: &str, value: &str) {
        let at = self.heads.iter().position(|own| own.name.eq_ignore_ascii_case(head)).unwrap_or_else(|| {
            self.heads.push(Head { name: head.into(), values: vec![] });
            self.heads.len() - 1
        });
        let values = &mut self.heads[at].values;
        match values.iter_mut().find(|(own, _)| own.eq_ignore_ascii_case(name)) {
            Some((_, own)) => *own = value.into(),
            None => values.push((name.into(), value.into())),
        }
    }

    pub fn book(&self, name: &str) -> Option<&Book> {
        self.books.iter().find(|book| book.name.eq_ignore_ascii_case(name))
    }
    pub fn page(&self, book: &str, page: &str) -> Option<&[String]> {
        self.book(book)?.page(page)
    }
    pub fn put_book(&mut self, book: Book) {
        match self.books.iter_mut().find(|own| own.name.eq_ignore_ascii_case(&book.name)) {
            Some(own) => *own = book,
            None => self.books.push(book),
        }
    }
}
impl Book {
    pub fn page(&self, name: &str) -> Option<&[String]> {
        let page = self.pages.iter().find(|page| page.name.eq_ignore_ascii_case(name))?;
        Some(&page.lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_read_back_as_written() {
        let text = "<Head=\"Comic\">\r\nTitle=a=b\r\n<Head End>\r\n<Book=\"本\">\r\n<Page=\"一\">\r\nMusicStop\r\n<Page End>\r\n<Book End>\r\n";
        let mut own = Text::parse(text);
        assert_eq!(own.value("comic", "title"), Some("a=b"));
        assert_eq!(own.page("本", "一"), Some(&["MusicStop".to_owned()][..]));
        assert_eq!(own.write(), text);
        own.set("Comic", "Title", "c");
        own.set("New", "x", "1");
        assert_eq!((own.text("Comic", "Title", ""), own.number("New", "x", 0)), ("c".into(), 1));
    }
}
