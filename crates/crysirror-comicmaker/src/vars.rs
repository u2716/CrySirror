// SPDX-License-Identifier: MPL-2.0
//! Variables of scripts, the values the system gives, and names in texts.
use crysirror_core::service::CivilTime;
use std::collections::BTreeMap;

/// What the names that begin with `@` are read from.
#[derive(Clone, Default)]
pub(crate) struct Around {
    pub civil: Option<CivilTime>,
    /// Milliseconds since `civil` was asked for, and since the start.
    pub since: u64,
    pub running: u64,
    pub random_max: i32,
    /// Names of the third generation are known, and new variables are made.
    pub third: bool,
    /// The heads of the script and the name of the package.
    pub heads: Vec<crate::block::Head>,
    pub file: String,
}

#[derive(Clone, Default)]
pub(crate) struct Vars {
    pub values: BTreeMap<String, i32>,
    pub strings: BTreeMap<String, String>,
    pub around: Around,
    /// What a script did wrong, for a message.
    pub faults: Vec<String>,
    seed: u64,
}

/// Year, month, day, hour, minute, second and the day of the week.
fn date(around: &Around) -> [i32; 7] {
    let Some(civil) = &around.civil else { return [2000, 1, 1, 0, 0, 0, 6] };
    let local = civil.unix_ms + around.since as i64 + i64::from(civil.utc_offset_seconds) * 1000;
    let (days, ms) = (local.div_euclid(86_400_000), local.rem_euclid(86_400_000));
    // Days to a date of the Gregorian calendar, counted in eras of 400 years.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day = shifted.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let of_year = day - (365 * year + year / 4 - year / 100);
    let part = (5 * of_year + 2) / 153;
    let month = if part < 10 { part + 3 } else { part - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    let seconds = ms / 1000;
    [
        year as i32,
        month as i32,
        (of_year - (153 * part + 2) / 5 + 1) as i32,
        (seconds / 3600) as i32,
        (seconds / 60 % 60) as i32,
        (seconds % 60) as i32,
        (days + 4).rem_euclid(7) as i32,
    ]
}

impl Vars {
    pub fn stir(&mut self, seed: u64) {
        self.seed ^= seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    }
    pub fn random(&mut self, below: i32) -> i32 {
        self.seed = self.seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        if below <= 0 { 0 } else { ((self.seed >> 33) % below as u64) as i32 }
    }
    /// `@head:name`.
    fn head(&self, name: &str) -> Option<&str> {
        let (head, name) = name.strip_prefix('@')?.split_once(':')?;
        let head = self.around.heads.iter().find(|own| own.name.eq_ignore_ascii_case(head))?;
        head.values.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
    pub fn value(&mut self, name: &str) -> i32 {
        if !name.starts_with('@') {
            let value = self.values.get(name).copied();
            if value.is_none() && !self.around.third {
                self.faults.push(format!("数値変数“{name}”は存在しません"));
            }
            return value.unwrap_or(0);
        }
        let [year, month, day, hour, minute, second, _] = date(&self.around);
        match name {
            "@乱数" => self.random(self.around.random_max),
            "@年月日" => year * 10_000 + month * 100 + day,
            "@年" => year,
            "@月" => month,
            "@日" => day,
            "@時分秒" => hour * 10_000 + minute * 100 + second,
            "@時" => hour,
            "@分" => minute,
            "@秒" => second,
            "@経過時間" => (self.around.running / 1000) as i32,
            _ if self.around.third && name == "@Version" => 3120,
            _ if self.around.third && name == "@CommandVersion" => 20,
            _ => self.head(name).and_then(|value| value.trim().parse().ok()).unwrap_or(0),
        }
    }
    pub fn string(&mut self, name: &str) -> String {
        if !name.starts_with('@') {
            let string = self.strings.get(name).cloned();
            if string.is_none() && !self.around.third {
                self.faults.push(format!("文字列変数“{name}”は存在しません"));
                return "<未定義変数>".into();
            }
            return string.unwrap_or_default();
        }
        match name {
            "@曜日" => ["日", "月", "火", "水", "木", "金", "土"][date(&self.around)[6] as usize].into(),
            _ if name == "@ScriptFile" => self.around.file.clone(),
            _ => self.head(name).unwrap_or_default().into(),
        }
    }
    /// What the system gives cannot be changed. The first two generations know
    /// only the variables that the head of the script lists.
    pub fn set_value(&mut self, name: &str, value: i32) {
        if !name.starts_with('@') && (self.around.third || self.values.contains_key(name)) {
            self.values.insert(name.to_owned(), value);
        }
    }
    pub fn set_string(&mut self, name: &str, value: String) {
        if !name.starts_with('@') && (self.around.third || self.strings.contains_key(name)) {
            self.strings.insert(name.to_owned(), value);
        }
    }

    /// A number, or the variable between two percent signs.
    pub fn number(&mut self, text: &str) -> i32 {
        match text.strip_prefix('%') {
            Some(name) => self.value(name.strip_suffix('%').unwrap_or(name)),
            None => text.trim().parse().unwrap_or(0),
        }
    }
    /// Texts of the third generation. One that cannot be taken apart becomes
    /// what the program says about it.
    pub fn expand_third(&mut self, text: &str) -> String {
        let wrong = |mark: char| format!("メッセージ解析エラー：\"{mark}\"の数が合いません。");
        if text.matches('$').count() % 2 == 1 {
            return wrong('$');
        }
        let text = pairs(text, '$', |name| self.string(name));
        if text.matches('%').count() % 2 == 1 {
            return wrong('%');
        }
        pairs(&text, '%', |name| self.value(name).to_string())
    }
    /// Puts strings, then values in the place of their names.
    pub fn expand(&mut self, text: &str, string: char) -> String {
        let text = pairs(text, string, |name| self.string(name));
        pairs(&text, '%', |name| self.value(name).to_string())
    }
}

fn pairs(text: &str, mark: char, mut value: impl FnMut(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(mark) {
        let Some((name, after)) = after.split_once(mark) else { break };
        out += before;
        out += &value(name);
        rest = after;
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_take_strings_first_and_then_values() {
        let mut vars = Vars::default();
        vars.around.third = true;
        vars.set_string("名", "%数%人".into());
        vars.set_value("数", -3);
        assert_eq!(vars.expand("&名&と%数%、100%", '&'), "-3人と-3、100%");
        assert_eq!(vars.expand_third("$名$と%数%"), "-3人と-3");
        assert!(vars.expand_third("100%").starts_with("メッセージ解析エラー：\"%\""));
        assert_eq!((vars.number("%数%"), vars.number("12"), vars.number("x")), (-3, 12, 0));
    }

    #[test]
    fn the_clock_gives_local_dates() {
        let civil = CivilTime { unix_ms: 951_782_400_000, utc_offset_seconds: 32_400, client: crysirror_core::state::ClientId(1), year: 2000, month: 2, day: 29, hour: 9, minute: 0, second: 0, millisecond: 0 };
        let mut vars = Vars::default();
        vars.around = Around { civil: Some(civil), since: 61_000, ..Around::default() };
        assert_eq!((vars.value("@年月日"), vars.value("@時分秒")), (20_000_229, 90_101));
        assert_eq!(vars.string("@曜日"), "火");
        vars.set_value("@年", 1);
        assert!(vars.values.is_empty());
    }
}
