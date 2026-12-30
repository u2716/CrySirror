# Macromedia Director

Mode: `adopt`. This crate interprets classic Director Score and Lingo records in Rust.
The host owns the clock, input, virtual files, snapshots, image publication and
layer composition. The player only reads projector data. It never invokes a native projector, Xtra, browser or external VM.

## Running a movie

```sh
cargo build --profile dev-release -p crysirror-desktop --bin crysirror
./target/dev-release/crysirror play /path/to/movie.dir
```

A folder with one matching movie is also accepted. Select the file if the
folder contains several movies. A project client uses adapter `director`, an
empty program and config `{"movie":"movie.dir"}`. The path is asset-relative.

## Boundaries

The player accepts uncompressed MV93 maps in RIFX and XFIR files, MacBinary
data forks and Windows projectors with PJ93, PJ95, PJ00 or PJ01 headers.
An APPL map can refer to a nested movie through a File entry. The selected
entry must contain a valid map, configuration and Score. The loader does not
search arbitrary executable bytes or run bundled code.

The Score reader recognizes D4, D5, D6 and D7-style channel records. Examples
of the last layout include D8, D8.5 and D10. Support depends on the individual
movie's commands, cast types and dependencies. Director version numbers alone
cannot predict playback.

The stage uses retained host layers. QuickDraw rectangles, ovals and lines
use the shared canvas. Fills include solid colors, hatching and selected
dither patterns. BITD decoding supports 1/2/4/8-bit indices with a subset of
built-in palettes, RGB555 and 32-bit RGB. It handles raw and compressed
rows, registration points and the D4 System Windows palette. Bitmap inks
0–9 and 32–39 include registered 1-bit masks, edge-connected mattes,
Boolean and arithmetic operations on static raster channels. The shared
surface service computes the affected sprite tiles during preparation.
On the indexed Windows stage Boolean operations combine palette indices.
Arithmetic operations quantize the new colors back to the system palette.
Mask ink positions the unscaled source and mask by registration point.
Blend 32 uses matte when the blend byte is zero. Nonzero blend amounts,
moving a backdrop under a prepared tile, and mixing against live fields
or video are unsupported. PICT v2 support includes rectangular clipping, solid lines and
rectangles, and raw or PackBits rows for monochrome and indexed bitmaps.
Other picture opcodes and transfer modes can still stop preparation.
Input uses rectangular bounds. Text uses the first STXT style's
size and color and the host font. Lingo can set text, style spans, selection
and sprite geometry, assign bitmap and field members and constrain motion.
Visible field highlights and styles use host glyph layers. The stage prepares
script-selectable BITD members within its remaining image budget.

Embedded Sound Manager buffers use the two Score sound channels and host PCM
playback. Supported encodings are unsigned 8-bit mono and 8/16-bit extended
mono or stereo PCM. Whole-buffer loops are supported. Linked video uses
host media playback and the sprite rectangle. Relative links must resolve
within the asset root. The media decoder must support the source format.

The [Lingo reference](../../docs/native-api/director.md) describes the bytecode
subset. Snapshots retain playhead, elapsed time, globals, pointer capture and
pause state, script variables, field edits and the play stack. Snapshot
schema 2 also retains suspended startMovie and frame enterFrame calls and
references to shared lists. Linked timelines save their content identities
and playback state. The host reopens each child before resuming the Score.
For active PCM and linked video the adapter records the last observed source
frame and stream time respectively. Older saves without cursors restart
active cues. A save cannot be taken during a pending child load or write. The FileIO write subset
accepts single leaf names in a virtual movie directory. Disposing the stream
publishes an atomic write under the client's save root. A script cannot open
a host pathname or write to the original movie directory. Playback uses a bounded
worker for parsing and preparing sprite images. The current profile budgets
16 MiB for the encoded Score, 16 MiB for cast, bitmap and script payloads,
32 MiB for decoded PCM, 300,000 active channel records across frames and 8,388,608 pixels
(32 MiB of RGBA8 before host texture residency). All frames must be preparable.

The D5 Windows reader can display an embedded uncompressed BMP from
an OLE native-data stream. It never activates an OLE server. A basic
CLUT cue can select the stage background. For standalone Windows D5
movies, duplicating a palette into an unused OLE or palette slot and
calling `saveMovie` writes a separate XFIR movie under the host save
root. This path limits movies to 16 MiB and does not save edited text.

Director 4 can import compiled movie scripts from a sibling `SHARED.DIR`.
A timeline can display one linked movie from the same folder. Children can
in turn link other movies up to four levels below the root. The parser and
image budgets above apply per movie. All timelines share the tick instruction
budget. Each child receives local pointer coordinates and can switch movies
using `go movie`. Sound cues and linked video have separate host handles at
each level. Include each referenced file and select the parent movie explicitly.
Cycles, multiple concurrent movie channels on one timeline, child FileIO
writes, child screenshot requests and child saveMovie are unsupported.

Unsupported features include Afterburner DCR, general shared cast assets,
Shockwave 3D, live OLE, embedded video, compressed Sound Manager
codecs, partial loops, arbitrary Xtras, palette animations and custom palette
mapping on indexed sprites, transitions, arbitrary rich text, editable-field input and the
complete Lingo object model. Pixel boundaries can differ from classic QuickDraw.
The player reports unsupported resources or commands when it encounters them.

## External replay

Use the [Director tests](https://github.com/scummvm/director-tests/tree/6b08cb811d3f0777a0d53791b66c34c30c9d3a04)
as external input. The harness uses independent temporary storage and silent
offscreen rendering. The Python harness requires Pillow to check captured pixels. No published test movie is bundled.
The ink harness needs the four D4 Windows movies, the corresponding
`D4-win/scrbase` bitmaps and a regular file at `D4-win/SHARED.DIR`.
In the external test directory, materialize the link to `D4-unit/SHARED.DIR`
before running. The player cannot follow a link outside the mounted folder.
The harness checks the shared handlers through the final pause and compares
both the script-requested capture and the final stage with the reference BMP.
The nested harness needs the D5 Windows `switch_movie_test.dir` and its
two companion movies. It checks child selection and stage pixels after clicks.
The separate [movie cast member test](https://github.com/scummvm/director-tests/blob/6b08cb811d3f0777a0d53791b66c34c30c9d3a04/D5-win/README.MD)
references `10PLAN_M.DIR` and `04PLAN_M.DIR`, absent from that suite.
The media harness requires ffmpeg with libx264. It writes its own projector,
two linked movies, PCM impulse and two-color video into a temporary directory.
It checks direct and nested video pixels with audio output disabled.
The Rust playback tests check channel routing, replacement and snapshot
transport using a host with controlled playback clocks.

```sh
cargo test --release -p crysirror-director --lib
DIRECTOR_TESTS=/path/to/director-tests cargo test --release -p crysirror-director --lib -- --include-ignored
python3 crates/crysirror-director/tests/replay.py target/dev-release/crysirror /path/to/director-tests
python3 -B crates/crysirror-director/tests/ink_replay.py target/dev-release/crysirror /path/to/director-tests
python3 -B crates/crysirror-director/tests/nested_replay.py target/dev-release/crysirror /path/to/director-tests
python3 crates/crysirror-director/tests/media_replay.py target/dev-release/crysirror
```
