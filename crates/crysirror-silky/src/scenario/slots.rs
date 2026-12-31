//! Fuyukuru's SAVELOAD.AREA is shared by the title, dialogue and choices.
//! The action belongs to the bank and row together, not the screen row index.
use super::*;
const WHITE: [u8; 4] = [255; 4];
const INK: [u8; 4] = [15, 61, 95, 255];
const QUICK: usize = 7;
const ROWS: usize = 7;
const FIRST_AUTO: usize = 101;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Bank {
    #[default]
    Manual,
    Auto(usize),
    Quick,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Create(usize),
    Occupied(usize),
}
fn rows(data: &Data, menu: Menu, bank: Bank) -> Vec<Row> {
    let mut list = Vec::with_capacity(ROWS);
    match bank {
        Bank::Manual => {
            let slots = &data.slots[..QUICK];
            if menu == Menu::Save
                && let Some(i) = slots.iter().position(Option::is_none)
            {
                list.push(Row::Create(i));
            }
            for (i, slot) in slots.iter().enumerate() {
                if slot.is_some() {
                    list.push(Row::Occupied(i));
                }
            }
        }
        Bank::Auto(top) => {
            for i in top..(top + ROWS).min(data.automatic.len()) {
                list.push(Row::Occupied(FIRST_AUTO + i));
            }
        }
        Bank::Quick => {
            if data.slots[QUICK].is_some() {
                list.push(Row::Occupied(QUICK));
            }
        }
    }
    list
}

impl Session {
    fn slot_prompt(&self, slot: usize) -> (usize, u32) {
        if self.menu == Some(Menu::Load) {
            (5, 1)
        } else if self.data.slots[slot].is_some() {
            (6, 5)
        } else {
            (4, 0)
        }
    }
    fn commit_row(&mut self, h: &mut dyn HostServices, pool: &TaskPool, i: usize) -> Result<()> {
        if self.menu == Some(Menu::Load) {
            self.load(h, pool, i)
        } else {
            self.store(h, pool, Some(i))
        }
    }
    fn can_save(&self) -> bool {
        matches!(self.screen, Screen::Message | Screen::Choice)
    }
    pub(super) fn open_slots(&mut self, h: &mut dyn HostServices, menu: Menu) -> Result<()> {
        if self.menu.is_none() && self.can_save() {
            self.record_voice(h)?;
        }
        self.menu = Some(menu);
        self.pending_slot = None;
        self.bank = Bank::Manual;
        self.hover = None;
        self.notice.clear();
        Ok(())
    }
    pub(super) fn slot_button(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        id: usize,
    ) -> Result<()> {
        // Blue arrow into folder = save. Purple arrow out = load.
        match id {
            0 => self.open_slots(h, Menu::Save),
            1 => self.open_slots(h, Menu::Load),
            2 => self.store(h, pool, Some(QUICK)),
            3 => self.load(h, pool, QUICK),
            _ => bail!("invalid file button"),
        }
    }
    pub(super) fn slots_input(
        &mut self,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        input: InputFrame,
        cancel: bool,
    ) -> Result<bool> {
        let keys = input.buttons_pressed;
        let click = keys & buttons::MOUSE_LEFT != 0;
        if let Some(i) = self.pending_slot {
            let (index, _) = self.slot_prompt(i);
            if let Some(yes) = self.answer_prompt(index, input, cancel) {
                self.pending_slot = None;
                if yes {
                    self.commit_row(h, pool, i)?;
                }
            }
            return Ok(false);
        }
        let hit = self
            .slot_areas
            .iter()
            .find(|a| a.id >= 0x100 && a.hit(input.pointer_x, input.pointer_y))
            .map(|a| a.id);
        self.hover = hit.map(|n| n as usize);
        if cancel || (click && hit == Some(0x300)) {
            self.menu = None;
            self.bank = Bank::Manual;
            self.hover = None;
            self.notice.clear();
            return Ok(false);
        }
        if let Bank::Auto(top) = self.bank {
            if keys & buttons::WHEEL_UP != 0 || (click && hit == Some(0x400)) {
                self.bank = Bank::Auto(top.saturating_sub(ROWS));
            } else if (keys & buttons::WHEEL_DOWN != 0 || (click && hit == Some(0x401)))
                && top + ROWS < self.data.automatic.len()
            {
                self.bank = Bank::Auto(top + ROWS);
            }
        }
        if !click {
            return Ok(false);
        }
        self.notice.clear();
        let menu = self.menu.unwrap();
        match hit {
            Some(0x100) if self.can_save() => self.open_slots(h, Menu::Save)?,
            Some(0x101) => self.open_slots(h, Menu::Load)?,
            Some(0x500) => self.bank = Bank::Manual,
            Some(0x501) if menu == Menu::Load => self.bank = Bank::Auto(0),
            Some(0x502) if menu == Menu::Load => self.bank = Bank::Quick,
            Some(n @ 0x600..=0x606) => {
                match rows(&self.data, menu, self.bank)
                    .get((n - 0x600) as usize)
                    .copied()
                {
                    Some(Row::Create(i) | Row::Occupied(i)) => {
                        let (index, _) = self.slot_prompt(i);
                        if self.data.settings.confirm[index] {
                            self.pending_slot = Some(i)
                        } else {
                            self.commit_row(h, pool, i)?;
                        }
                    }
                    None => {}
                }
            }
            _ => {}
        }
        Ok(false)
    }

