// SPDX-License-Identifier: MPL-2.0
//! Single-byte Director collation. The two player families use distinct
//! ordering and equality relations. These permutations and non-ASCII folds
//! are reconstructed from the individual character comparisons published
//! with director-tests (D6 Mac/Win text-order, 6b08cb811d3f).
use super::*;
use std::cmp::Ordering;

const MAC_ORDER: [u8; 255] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32, 202, 33, 34, 199, 200, 210, 211, 35, 36, 37, 38, 39, 212, 213, 40, 41,
    42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65,
    231, 203, 229, 128, 204, 129, 97, 135, 136, 137, 138, 139, 140, 174, 190, 66, 98, 67, 130, 99,
    141, 68, 100, 69, 131, 233, 230, 232, 101, 142, 143, 144, 145, 70, 102, 222, 223, 71, 103, 72,
    104, 73, 234, 237, 235, 236, 105, 245, 146, 147, 148, 149, 74, 106, 75, 107, 76, 108, 77, 109,
    78, 132, 110, 150, 79, 238, 241, 239, 133, 205, 175, 111, 151, 152, 153, 154, 155, 191, 206,
    207, 80, 112, 81, 113, 82, 114, 83, 115, 167, 84, 116, 85, 242, 244, 243, 134, 117, 156, 157,
    158, 159, 86, 118, 87, 119, 88, 120, 89, 121, 216, 217, 90, 122, 91, 92, 93, 94, 95, 96, 123,
    124, 125, 126, 127, 160, 161, 162, 163, 164, 165, 166, 168, 169, 170, 171, 172, 173, 176, 177,
    178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 192, 193, 194, 195, 196, 197, 198,
    201, 208, 209, 214, 215, 218, 219, 220, 221, 224, 225, 226, 227, 228, 240, 246, 247, 248, 249,
    250, 251, 252, 253, 254, 255,
];
const MAC_FOLD: &[(u8, u8)] = &[
    (138, 128),
    (140, 129),
    (141, 130),
    (142, 131),
    (150, 132),
    (154, 133),
    (159, 134),
    (190, 174),
    (191, 175),
    (203, 136),
    (204, 139),
    (205, 155),
    (207, 206),
    (217, 216),
    (229, 137),
    (230, 144),
    (231, 135),
    (232, 145),
    (233, 143),
    (234, 146),
    (235, 148),
    (236, 149),
    (237, 147),
    (238, 151),
    (239, 153),
    (241, 152),
    (242, 156),
    (243, 158),
    (244, 157),
];
const WIN_ORDER: [u8; 255] = [
    1, 2, 3, 4, 5, 6, 7, 8, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
    127, 129, 141, 143, 144, 157, 39, 45, 173, 150, 151, 32, 160, 9, 10, 11, 12, 13, 33, 34, 35,
    36, 37, 38, 40, 41, 42, 44, 46, 47, 58, 59, 63, 64, 91, 92, 93, 94, 136, 95, 96, 123, 124, 125,
    126, 161, 166, 168, 175, 180, 184, 191, 152, 145, 146, 130, 147, 148, 132, 139, 155, 43, 60,
    61, 62, 177, 171, 187, 215, 247, 162, 163, 164, 165, 167, 169, 172, 174, 176, 181, 182, 183,
    134, 135, 149, 133, 137, 128, 48, 188, 189, 190, 49, 185, 50, 178, 51, 179, 52, 53, 54, 55, 56,
    57, 97, 65, 170, 225, 193, 224, 192, 226, 194, 228, 196, 227, 195, 229, 197, 230, 198, 98, 66,
    99, 67, 231, 199, 100, 68, 240, 208, 101, 69, 233, 201, 232, 200, 234, 202, 235, 203, 102, 70,
    131, 103, 71, 104, 72, 105, 73, 237, 205, 236, 204, 238, 206, 239, 207, 106, 74, 107, 75, 108,
    76, 109, 77, 110, 78, 241, 209, 111, 79, 186, 243, 211, 242, 210, 244, 212, 246, 214, 245, 213,
    248, 216, 156, 140, 112, 80, 113, 81, 114, 82, 115, 83, 154, 138, 223, 116, 84, 254, 222, 153,
    117, 85, 250, 218, 249, 217, 251, 219, 252, 220, 118, 86, 119, 87, 120, 88, 121, 89, 253, 221,
    255, 159, 122, 90, 158, 142,
];
const WIN_FOLD: &[(u8, u8)] = &[
    (154, 138),
    (156, 140),
    (224, 192),
    (225, 193),
    (226, 194),
    (227, 195),
    (228, 196),
    (229, 197),
    (230, 198),
    (231, 199),
    (232, 200),
    (233, 201),
    (234, 202),
    (235, 203),
    (236, 204),
    (237, 205),
    (238, 206),
    (239, 207),
    (240, 208),
    (241, 152),
    (242, 140),
    (243, 158),
    (244, 157),
    (245, 213),
    (246, 214),
    (248, 216),
    (249, 217),
    (250, 218),
    (251, 219),
    (252, 220),
    (253, 221),
    (254, 222),
    (255, 159),
];
struct Alphabet {
    decode: [char; 256],
    weights: std::collections::HashMap<char, (u32, u32, u32)>,
}
fn alphabet(win: bool) -> &'static Alphabet {
    use std::sync::OnceLock;
    static WIN: OnceLock<Alphabet> = OnceLock::new();
    static MAC: OnceLock<Alphabet> = OnceLock::new();
    (if win { &WIN } else { &MAC }).get_or_init(|| {
        let (order, fold, encoding) = if win {
            (&WIN_ORDER, WIN_FOLD, encoding_rs::WINDOWS_1252)
        } else {
            (&MAC_ORDER, MAC_FOLD, encoding_rs::MACINTOSH)
        };
        let decode = std::array::from_fn(|i| {
            encoding
                .decode_without_bom_handling(&[i as u8])
                .0
                .chars()
                .next()
                .unwrap()
        });
        let mut rank = [0; 256];
        for (n, &i) in order.iter().enumerate() {
            rank[i as usize] = n as u32 + 1;
        }
        // Dotless i shares its primary sort position, not its equality class.
        if !win {
            rank[245] = rank[b'i' as usize]
        }
        let mut classes = std::array::from_fn::<_, 256, _>(|i| (i as u8).to_ascii_uppercase());
        for &(a, b) in fold {
            classes[a as usize] = b
        }
        // A group must be contiguous in the measured byte order. Pairwise
        // case folding alone would produce a non-transitive comparison for
        // strings containing accents between uppercase and lowercase ranks.
        let mut primary = rank;
        for i in 0..256 {
            let a = rank[i];
            let b = rank[classes[i] as usize];
            if win && a.abs_diff(b) > 1 {
                continue;
            }
            let low = a.min(b);
            let high = a.max(b);
            let start = (0..256)
                .filter(|&k| (low..=high).contains(&rank[k]))
                .map(|k| primary[k])
                .min()
                .unwrap();
            for k in 0..256 {
                if (low..=high).contains(&rank[k]) || (start..=high).contains(&primary[k]) {
                    primary[k] = start
                }
            }
        }
        let weights = decode
            .iter()
            .enumerate()
            .map(|(i, &c)| (c, (rank[i], classes[i] as u32, primary[i])))
            .collect();
        Alphabet { decode, weights }
    })
}
pub(super) fn character(win: bool, i: u8) -> char {
    alphabet(win).decode[i as usize]
}
pub(super) fn compare(win: bool, eq: bool, l: &str, r: &str) -> Ordering {
    let table = alphabet(win);
    let weight = |c: char| {
        table
            .weights
            .get(&c)
            .copied()
            .unwrap_or((256 + c as u32, 256 + c as u32, 256 + c as u32))
    };
    // Case decides ties after the full word, not before a later
    // primary difference or a prefix boundary.
    // Windows word ordering defers embedded hyphens to a punctuation
    // tie-break. A standalone punctuation mark retains its own weight.
    let letters = |s: &str| win && !eq && s.contains('-') && s.chars().any(|c| c != '-');
    let (skip_l, skip_r) = (letters(l), letters(r));
    let mut left = l.chars().filter(|&c| !skip_l || c != '-');
    let mut right = r.chars().filter(|&c| !skip_r || c != '-');
    let mut tie = Ordering::Equal;
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) if a != b => {
                let (x, c, primary_x) = weight(a);
                let (y, d, primary_y) = weight(b);
                if eq && c != d {
                    return c.cmp(&d);
                }
                if !eq && primary_x != primary_y {
                    return primary_x.cmp(&primary_y);
                }
                if !eq && tie.is_eq() {
                    tie = x.cmp(&y)
                }
            }
            (Some(_), Some(_)) => {}
            (None, None) => {
                return if skip_l || skip_r {
                    tie.then_with(|| {
                        l.match_indices('-')
                            .map(|p| p.0)
                            .cmp(r.match_indices('-').map(|p| p.0))
                    })
                } else {
                    tie
                };
            }
            (None, Some(_)) => return Ordering::Less,
            _ => return Ordering::Greater,
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub(super) enum Items {
    Linear(Vec<Value>),
    Keyed(Vec<(Value, Value)>),
}
impl Items {
    fn values(&self) -> impl Iterator<Item = &Value> {
        let (a, b): (&[Value], &[(Value, Value)]) = match self {
            Self::Linear(a) => (a, &[]),
            Self::Keyed(b) => (&[], b),
        };
        a.iter().chain(b.iter().flat_map(|(k, v)| [k, v]))
    }
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Linear(a) => a.len(),
            Self::Keyed(b) => b.len(),
        }
    }
    pub(super) fn sort(&mut self, win: bool) -> Result<()> {
        let mut kind = None;
        let mut check = |v: &Value| -> Result<()> {
            let k = match v {
                Int(_) => 0,
                Text(_) => 1,
                Symbol(_) => 2,
                _ => bail!("unsupported sort key"),
            };
            ensure!(
                kind.replace(k).is_none_or(|prev| prev == k),
                "heterogeneous sort keys"
            );
            Ok(())
        };
        match self {
            Self::Linear(a) => {
                a.iter().try_for_each(&mut check)?;
                a.sort_by(|a, b| key_cmp(win, a, b));
            }
            Self::Keyed(a) => {
                a.iter().map(|(k, _)| k).try_for_each(&mut check)?;
                a.sort_by(|a, b| key_cmp(win, &a.0, &b.0));
            }
        }
        Ok(())
    }
    pub(super) fn near(&self, win: bool, needle: &Value) -> Result<Value> {
        let Self::Keyed(pairs) = self else {
            bail!("findPosNear requires property list")
        };
        for (i, (k, _)) in pairs.iter().enumerate() {
            ensure!(
                matches!(
                    (k, needle),
                    (Int(_), Int(_)) | (Text(_), Text(_)) | (Symbol(_), Symbol(_))
                ),
                "incompatible property key"
            );
            if !key_cmp(win, k, needle).is_lt() {
                return Ok(Int(i as i32 + 1));
            }
        }
        Ok(Int(pairs.len() as i32 + 1))
    }
}
fn key_cmp(win: bool, a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Int(a), Int(b)) => a.cmp(b),
        (Text(a), Text(b)) | (Symbol(a), Symbol(b)) => compare(win, false, a, b),
        _ => unreachable!("validated sort keys"),
    }
}

