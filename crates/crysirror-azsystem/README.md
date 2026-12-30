# AZ System

Mode `adopt`. The adapter interprets `ASB` records in Rust and rebuilds the
screens that the original program has in its own code. No game program runs.
`play` reads the program only for the company, title and address its scripts
are locked with. ARC archives and CPB images are read by
`crysirror-formats-arc`.

Workers read files, decode pictures and load the save folder. A record or
screen that needs a file which is not there yet is made again in the next
frame, so everything is loaded before state changes. Every visible picture is
a texture of its own and the GPU composes them; transitions run over shared
engine layers. The host owns fonts, sound, the menu, dialogs and the window.

The engine has two generations. The sections up to Files describe the first,
whose screens are part of the program. The second is in `src/second/`.

## Scripts

A script is a list of records: a code, a length, numbers and CP932 text. A
record of an unknown code stops with script and record number.

| Records | Meaning |
| --- | --- |
| 0–21 | End, jumps, labels, calls, chapters, choices, waits |
| 22–35 | Flags, variables, random numbers, expressions, strings |
| 36–47 | Speaker, text, its field and speed, transitions |
| 48–61 | Characters |
| 62–80 | Backgrounds, event pictures, fronts, scrolling, the text window, moving strips |
| 81–94 | Music, sounds, voices, film |

`adv.rs` runs them. `text.rs` has the line breaking and readings,
`transition.rs` the transitions, `log.rs` the backlog.

## Screens

`route.rs` decides which screen follows. Each is a module in `screens/`:

| Screens | Module |
| --- | --- |
| Logo, title, saving and loading, backlog | `logo.rs`, `title.rs`, `slots.rs`, `history.rs` |
| Chapters and diaries | `pairs.rs`, `reader.rs` |
| Pictures, music, dressing | `gallery.rs`, `music.rs`, `fit.rs` |
| Prologues and epilogues, events, extra stories | `lists.rs` |
| Openings, credits, last poem | `film.rs`, `film.txt` |
| Card after a chapter | `eyecatch.rs` |
| Menu and settings | `settings.rs`, `dialog.rs` |

`film.txt` lists what each step of the program's films does. `tables.rs` holds
the program's lists of pictures, songs and scripts.

These screens belong to one game. Another AZ System game opens its scripts
with the same reader but needs screens of its own; detection says so.

## Files

`option.sav` and `save\sav_NNNN.sav` keep the original layout, below the
client save mount.

## Second generation

Screens are compiled Squirrel scripts in `system.arc`, run by
`crysirror-squirrel`; the story is `ASB` with 119 codes and expressions. The
archives are the later ARC layout. `system.arc` also holds the settings that
name the first screen, the title and the window size.

| Part | Module |
| --- | --- |
| Screens, their stack, input and frame order | `player.rs` |
| Functions and classes the screens call | `natives.rs` |
| Story records, layers, text, choices, voices | `adv.rs` |
| Script reader and expressions | `script.rs` |
| Sprites, buttons and their composition | `scene.rs`, `world.rs`, `block.rs` |
| Films, sound, saves | `film.rs`, `sound.rs`, `slots.rs` |

An unknown code or function stops with its script and place. As in the
program, a record whose expression leaves a wrong number of values is passed
over. The game's question before closing the window appears for its own quit
button only, not for the host's close button.

Source identities are in [SOURCE.json](SOURCE.json). See the
[engine page](../../docs/wiki/engines/azsystem.md) for game coverage.