    pub(super) fn slots_view(&self, v: &mut View, menu: Menu) {
        let save = menu == Menu::Save;
        v.pic(
            100,
            [0, 0, 1280, 720],
            if save {
                "silky/layer/SAVE_BG.AKB"
            } else {
                "silky/layer/LOAD_BG.AKB"
            },
        );
        let list = rows(&self.data, menu, self.bank);
        let atlas = |v: &mut View, id, r, src| {
            v.atlas(id, "SAVELOAD_P", [2300, 920], r, src);
        };
        for a in &self.slot_areas {
            let hot = u32::from(self.hover == Some(a.id as usize));
            let source = match a.id {
                0x100 => [
                    0,
                    117 * if !self.can_save() {
                        3
                    } else if save {
                        2
                    } else {
                        hot
                    },
                ],
                0x101 => [186, 117 * if !save { 2 } else { hot }],
                0x300 => [565, 91 * hot],
                0x400 if matches!(self.bank,Bank::Auto(top) if top>0) => [372, 54 * hot],
                0x401 if matches!(self.bank,Bank::Auto(top) if top+ROWS<self.data.automatic.len()) => {
                    [372, 216 + 54 * hot]
                }
                0x500 => [
                    1623,
                    268 * u32::from(!save)
                        + if self.bank == Bank::Manual {
                            134
                        } else {
                            67 * hot
                        },
                ],
                0x501 if !save => [
                    1893,
                    if matches!(self.bank, Bank::Auto(_)) {
                        134
                    } else {
                        67 * hot
                    },
                ],
                0x502 if !save => [
                    1893,
                    268 + if self.bank == Bank::Quick {
                        134
                    } else {
                        67 * hot
                    },
                ],
                n @ 0x600..=0x606 => {
                    let index = (n - 0x600) as usize;
                    let Some(&row) = list.get(index) else {
                        continue;
                    };
                    let id = 120 + index as u32 * 5;
                    let [x, y, _, _] = a.rect;
                    let Row::Occupied(slot) = row else {
                        atlas(v, id, a.rect, [653, 82 * hot]);
                        continue;
                    };
                    let latest = if slot >= FIRST_AUTO {
                        slot == FIRST_AUTO
                    } else {
                        self.data.last == Some(slot)
                    };
                    atlas(
                        v,
                        id,
                        a.rect,
                        [653, 246 + 246 * u32::from(latest) + 82 * hot],
                    );
                    let (number, rec, date, line) = if slot >= FIRST_AUTO {
                        let rec = &self.data.automatic[slot - FIRST_AUTO];
                        let line = if rec.route.as_ref().is_some_and(|r| r.selecting) {
                            "Choice"
                        } else {
                            "Chapter start"
                        };
                        (format!("{slot:03}"), rec, "", line)
                    } else {
                        let preview = self.data.previews[slot].as_ref();
                        if let Some(asset) = &self.thumbnails[slot] {
                            v.pic(id + 1, [x + 18, y + 4, 128, 72], asset);
                        }
                        (
                            if slot == QUICK {
                                "Q".into()
                            } else {
                                format!("{:03}", slot + 1)
                            },
                            self.data.slots[slot].as_ref().unwrap(),
                            preview.map_or("", |p| p.date.as_str()),
                            preview.map_or("Earlier save", |p| p.caption.as_str()),
                        )
                    };
                    let place = rec.route.as_ref().map_or_else(
                        || "FK001.MES".to_owned(),
                        |r| {
                            format!(
                                "{}  L{}{}",
                                r.module,
                                r.label,
                                if r.selecting { "  Choice" } else { "" }
                            )
                        },
                    );
                    v.text(id + 2, [x + 278, y + 7, 72, 35], 26, INK, &number);
                    v.text(
                        id + 3,
                        [x + 356, y + 10, 600, 32],
                        17,
                        INK,
                        &format!("{date}    {place}    P{}", rec.page),
                    );
                    v.text(
                        id + 4,
                        [x + 168, y + 44, 712, 27],
                        18,
                        WHITE,
                        &line.chars().take(38).collect::<String>(),
                    );
                    continue;
                }
                _ => continue,
            };
            atlas(
                v,
                101 + match a.id {
                    0x100 => 0,
                    0x101 => 1,
                    0x300 => 2,
                    0x400 => 3,
                    0x401 => 4,
                    _ => 5 + a.id - 0x500,
                },
                a.rect,
                source,
            );
        }
        let hint = match self.bank {
            Bank::Manual if save && list.iter().any(|r| matches!(r, Row::Create(_))) => {
                "New save at the top   /   Select an existing slot to overwrite"
            }
            Bank::Manual if save => {
                "Select a slot to overwrite   /   Quick save uses a separate slot"
            }
            Bank::Quick if list.is_empty() => {
                "No quick save yet. Press F5 during dialogue or a choice."
            }
            _ if list.is_empty() => "No saves in this tab.",
            Bank::Auto(_) => "Automatic checkpoints   /   Use the wheel or arrows to turn pages",
            _ => "Select a save to load   /   Right-click to return",
        };
        v.text(160, [90, 678, 865, 38], 21, INK, hint);
        if let Some(i) = self.pending_slot {
            let (_, row) = self.slot_prompt(i);
            self.confirm.draw(v, &self.controls, Some(row), 900);
        }
    }
}

