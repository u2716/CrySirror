// SPDX-License-Identifier: MPL-2.0
//! Script linkage and classic XObject messages. Never load a native plug-in.
use super::*;
impl Scripts {
    pub fn import(&mut self, mut library: Scripts) -> Result<()> {
        self.calendar |= library.calendar;
        let mut slots: BTreeMap<String, u16> = self
            .names
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), i as u16))
            .collect();
        let mut remap = Vec::new();
        for (key, symbol) in library.names.into_iter().zip(library.symbols) {
            let slot = if let Some(&id) = slots.get(&key) {
                id
            } else {
                let id = u16::try_from(self.names.len())?;
                slots.insert(key.clone(), id);
                self.names.push(key);
                self.symbols.push(symbol);
                id
            };
            remap.push(slot);
        }
        let remap: Arc<[u16]> = remap.into();
        let mut free = u16::MAX;
        for old in library.movies {
            let mut script = library
                .members
                .remove(&old)
                .context("invalid shared script")?;
            script.link = Some(remap.clone());
            while self.members.contains_key(&free) {
                free = free.checked_sub(1).context("no shared script slot")?
            }
            self.members.insert(free, script);
            self.movies.push(free);
        }
        Ok(())
    }
}
impl State {
    pub(super) fn calendar(&self, prop: i32) -> Result<Value> {
        let t = self.civil.context("civil clock unavailable")?;
        let hour = (t.hour + 11) % 12 + 1;
        let am = if t.hour < 12 { "AM" } else { "PM" };
        let text = match prop {
            6 | 7 => format!("{hour}:{:02} {am}", t.minute),
            8 => format!("{hour}:{:02}:{:02} {am}", t.minute, t.second),
            9 => format!("{}/{}/{:02}", t.month, t.day, t.year % 100),
            10 | 11 => {
                let month = [
                    "January",
                    "February",
                    "March",
                    "April",
                    "May",
                    "June",
                    "July",
                    "August",
                    "September",
                    "October",
                    "November",
                    "December",
                ][t.month as usize - 1];
                let day = [
                    "Sunday",
                    "Monday",
                    "Tuesday",
                    "Wednesday",
                    "Thursday",
                    "Friday",
                    "Saturday",
                ][crysirror_core::service::civil_weekday(t.year, t.month, t.day)
                    .context("invalid date")? as usize];
                let short = |s: &'static str| if prop == 10 { &s[..3] } else { s };
                format!("{}, {} {}, {}", short(day), short(month), t.day, t.year)
            }
            _ => bail!("unsupported calendar property {prop}"),
        };
        Ok(Text(text))
    }
    pub(super) fn test_object(&mut self, values: &[Value]) -> Result<Value> {
        match values {
            [Symbol(k)] if k.eq_ignore_ascii_case("misrealdirector") => Ok(Int(0)),
            [Symbol(k), Text(path)] if k.eq_ignore_ascii_case("mscreenshot") => {
                ensure!(
                    !path.is_empty()
                        && path.len() <= 120
                        && !path.contains(['/', ':', '\\'])
                        && !path.chars().any(char::is_control),
                    "invalid screenshot name"
                );
                ensure!(self.capture.is_none(), "screenshot already requested");
                self.capture = Some(path.clone());
                Ok(Void)
            }
            _ => bail!("unsupported UnitTest message {values:?}"),
        }
    }
}
