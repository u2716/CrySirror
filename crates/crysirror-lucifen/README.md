# Lucifen

Mode `adopt`. The adapter interprets `SOB` word code in Rust and answers the
native functions of the original player over shared services. No game program
runs. `play` reads the program for the canvas, the identity its scripts check
and the archive keys; the first script names the archives. LPK archives and
ELG images are read by `crysirror-formats-arc`.

The owner drives the instruction budget. Workers read files, link the first
modules and load the save folder; a call that has to wait is made again in the
next frame, so handlers load everything before they change state. Bitmaps
that scripts draw into live in client memory. Every visible layer and
background is a texture of its own and the GPU composes them. The host owns
fonts, sound, movies, dialogs and the window.

## Interpreter

47 instructions on 32-bit words, in `machine.rs`. A call writes its result
into operands of later instructions, which the linker lists. `end` gives up
the frame. Unknown instructions and functions stop with script and offset.

## Two numberings

| Generation | Functions | Program |
| --- | --- | --- |
| `First` | 798 | 俺たちに翼はない |
| `Second` | 804 | SHUFFLE! Essence+ |

`survey.rs` maps the numbers of the second to those of the first. Functions
only the second has are handled as `0x1000` plus their own number.

| Functions (first numbering) | Module |
| --- | --- |
| Scripts, settings, memory, numbers, timers, keys, dialogs: 0x3–0x59, 0x216–0x24D, 0x311–0x316 | `system.rs`, `input.rs`, `dialog.rs`, `settings.rs` |
| Saves and shared variables: 0x1E–0x36 | `save.rs`, `store.rs` |
| Files and folders: 0x47, 0x48, 0x5A–0xA1, 0x317–0x31D | `disk.rs` |
| Fonts: 0xA2–0xC4, 0xE8 | `font.rs` |
| Bitmaps, screens, layers, transitions, motions: 0xC5–0x1CB | `draw.rs`, `surface.rs`, `layers.rs`, `transition.rs`, `motion.rs`, `wipes.rs` |
| Effects of a screen: 0xD6–0xD9 | `effects.rs` |
| Screens in the window, figures: 0xFF–0x137 | `panes.rs`, `shapes.rs` |
| Message, log, choices: 0x1CC–0x1F7 | `text.rs`, `pen.rs` |
| Animations, layouts: 0x1F8–0x207, 0x20D–0x215 | `anime.rs` |
| Sound: 0x24E–0x270, 0x285–0x2A5 | `sound.rs`, `pcm.rs` |
| Movies: 0x271–0x284 | `movie.rs` |
| Widgets: 0x208–0x20C, 0x2A6–0x310 | `widgets.rs`, `panels.rs`, `made.rs` |

`functions_tests.rs` calls every number of both generations.

An omitted trailing argument is `0xFFFF` or -1, as the function has it. Scripts
name files with backslashes and in any case.

## Files

Numbered saves, `APPCFG.DAT`, read marks and shared variables keep the original
layouts, below the client save mount. Saves of the two generations differ in
their mark (`OT01`, `SHEP`) and header length.

## Checks with an installed game

```sh
LUCIFEN_SCRIPTS=/path/to/unpacked/scripts \
LUCIFEN_GAME=/path/to/game LUCIFEN_PROGRAM=GAME.EXE \
cargo test --profile dev-release -p crysirror-lucifen -- --include-ignored
```

Source identities are in [SOURCE.json](SOURCE.json). See the
[engine page](../../docs/wiki/engines/lucifen.md) for game coverage.
