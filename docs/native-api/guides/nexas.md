# NeXAS

## Play

The `nexas` adapter supports the Windows counted BIN profile. Point the
player at the installed directory containing both `Script.pac` and
`Config.pac`. Keep the visual, system, sound and voice packs beside them.

```sh
crysirror play "/path/to/game"
```

[Majikoi! Love Me Seriously!!](https://vndb.org/v1143) uses a script-driven
title menu. Use the arrow keys to move focus and Enter or Space to choose.
Use the same keys for dialogue choices, or click the desired button or
option. Enter, Space and left click advance a line of dialogue.
A continued line keeps the current
speaker and can change the portrait and text size. The system archive also
supplies the grayscale rules used by masked scene changes. Keep
`Stand.pac`, `Face.pac` and the numbered voice packs together with the
installation. The player reads movie files from the adjacent `Movie`
directory. Escape or right click skips a movie.

## Inspect an installation

Use the folder containing `Script.pac` and `Config.pac`. For
[Majikoi! Love Me Seriously!!](https://vndb.org/v1143), choose the game
directory inside the distribution, alongside the original game executable.

```sh
cargo run --release -p crysirror-nexas --example nexas_inspect -- "/path/to/game"
```

The inspector lists PAC entry counts, checks TDM45 tables and
parses each counted BIN in the script archive. It reports instruction counts
without exporting text. Append `--verify` to open every indexed entry and
check decoded lengths. Stored entries are checked as source ranges.
This mode also runs each script from record zero to its first host request,
end or execution budget. It does not supply invented call results.

## Save slots

The player stores its own slots and persistent flags under its client save
root. Slot 99 is the automatic checkpoint. Original Windows save files are
not interchangeable with these slots.

## Known gaps

The [Windows adapter](../../../crates/crysirror-nexas/README.md) targets the
counted BIN layout. Other builds can use different host tables. Multi-block
BINs and the original Windows save format remain unsupported. Slots do not
preserve active child scripts, preloads, voices or sound effects. Menus,
galleries and message panels use shared controls. Some combined transitions,
particle distributions, trails, blur, wave sampling and blends approximate
the original. Desktop actions depend on platform capabilities and cannot
execute arbitrary commands. Unsupported forms report the script,
instruction index, source marker and selector.
