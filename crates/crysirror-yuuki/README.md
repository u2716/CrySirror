# Yuuki!Novel

Mode: `adopt`. This Rust adapter reads Windows Yuuki!Novel WorkFile revisions 1 through 9 and Alpha 1 charts. It uses the original node graph and the project's own files. The Windows editor and player are not required.

## Launch

Pass a directory containing one `.yne` with the WorkFile signature and its relative image and sound paths. An older Alpha 1 `.ynw` is accepted if no signed project is present. In the absence of a loose project the launcher also checks PE32 executables for a `PackageFile2` overlay. The [package reader](src/package.rs) mounts raw entries by range and requires a plain `autorun.yne`. It never runs the Windows executable. Protected or otherwise encoded entries are unsupported.

```sh
cargo build --profile dev-release -p crysirror-desktop --bin crysirror
./target/dev-release/crysirror play "/path/to/project"
cargo test --release -p crysirror-yuuki --lib
```

A configured client uses adapter `yuuki`, an empty program and config `{"work":"SampleR9.yne"}`. The canvas is 640 × 480. The [detector](../crysirror-launch/src/detect/yuuki.rs) checks the WorkFile signature. [The reader](src/work.rs) validates the version, CP932 text, counter table, entry point and eight link records per node on a bounded worker.

Click or press Enter or Space to advance. Use the pointer or Up and Down to choose. Ctrl skips text waits. Esc or right click opens the reading menu. F5 writes a bookmark and F9 restores it. The title also offers Continue when a bookmark exists.

## Early Windows projects

The adapter follows the R.9.3 editor import path for Alpha 1 and WorkFile 1–6. It reads each original layout in memory and executes node text with R.9.3 command semantics. It keeps the original file unchanged and uses its content hash for bookmarks. Earlier standalone players may differ. An Alpha 1 chart has no title properties and starts at the first node in file order. WorkFile 3 introduced project counters and revision 5 added the shared flag.

## Custom transitions

Place a 640 × 480 mask under the project's `trans/` directory. Use `@` before its relative name in the effect position. Quote the entire argument if it contains spaces.

```text
.GraphLoad field.png "@cloud cover.png" 64 750
.GraphFill 0 0 0 100 @curtain 32 500
```

The last two numbers control the width of the blend ramp in byte levels and the duration in milliseconds. Omitting the duration uses the project background time. The player tries the given name, then the same stem with `.PNG` and `.BMP`. Dark pixels reveal the destination first. The R.9.3 path reads each color channel separately, including when importing older projects. Revisions 8 and 9 use the blue channel for all three.

## Named windows in revision 9

`.WindowSet` selects a reading panel by its exact project name. Its bitmap is anchored to the canvas and its text bounds are absolute. `.WindowHide` restores the default reading area. `.LinkWindowSet` selects a separate panel for the next manual choice and subsequent choices until changed. `.LinkWindowDefault` restores the default choice area. Clearing characters leaves both settings intact. Bookmarks retain both settings.

## Host services and limits

[The VM](src/player.rs) advances on the host clock. [The display](src/view.rs) sends image, text, fill and transition changes to the shared layer renderer. Images use host metadata and asset preparation. MIDI, BGM and effects use prepared audio channels. The adapter opens no audio device. All access stays inside the client asset and save mounts.

CrySirror stores one JSON bookmark and shared counters per work file revision. A bookmark restores the current page, program cursor, choices, characters, RNG state and music cues. Music restarts at the beginning. The original Windows bookmark format, CD playback and encoded packages remain unsupported. The title and reading menus use CrySirror controls. Pattern transitions and text layout can differ from the original. See the [command inventory](../../docs/native-api/yuuki.md) and [game list](../../docs/wiki/engines/yuuki.md).

| Target | Scope |
| --- | --- |
| macOS | Desktop player and isolated offscreen input replays. Physical sound output and window input require separate checks. |
| Windows, Linux | Same host services. No platform run recorded here. |
| iOS, Android | Touch routing, lifecycle and packaging unverified. |
| Browser, Vita, Switch | Worker, audio and renderer support unverified. |

## Desktop replay

Supply the R.9.3 editor's SampleR9 folder and SPARTOI 0703s folder in that order. The harness uses temporary saves, checks the project menus and mouse selections, confirms nonzero mixer output with hardware playback muted, compares a page after a fresh process loads it and advances again.

```sh
python3 crates/crysirror-yuuki/tests/replay.py ./target/dev-release/crysirror "/path/to/SAMPLE" "/path/to/spartoi0703s"
```

The [early import replay](tests/early_replay.py) generates synthetic Alpha 1 and v1–v6 projects. It exercises title input, choices, mixer output and cross-process bookmarks with Pillow. The independent [mask replay](tests/mask_replay.py) requires Pillow. It creates temporary WorkFiles and color strips, then checks rendered pixels for both commands across revisions 7–9. The [window replay](tests/windows_replay.py) also requires Pillow. It compares loose and packaged synthetic projects across a process restart and a pointer selection.

```sh
python3 crates/crysirror-yuuki/tests/early_replay.py ./target/dev-release/crysirror
python3 crates/crysirror-yuuki/tests/mask_replay.py ./target/dev-release/crysirror
python3 crates/crysirror-yuuki/tests/windows_replay.py ./target/dev-release/crysirror
```