#[test]
fn create_row_never_mistakes_an_occupied_or_quick_slot_for_free_space() -> Result<()> {
    let mut f = Flow::new(1, false);
    f.vm.random_seed = Some(1);
    f.vm.label = Some(1);
    f.pages = 1;
    f.module = "FK001.MES".into();
    f.text = "sample".into();
    let mut d = Data::default();
    d.slots[QUICK] = Some(Receipt::capture(&f)?);
    d.slots[1] = d.slots[QUICK].clone();
    assert_eq!(
        rows(&d, Menu::Save, Bank::Manual),
        [Row::Create(0), Row::Occupied(1)]
    );
    assert_eq!(rows(&d, Menu::Load, Bank::Manual), [Row::Occupied(1)]);
    assert_eq!(rows(&d, Menu::Load, Bank::Quick), [Row::Occupied(7)]);
    d.slots.fill(Some(Receipt::capture(&f)?));
    assert_eq!(
        rows(&d, Menu::Save, Bank::Manual),
        (0..7).map(Row::Occupied).collect::<Vec<_>>()
    );
    d.automatic = vec![Receipt::capture(&f)?; 8];
    assert_eq!(rows(&d, Menu::Load, Bank::Auto(7)), [Row::Occupied(108)]);
    Ok(())
}