// Lists have reference identity. IDs survive snapshots. A newly constructed
// list can only contain older lists, so validation can reject cycles upfront.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Lists(pub BTreeMap<u32, Items>);
impl Lists {
    pub(super) fn insert(&mut self, items: Items) -> Result<Value> {
        ensure!(self.0.len() < 1024, "list heap limit");
        let id = self
            .0
            .last_key_value()
            .map_or(0, |(k, _)| *k)
            .checked_add(1)
            .context("list id")?;
        self.measure(&items, id)?;
        self.0.insert(id, items);
        Ok(List(id))
    }
    fn measure(&self, items: &Items, id: u32) -> Result<usize> {
        let mut n = 0;
        self.visit(items, id, 0, &mut n)?;
        Ok(n)
    }
    fn visit(&self, items: &Items, id: u32, depth: usize, n: &mut usize) -> Result<()> {
        ensure!(depth < 16, "list depth");
        for v in items.values() {
            *n += 1;
            if let Text(t) | Symbol(t) = v {
                *n += t.len()
            }
            ensure!(*n <= 8192, "list size limit");
            if let List(child) = v {
                ensure!(*child < id, "list cycle");
                self.visit(self.get(*child)?, *child, depth + 1, n)?;
            }
        }
        Ok(())
    }
    pub(super) fn valid(&self) -> bool {
        self.0.len() <= 1024 && self.0.iter().all(|(&k, v)| self.measure(v, k).is_ok())
    }
    pub(super) fn get(&self, id: u32) -> Result<&Items> {
        self.0.get(&id).context("invalid list")
    }
    pub(super) fn retain<'a>(&mut self, roots: impl Iterator<Item = &'a Value>) {
        let mut live = std::collections::BTreeSet::new();
        let mut mark = |v: &Value| {
            if let List(id) = v {
                live.insert(*id);
            }
        };
        roots.for_each(&mut mark);
        for (&id, items) in self.0.iter().rev() {
            if live.contains(&id) {
                for v in items.values() {
                    if let List(i) = v {
                        live.insert(*i);
                    }
                }
            }
        }
        self.0.retain(|i, _| live.contains(i));
    }
    pub(super) fn format(&self, id: u32) -> String {
        let inner = match self.get(id) {
            Ok(Items::Linear(a)) => a.iter().map(|v| v.literal(self)).collect::<Vec<_>>(),
            Ok(Items::Keyed(a)) => a
                .iter()
                .map(|(k, v)| format!("{}: {}", k.literal(self), v.literal(self)))
                .collect(),
            Err(_) => return "<Void>".into(),
        };
        format!("[{}]", inner.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_order_and_character_equality_are_distinct() {
        for win in [false, true] {
            assert_eq!(compare(win, true, "MiXeD", "mixed"), Ordering::Equal);
            assert_eq!(compare(win, false, "Aa", "ab"), Ordering::Less);
            assert_eq!(compare(win, false, "a", "A").is_lt(), win);
            assert_eq!(compare(win, false, "co-op", "coop").is_gt(), win);
            let mut words: Vec<_> = (1..=255)
                .flat_map(|i| {
                    ["", "a", "Z"].map(move |suffix| format!("{}{suffix}", character(win, i)))
                })
                .collect();
            words.sort_by(|a, b| compare(win, false, a, b));
            for (i, a) in words.iter().enumerate() {
                assert!(
                    words[i..]
                        .iter()
                        .all(|b| !compare(win, false, a, b).is_gt())
                );
            }
        }
    }
    #[test]
    fn aliased_lists_sort_in_place_and_survive_restore() -> Result<()> {
        let mut lists = Lists::default();
        let list = lists.insert(Items::Linear(vec![Int(2), Int(1)]))?;
        let alias = lists.insert(Items::Linear(vec![list.clone()]))?;
        let mut lists: Lists = serde_json::from_slice(&serde_json::to_vec(&lists)?)?;
        lists.retain(std::iter::once(&alias));
        assert_eq!(alias.text(&lists), "[[2, 1]]");
        let List(id) = list else { unreachable!() };
        lists.0.get_mut(&id).unwrap().sort(false)?;
        assert_eq!(alias.text(&lists), "[[1, 2]]");
        assert!(lists.valid());
        lists.0.insert(id, Items::Linear(vec![alias]));
        assert!(!lists.valid());
        Ok(())
    }
}
