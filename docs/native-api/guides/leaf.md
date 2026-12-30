# Leaf

[Game compatibility](../../wiki/engines/leaf.md) · Adapter ID: `leaf`

## Windows editions

| Game | Example Windows release | How CrySirror recognises it |
| --- | --- | --- |
| [ToHeart2](https://vndb.org/v20) | [Xrated, 2005](https://vndb.org/r225) | The older `LF` format uses `sdt.pak` with `EV_0301MORNING.sdt`. |
| [WHITE ALBUM2](https://vndb.org/v7771) | [Chapter set, 2011](https://vndb.org/r17326) or [Extended Edition, 2018](https://vndb.org/r54856) | The later `LSCR` format uses `1001.bnr` or `2001.bnr` in `script.pak` or `ck-gal.pak`. |

The archive layout determines recognition. Additional content in a bundle
may use other scripts.

## Opening a game

Pass the installation folder to `crysirror play`. Keep the background,
character, interface, music, sound and voice archives together.

- **ToHeart2** looks for the archives beside the executable or in `pak/`
  and for movies in `mov/`.
- **WHITE ALBUM2** uses `fnt.pak` and the `mv*.pak` movies. Keep the
  first chapter's archives in `IC/`. The Chinese translation needs both
  `ck-gal.pak` and `fon.pak`. Use `--nls sjis` to select Japanese.

Click or press Enter or Space to advance. Right-click or press Esc for
the menu. Ctrl skips, F1 toggles automatic play, F2 hides the text and
F5/F9 quick-save and quick-load.

## ToHeart2 saves

CrySirror imports the installation's `Sys.sav` on first use and writes its
own copy to `leaf/Sys.sav` in the save folder. CGs, replays, game flags
and mapped read blocks update during play. The installation stays unchanged.
Older JSON profiles carry forward. Keep `leaf/system.json` for settings,
names and entries without a native mapping.

The save menu starts in JSON mode. Choose **PC保存へ** to save a novel
message, choice or map wait to PC01–PC100 (`leaf/save_00.sav` through
`leaf/save_99.sav`). Esc cancels a pending save. **JSON保存へ** switches
back, and F5 always saves to JSON. Additional load pages distinguish
installed story saves (元) from the player's own PC slots (PC).
If the executable lacks readable music or scenario tables, the
[adapter guide](../../../crates/crysirror-leaf/README.md#toheart2-saves-and-tables)
describes the optional table file.

## Known limitations

- **WHITE ALBUM2** uses CrySirror's menus and save format. Weather,
  transitions and embedded movies may differ from the Windows release.
- **ToHeart2** needs a thumbnail and local time to export a PC slot.
  Use JSON for animated slots, chip scenes and active effects that cannot
  be exported. PC thumbnails omit dialogue and menus. Save compatibility
  with the original Windows player remains unverified.

Unknown script functions stop playback and report their name and location.
