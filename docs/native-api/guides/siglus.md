# Siglus

[Game compatibility](../../wiki/engines/siglus.md) · Adapter ID: `siglus`

The desktop uses the upstream host for the standard Scene.pck and Gameexe.dat pair. Explicit localized pairs, nonstandard bootstrap paths and console sessions retain the workspace port.

## Localized Steam releases

For *Summer Pockets*, select the extracted game directory or a member of a
matching pair. The directory prefers `SceneZH.pck` with `GameexeZH.dat`, then
`SceneEN.pck` with `GameexeEN.dat`. Select `SceneEN.pck` explicitly for English
when both languages are installed. A standard `Scene.pck` takes precedence
during directory discovery. The localized pairs use separate project identities
and do not use `Scene-loc.pck`. When the pair declares title-specific
protection, the launcher requires an authorized `key.toml` for that edition.
The host stores new saves under its own user root. Opening the directory
does not import the original game's `savedata_zh` files.

Keep the game's fonts in `dat` alongside the other resources. Siglus reads
the bundled Japanese and Chinese faces directly, including for script font
queries and the font menu. If a selected face lacks a character, the player
looks for that glyph in the other project fonts and the host fallback.
Reopen the game after replacing a font file.

## Importing desktop saves

Select the native save directory for the language and edition you want to
play. Use a new directory under an existing parent for `--data-dir`.

```sh
crysirror import-siglus-saves "/games/Summer Pockets/savedata_zh" --data-dir ./summer-zh
crysirror play "/games/Summer Pockets/SceneZH.pck" --data-dir ./summer-zh
```

The offline importer checks numbered slots, `config.sav`, `global.sav`,
`read.sav` and paired PNG or BMP thumbnails before publishing them. It
preserves the original bytes. It skips launcher settings and unrelated
images. An existing destination, a linked save file or a malformed save
stops the import. Use separate data directories for different releases.
Resuming a slot still requires the matching scene pack and game configuration.
Editing a comment or save flags leaves the rest of the native file intact.
The save menu reads the latest thumbnail each time it creates a preview.
Copying, moving or deleting a slot updates its pictures when thumbnails
are enabled. If the storage provider refuses a change, the player attempts
to restore the previous files before returning failure to the script.
If a confirmed load fails while reading the slot or resolving its continuation,
dismiss the error to continue from the previous script. Automatic loads
without a confirmation report the error to the host.

## Desktop controls

| During dialogue | Action |
| --- | --- |
| Enter, X or left click | Reveal or advance the line |
| Space | Hide or restore the message window |
| P | Copy the message or the highlighted history row on desktop |
| PageUp or wheel up | Open history or move to an older entry |
| PageDown | Move to a newer history entry or advance dialogue |
| Escape, Z or right click | Close history or request the game's cancel menu |

Game scripts can disable shortcuts. A click while the message window is
hidden restores it and leaves the current line waiting.

In the desktop player's confirmation dialogs, use the arrow keys or Tab
to select a button and Enter or Space to activate it. Escape and right
click choose the last button, such as No or Cancel. Switching windows
while holding a key or mouse button cancels the press. Press again after
returning to make a choice, replay a line or skip a movie.

Instant display reveals the line immediately. Turn on auto mode to
advance pages automatically. Opening history or hiding the message
window pauses the page timer. Returning resumes the remaining delay.

A focused native text field accepts keyboard and IME input. Switching
windows preserves confirmed text and cancels unfinished composition.
In a headless input track, schedule `text` after the field receives focus.

Script screenshots and their flag files live under `captures/` in the
player's save directory. The offline slot importer leaves them alone.

## Translation patches

Place `Scene-loc.pck` beside the original `Scene.pck`. Keep both files.
CrySirror uses the original for startup and the translated pack for playback.
Each selected append uses its own pair. The patch replaces the full scene
pack. A malformed scene index stops loading and identifies the patch.

## Known gaps

A save and its thumbnail are separate files. The player cannot recover a
multi-file operation interrupted by process termination or power loss.

The localized Steam scripts require edition-specific authorization material.
For *Summer Pockets*, the original title flow and prologue continuation
remain unverified. Slot 0000 has two active `_stage_action` callbacks
on background object 1. The slot supplies each callback's object reference,
counter and integer arguments. The original script bodies determine the
motion curves. With those callbacks inactive the background sits about
25 pixels low at 354 × 199.

The original selection scripts and button templates remain unverified.
The Steam edition’s history button assignments, custom EX_BTN actions,
held scroll repeat timing and line endings with the original English and
Chinese fonts still need comparison with the game.
Long choices, vertical spacing, focus colors and animation timing still
need comparison against the game. Slots from earlier CrySirror
builds may contain a selection point after the decision and cannot
reconstruct its original input list.

During play, a nested inner save keeps the choices and pending STACK_SELPOINT
candidate from its own savepoint. History jumps and returns to a choice
restore those inner slots. After reopening a file, only the outer selection
table is available. If unrelated inner slots refer to different choices
with the same millisecond ID, the file gives no per-slot ordering to
distinguish them. Missing child records and uncommitted STACK_SELPOINT
candidates cannot yet be restored from disk.

The Steam save contains screen mode 2. CrySirror preserves that value
until an explicit mode change. Its exact desktop presentation and the
priority of simultaneous script animation overrides remain unverified.

The Steam edition’s original transitions into and out of the opening movie, sound
timing, wipe patterns, order of `LOAD_AFTER_CALL` relative
to fade-in and original callback body still need native comparison.
