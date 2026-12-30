# Yuka System

Mode `adopt`. The `yuka-win32-yks001` profile interprets YKS word code
and CP932 strings in Rust. `play` obtains the canvas from `default.ini` and
boots the root `start.yks` in the installed YKC volumes. No game executable
runs. Archive and image readers live in `crysirror-formats-arc`. YKC001 uses
CP932 names and YKC002 uses UTF-8. Try later numbered volumes first, within
client asset roots. An explicit client can set `roots`, `entry` and `canvas`.

The owner drives the instruction budget, input and script stack. A per-client
worker owns pending asset resolution, script parsing and storage operations.
The host owns layer composition, text, transitions, channel preparation and
playback.

The operation list in `src/native_ops.txt` holds the 356 commands of the 2012
executable and assignment. The 2007 executable registers 281 of them, and the
2011 one all but `HistoryToVoiceContinue`. Every name has a handler; anything
else stops with the script and word offset.

| Operations | Module | Notes |
| --- | --- | --- |
| Word code, operands, labels, blocks | `script.rs`, `vm.rs` | A literal's pool cell is a variable location, as in the original. A script may hold no instruction |
| Graphics, sprites, scrolling, transitions | `ops/graphics.rs`, `stage.rs`, `compose.rs`, `effect.rs` | A transition starts from the picture before `DrawStop`; without one it only takes its time |
| Text, names, history, turn icon | `ops/story.rs`, `history.rs`, `keywait.rs` | |
| Selections, mouse areas, shortcuts | `select.rs`, `zones.rs`, `keys.rs` | Each `Select` writes slot 0 first. `MouseSelect` does so while `SaveEnableMode` is on |
| Sounds and groups | `ops/sound.rs`, `sound.rs` | `SoundVolumeType` picks the volume curve; movies have a steeper one |
| Saves, menus, system data | `save.rs`, `ops/system.rs`, `entry.rs` | With `SaveDataIntoSelectPointData` a save carries slot 0 along and loading restores it |

`CD*` operations answer as a drive without a disc. `GraphicCache`,
`GraphicCacheDelete` and `WindowAutoRegionMode` do nothing: the engine caches
images and the host owns the window.

Slots are `yuka-NNN.sav`, global variables `yuka-variables.json` and read text
`yuka-words.json`, all under the client save mount and written atomically.
These are CrySirror's own files; original saves are not imported.

`install::walk_yuka_install` runs every script of an installed game named by
`YUKA_GAME` against a mock host.

Source identities and format references are in [SOURCE.json](SOURCE.json).
See the [engine page](../../docs/wiki/engines/yuka.md) for game coverage and
platform limits.
