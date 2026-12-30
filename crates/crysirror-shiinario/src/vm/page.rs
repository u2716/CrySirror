// SPDX-License-Identifier: MPL-2.0
//! Code page of a release. The Chinese releases have it as constants of the
//! program: CreateFontA gets its character set and CharNextExA its number.

use encoding_rs::Encoding;

/// Full-width character of every byte, with kana as hiragana and then as
/// katakana. The words are as the program stores them in the record.
static WIDE: &[u8; 1024] = include_bytes!("zenkaku.bin");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Japanese,
    Simplified,
    Korean,
    Traditional,
}

impl Page {
    /// By the name that settings of a project use.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "sjis" => Self::Japanese,
            "gbk" => Self::Simplified,
            "korean" => Self::Korean,
            "big5" => Self::Traditional,
            _ => return None,
        })
    }
    /// The name that `named` takes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Japanese => "sjis",
            Self::Simplified => "gbk",
            Self::Korean => "korean",
            Self::Traditional => "big5",
        }
    }
    pub fn encoding(self) -> &'static Encoding {
        match self {
            Self::Japanese => encoding_rs::SHIFT_JIS,
            Self::Simplified => encoding_rs::GBK,
            Self::Korean => encoding_rs::EUC_KR,
            Self::Traditional => encoding_rs::BIG5,
        }
    }
    pub fn number(self) -> u32 {
        match self {
            Self::Japanese => 932,
            Self::Simplified => 936,
            Self::Korean => 949,
            Self::Traditional => 950,
        }
    }
    /// Character set of Windows fonts.
    pub fn charset(self) -> u32 {
        match self {
            Self::Japanese => 128,
            Self::Simplified => 134,
            Self::Korean => 129,
            Self::Traditional => 136,
        }
    }
    /// Its bit among the code pages of a font.
    pub fn font_bit(self) -> u32 {
        match self {
            Self::Japanese => 1 << 17,
            Self::Simplified => 1 << 18,
            Self::Korean => 1 << 19,
            Self::Traditional => 1 << 20,
        }
    }
    /// The first byte of two.
    pub fn lead(self, b: u8) -> bool {
        match self {
            Self::Japanese => matches!(b, 0x81..=0x9f | 0xe0..=0xfc),
            _ => matches!(b, 0x81..=0xfe),
        }
    }
    pub fn decode(self, bytes: &[u8]) -> String {
        self.encoding().decode_without_bom_handling(bytes).0.into_owned()
    }
    pub fn encode(self, text: &str) -> Vec<u8> {
        self.encoding().encode(text).0.into_owned()
    }
    /// The full-width form of a byte. The table of the traditional Chinese
    /// program has nothing but spaces, and no kana. The other two are not
    /// known and have the forms of their own code page.
    pub fn wide(self, b: u8, katakana: bool) -> Vec<u8> {
        match self {
            Self::Japanese => {
                let k = 2 * (usize::from(b) + if katakana { 0x100 } else { 0 });
                WIDE[k..k + 2].to_vec()
            }
            Self::Traditional if katakana && b != 2 => vec![0, 0],
            Self::Traditional => vec![0x40, 0xa1],
            _ => {
                let c = match b {
                    0x21..=0x7e => char::from_u32(0xfee0 + u32::from(b)),
                    _ => Some('\u{3000}'),
                };
                let mut wide = self.encode(&c.unwrap_or('\u{3000}').to_string());
                wide.reverse();
                wide
            }
        }
    }

    /// The code page of a program, whose wrapper is off.
    pub fn of_program(code: &[u8]) -> Self {
        let others = [Self::Simplified, Self::Korean, Self::Traditional];
        // CreateFontA(.., charset, 0, 0, ..), pushed from the right.
        let font = |page: Self| {
            let mut push = vec![0x6a, 0, 0x6a, 0, 0x68];
            push.extend(page.charset().to_le_bytes());
            code.windows(push.len()).enumerate().any(|(at, w)| {
                w == push && code[at..].iter().take(64).zip(&code[at + 1..]).any(|(a, b)| (*a, *b) == (0xff, 0x15))
            })
        };
        // CharNextExA(number, ..) through a register or the import.
        let next = |page: Self| {
            let mut push = vec![0x68];
            push.extend(page.number().to_le_bytes());
            code.windows(7).any(|w| w[..5] == push && w[5] == 0xff && w[6] >= 0x15)
        };
        let found = others.into_iter().find(|p| font(*p));
        found.or_else(|| others.into_iter().find(|p| next(*p))).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_name_their_code_page() {
        let mut code = vec![0x90; 16];
        code.extend(b"\x6a\0\x6a\0\x68\x80\0\0\0\x52\x50\xff\x15\0\0\0\0");
        assert_eq!(Page::of_program(&code), Page::Japanese);
        code[21] = 0x88;
        assert_eq!(Page::of_program(&code), Page::Traditional);
        assert_eq!(Page::of_program(b"\x68\xa8\x03\0\0\xff\xd5\x90"), Page::Simplified);
        assert_eq!(Page::of_program(b""), Page::Japanese);
    }

    #[test]
    fn bytes_and_wide_forms() {
        assert!(Page::Traditional.lead(0xa1) && !Page::Japanese.lead(0xa1));
        assert_eq!(Page::Japanese.wide(b'0', false), [0x4f, 0x82]);
        assert_eq!(Page::Traditional.wide(b'0', false), [0x40, 0xa1]);
        assert_eq!(Page::Simplified.wide(b'0', false), [0xb0, 0xa3]);
        assert_eq!(Page::Traditional.decode(&Page::Traditional.encode("花與乙女")), "花與乙女");
    }
}
