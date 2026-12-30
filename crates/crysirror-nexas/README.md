# NeXAS

Integration mode is **adopt** under [ADR 0102](../../docs/adr/0102-engine-adoption-and-runtime-integration.md).
This crate owns native script layout and instruction fields. The shared
[archive plugin](../crysirror-formats-arc/src/legacy/d/nexas.rs) owns PAC
indexing and selects the entry codec. A caller supplies a client-scoped
decode context. The inspector releases each decoded entry before opening
the next one.

## Windows counted BIN profile

`Script::parse` consumes a single BIN of the form used by
[Majikoi! Love Me Seriously!!](https://vndb.org/v1143). All counts are
little-endian unsigned 32-bit values. The records below occur in order.

| Counted section | Element | Representation |
| --- | --- | --- |
| Code | 8 bytes | Two little-endian 32-bit words, opcode then operand |
| Primary strings | Variable | NUL-terminated native bytes, including empty strings |
| Auxiliary strings | Variable | Same framing, independent indices |
| Trailing records | 68 bytes | Entry ID, eight destination slots, eight defaults |

The parser borrows the input. Instruction indices start at zero in the code
array. The parser rejects incomplete sections, trailing bytes and the
distinct zero-prefixed block layout. Original string bytes survive parsing
and the Windows adapter decodes CP932 at the host boundary. See
[NXSBinEditor BINv1Struct](https://github.com/marcussacana/NXSBinEditor/blob/cfc37d4312cf13baf39bb85a02895bcf3a359d49/NXSBinEditor/Bin.cs)
for the serialized fields.

See the [engine page](../../docs/wiki/engines/nexas.md) for inspection commands
and the limits of the profile.

## TDM45 configuration

The directory begins with a 32-bit count of 360-byte records. Each starts
with a NUL-terminated source name. The corresponding DAT contains a 32-bit
column count, one 32-bit type per column, then tightly packed rows until
EOF. Tag 1 is a NUL-terminated byte string and tag 2 is a little-endian
word. The reader visits cells without retaining the whole table as objects.
The directory's remaining bytes are opaque.

## Native step and host boundary

The Windows x86 profile uses image base `0x400000`, PE timestamp `0x4a82609f`,
step function `0x51fa10` and jump table `0x5201fc`. The native PC at
`+0x208` counts 8-byte instructions. Registers A and B are signed 32-bit
words at `+0x1f8` and `+0x1fc`. The caller supplies the indexed variable
bank and the control flag at `+0x214`. The interpreter advances the PC
after dispatch. Markers have no other effect when stepped. Unknown opcodes
outside this profile fail visibly.

| Decimal opcode | Operand and action in `Machine::run` |
| --- | --- |
| 0 | Load the operand bits into A |
| 1, 2 | Search nearby type 3 labels, unconditionally or when A is zero |
| 3, 27, 30, 32, 36, 38, 40, 41, 57 | Markers, common PC increment |
| 4, 6 | Push or pop the indexed register on the value stack |
| 5 | Push the operand tag and A on the argument stack |
| 7 | Low 16 bits select a host function, high 16 bits give the argument count |
| 8, 14 | Indirect load through the indexed register, or store A at the operand index |
| 9–13 | B plus, minus, times, divided by or modulo A, writing A |
| 15, 16 | Boolean OR and AND |
| 17–20 | Bitwise OR, AND, XOR and complement |
| 21–26 | Compare signed A with B using ≤, ≥, <, >, = and ≠ |
| 28 | Stop when control flow is enabled |
| 29 | Mark the previous read position and select the next ID |
| 31, 37, 42 | Find matching marker 30, 36 or 41 from the start |
| 33, 39 | If A is zero, find the next matching marker 32 or 38 |
| 34, 35 | Increment or decrement the indexed variable |
| 43, 44 | Logical NOT of A, or set the source position |
| 45, 46 | Arithmetic right shift or left shift of B by A modulo 32 |
| 47–56 | Update the indexed variable using A and operations 9–13, 17–19, 45–46 |
| 58, 59 | Find the next matching marker 57 or 38 |

The search helpers at `0x51f040` through `0x51f40b` leave the PC alone if
a label is missing. Type 3 searches check backward to the matching high
half-word's zero boundary, then forward to its `0xffff` boundary. A forward
boundary match with a different label resumes after the boundary.

Opcode 7 transfers up to 32 tagged words in source order. Native virtual
slot zero at `0x551ad8` routes through `0x41fd70` to `0x43d620` in ordinary
execution. The native selector table at `0x440cf0` spans 0 through 404.
This is a separate dispatch from the 60 VM slots. The special scan wrapper
at `0x41fd90` sets a separate flag at `+0x218` to suppress side effects.
The inspector uses ordinary dispatch and stops at the first request.
The owner must retain the same script and variable bank across slices,
complete each `Stop::Call` once using the actual host result, and resume
only after its wait has completed. `Stop::Budget` retains the machine state.

## Playback contract

The `runtime` feature registers `nexas`. Its `root` is an asset-relative
directory containing one mount per archive, using lowercase pack stems.
Detection checks the counted `System.bin` and the single row of `System.dat`.
Columns 11 and 12 supply the display size. The adapter reads native bytes
through the client storage handle and never launches an executable.
No original save namespace is writable in this profile.

The PAC reader gives the first occurrence of a case-folded name the public
path. Later occurrences remain available below `__pac_duplicates/<row>/`
with their original entry IDs. This is a compatibility choice for flat
indices containing repeated leaf names. The generic mount still rejects
duplicate paths.

The ordinary x86 dispatcher reads 32-bit values in source order. Tag 1
indexes the primary byte-string pool. A selector that starts a task or
wait keeps opcode 7 pending until completion. A fresh code image receives
a separate variable bank. The host owns the audio channels, civil clock,
image decoding, animation sampling and layer composition.

| Selectors | Native contract and adapter mapping |
| --- | --- |
| 0, 1 | Select the system configuration and reset the current scene for a new game. |
| 2–9 | Slot selection, settings, CG, music and event browsers. Tables are read from Config.pac. The player presents shared choices and keeps the caller suspended during selection. |
| 11, 55, 185, 281 | Direct zero-return epilogue at `0x43d8b4`. |
| 12, 15, 46 | Signed remainder of the 15-bit random result, 60 Hz timer or input wait, and six local calendar fields. The adapter uses a deterministic initial seed. |
| 13, 16 | Index a byte of the original CP932 string, or present a frame before continuing. |
| 17–20, 35, 36, 38, 39 | Window flag, message history flag, message-wait reset and input override state. Window slots 3 and 4 write the byte at receiver offset `0x100`. |
| 10, 14 | Session exit with optional confirmation. The movie wait at `0x44f440` uses a client-scoped media surface for a file in `Movie/`. Escape and right click skip playback. |
| 21–28, 32–34 | Notices, event metadata, scenario date and chapter text. A scenario date is independent of the host clock. |
| 37, 40–45, 47–54, 56–59 | Restore, skip, read marks, checkpoint, pointer coordinates, diagnostic format, voice and replay controls. Selector 44 targets automatic slot 99. |
| 60–64 | Document, URL, notice, wallpaper and file queries. Desktop operations use scoped host services. External commands and arbitrary argument lists are unavailable. |
| 65–67 | Read the selected component of a FontColor.dat row and shift left four bits. |
| 29–31, 368–381 | System cues, voice, named and slotted effects, pan, speed, initial and target gain, stop and source-clock waits. |
| 382–404 | Independent BGM channels, duplicate suppression, timed gain, pan and rate, replacement, loop ranges, restart, end wait and track queries. The zero-based `Bgm.dat` row supplies the file and loop point. The start offset is quantized to 10 ms units. |
| 68–78 | Static, animated, text and solid pictures. A crop copies a picture, stand or the last published layers. |
| 79–132 | Queued movement, drift, transforms, opacity, shake, waves, blur, trails, flags, track waits and SPM actions. Selector 128 freezes picture clocks. |
| 133–143 | Action, target and current coordinates, anchor, dimensions, occupancy and first vacant slot in either direction. |
| 144–157 | Particle field lifecycle, geometry, movement, scale, rotation, tint and opacity. The field registry is independent of picture slots. |
| 158–160 | A child script owns a variable bank and update, initialization and exit labels. A callback preserves its parent's pending call. |
| 161–167 | Preload or release indexed assets through the shared storage cache. |
| 168–173 | Indexed dialogue choices and sprite buttons return the selected native slot. Timers use the simulation clock. The event heading is independent of the choice list. |
| 174, 175, 177–180, 182–184, 186–225, 231–240 | Visual selection, reflection, blur, colour operations, opacity, fades, zoomed blends, mosaic, slides, cell masks, quarter-turn flips, rings and completion waits. Diagonal slides use one axis. |
| 176, 181 | Scale the current visual around a specified pivot, then wait for both axes. The native 8.8 percentage conversion at `0x450340` precedes shared linear interpolation. A centre sentinel of -999999 applies per axis. |
| 226–230 | Load the one-based `Rule%02d.fil` from the system pack on a worker. The two u32 dimensions precede one byte per canvas pixel. The adapter retains the outgoing frame during loading and submits a shared soft mask with a 16-level edge. Bits 16, 17 and 18 independently reflect columns, reflect rows and invert the rule levels. |
| 241–280, 282–287 | Colour, shake, waves, blur, scale, tilt, sampling scale, offset, speed lines, radial lines and independent waits. Selector 282 waits on the pan track. Selector 262 sets the final pixel size. Selectors 265 and 266 set viewport edges and matte RGB. The scene pass reads those tracks at `0x47c456` and divides both sample dimensions by one plus the amount at `0x47d68e`. |
| 288–342 | Pose replacement, eight entry and exit directions, position exchange, translation, scale, rotation, tilt, shake, opacity and waits. `Stand.dat` column 3 names the sheet. `StandPos.dat` supplies the anchor and off-stage flag. Local offsets follow each actor across swaps. |
| 343–349 | Begin and close a message and submit a speaker and line. A line at `0x4458bf` sets wait bit 4. The adapter resolves a leading eight-digit `@v` cue and supports `@n`, trailing `@k`, `@h` portrait references and `@s` line sizes. Selector 346 appends text and waits again. |
| 350–361 | Six independent word banks, even selectors write and odd selectors read. The persistent banks use a separate client-scoped file. |
| 362–367 | External and local jumps, calls and return. Event jumps resolve the script and label from columns 4 and 5 of `Event.dat`. The target search at `0x51f4b0` selects opcode 27. Parameter binding at `0x51f6b0` stops at a negative destination and substitutes the corresponding default for `99999`. The live adapter retains a caller PC instead of rebuilding it from a saved read marker. |

### Save and service ownership

The counted BIN adapter stores its own versioned slots on the client save
mount. The original Windows Save directory is untouched. A save captures the
pending instruction and the simulation time. A worker reopens each named
BIN and active sheet from the asset mount, validates the continuation and
resumes after the saved call. The save file contains no executable BIN,
worker handle or GPU resource. The previous layer IDs remain with the host
session so that a load also retires absent layers.

Selector 45 marks the next dialogue boundary for a menu save. Direct
writes through 44 and 56 retain their own call sites. For timed waits,
`0x43d09c` counts down the timer at offset `+0xb4`. A zero policy at
`+0xb8` permits confirmation and skip input to interrupt it.

### Layer tracks

Pictures and character slots share transform and opacity tracks. A queued
shake starts as soon as the previous finite shake finishes. A zero-duration
shake continues until replaced or stopped. Frame-driven effects keep running
while a text or choice wait owns the instruction. The raster tables at
`0x448940` and `0x44d970` select the blend operation. Mode 6 submits the
source twice, once with normal alpha and once with additive blending.
The shared wave filters approximate the native displacement grid. Scene
waves, blur, colour and pixelation read the composed backdrop before the
message panel. Object filters operate on the source image. A stand scale
command uses the same uniform track as a picture, including deferred
commands that wait for an earlier track to finish.

### SPM actions

The SPM 2.00 directory separates frame geometry from action IDs. A frame
has a 44-byte header, 28 bytes per region and 56 bytes per part. Parts
retain signed destinations and texture-relative source rectangles. The
texture names precede the optional action directory. A system sheet may
repeat that directory. The time for each frame is its encoded delay plus
one tick at 60 Hz. The selector at `0x47b530` preserves phase between
actions of equal duration. Frame lookup checks the selected reference
against the geometry table when the action is sampled.

Only the argument forms represented by the adapter are supported. The
[engine page](../../docs/wiki/engines/nexas.md) describes the playback limits.
