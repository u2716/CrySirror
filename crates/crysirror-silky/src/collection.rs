//! Common collection controls. Titles supply the verified AREA, unlock
//! bank, atlas width, and audio binding.
use crate::{InputFrame, buttons, profile::Area};

pub(crate) fn track(
    first: u8,
    row: u32,
    playing: Option<u8>,
    unlocked: impl FnOnce(u8) -> bool,
) -> Option<Option<u8>> {
    let id = first.checked_add(u8::try_from(row).ok()?)?.checked_add(1)?;
    unlocked(id).then_some((playing != Some(id)).then_some(id))
}

pub(crate) fn music_cell(track: u8, state: u32, width: u32) -> [u32; 2] {
    let index = u32::from(track - 1);
    [width * (index % 2), 64 * ((index / 2) * 4 + state)]
}

pub(crate) fn browse(pressed: u64) -> Option<bool> {
    let forward = buttons::ENTER
        | buttons::SPACE
        | buttons::MOUSE_LEFT
        | buttons::RIGHT
        | buttons::WHEEL_DOWN;
    if pressed & forward != 0 {
        Some(true)
    } else if pressed & (buttons::LEFT | buttons::WHEEL_UP) != 0 {
        Some(false)
    } else {
        None
    }
}

// The AREA is authoritative for the row count and available shortcuts.
// Keep keyboard focus while the host repeats the same pointer coordinates.
pub(crate) fn focus(
    controls: &[Area],
    pointer: &mut Option<[i32; 2]>,
    previous: Option<u32>,
    input: InputFrame,
    columns: u32,
) -> Option<u32> {
    let pos = [input.pointer_x, input.pointer_y];
    let pressed = input.buttons_pressed;
    let click = pressed & buttons::MOUSE_LEFT != 0;
    let hit = if click || *pointer != Some(pos) {
        *pointer = Some(pos);
        controls
            .iter()
            .find(|a| a.hit(pos[0], pos[1]))
            .map(|a| a.id)
    } else {
        previous
    };
    if click || pressed & (buttons::UP | buttons::DOWN | buttons::LEFT | buttons::RIGHT) == 0 {
        return hit;
    }
    let tab = |id| (0xa00..=0xa02).contains(&id);
    let first = controls.iter().map(|a| a.id).filter(|&id| tab(id)).min();
    let rows = controls.iter().filter(|a| a.id < 0x100).count() as u32;
    let last = rows.saturating_sub(1);
    let next = match hit {
        Some(id) if tab(id) => {
            if pressed & buttons::RIGHT != 0 {
                Some(0)
            } else if pressed & buttons::UP != 0 {
                controls
                    .iter()
                    .map(|a| a.id)
                    .filter(|&i| tab(i) && i < id)
                    .max()
                    .or(hit)
            } else if pressed & buttons::DOWN != 0 {
                controls
                    .iter()
                    .map(|a| a.id)
                    .filter(|&i| tab(i) && i > id)
                    .min()
                    .or(hit)
            } else {
                hit
            }
        }
        Some(row) if row < rows => {
            if pressed & buttons::LEFT != 0 {
                if row % columns == 0 {
                    first
                } else {
                    Some(row - 1)
                }
            } else if pressed & buttons::RIGHT != 0 && row % columns + 1 < columns && row < last {
                Some(row + 1)
            } else if pressed & buttons::UP != 0 {
                Some(row.saturating_sub(columns))
            } else if pressed & buttons::DOWN != 0 {
                Some(if row + columns <= last {
                    row + columns
                } else {
                    0x300
                })
            } else {
                hit
            }
        }
        Some(0x300) if pressed & buttons::UP != 0 => Some(last),
        _ if pressed & buttons::LEFT != 0 => first,
        _ => Some(0),
    };
    next.filter(|&id| controls.iter().any(|a| a.id == id))
        .or(hit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_tracks_the_last_row_of_each_layout_with_a_stationary_pointer() {
        for (rows, columns) in [(8, 1), (8, 2), (9, 3)] {
            let controls = (0..rows)
                .chain([0x300, 0xa00, 0xa01, 0xa02])
                .map(|id| Area {
                    id,
                    rect: [0, 0, 10, 10],
                })
                .collect::<Vec<_>>();
            let mut pointer = Some([5, 5]);
            let mut step = |from, key| {
                let input = InputFrame {
                    pointer_x: 5,
                    pointer_y: 5,
                    buttons_down: key,
                    buttons_pressed: key,
                };
                focus(&controls, &mut pointer, Some(from), input, columns)
            };
            assert_eq!(step(rows - 1, buttons::DOWN), Some(0x300));
            assert_eq!(step(0x300, buttons::UP), Some(rows - 1));
            assert_eq!(step(0xa00, buttons::DOWN), Some(0xa01));
            assert_eq!(step(0xa02, buttons::UP), Some(0xa01));
            assert_eq!(step(0xa02, buttons::MOUSE_LEFT), Some(0));
        }
    }
}
