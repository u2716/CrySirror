# Propeller / Stuff Script Engine

Mode: `adopt`. The adapter reads native MSC code. It does not execute the Windows
binary. Shared MPK and MGR providers supply assets, the image service preserves
32-bit BMP alpha, and the host owns layers, text, audio, movies and input.

Run `crysirror play /path/to/installed-game` with the MPK files together.
The standard profile uses 800 × 600. The extended mixer prologue in
`99opening.msc` selects the 1024 × 576 widescreen profile.
The startup title selects either Shift JIS or GBK and
the corresponding host font. Use `--font` to override the font.

## Native format

The addresses below refer to the 32-bit Asairo executable. The loader at
`457E10` reads a two-byte prefix, a little-endian code offset and two
byte-length-prefixed tables. Each nine-byte record contains a tag, a one-based
32-bit label and a 32-bit byte offset relative to code. The first table is
local to one script. The second supplies exported macro entry points.
Local calls have an eight-entry return stack.

`4519E0` reads a group byte and each handler reads a command byte. The
[operand table](src/msc.rs) lists the binary layouts. `446A10` consumes a
selector and a signed little-endian word of four bytes, including for implicit
values. `457DE0` reads a four-byte byte count followed by the string.
The standard dispatch table has 120 slots. The widescreen audio dispatcher
at `451E80` adds commands 15–22 for immediate and timed changes to the
music, current voice, indexed effects and voice master gains.

The compact format has 100 slots. Each label record occupies seven bytes.
The selector payloads and string lengths are signed 16-bit fields while
code offsets remain 32-bit. The loader at `4067AD` in *Bullet Butlers* (2007)
XORs whole scripts with 0x88. The adapter recognizes such a script by its
prefix, which is zero in a plain one, and needs no key from the user.
Startup requires a valid MSC directory and a window-title command.

| Group | Entry | Command IDs in decimal | Role |
| --- | --- | --- | --- |
| 0 | 4506D0 | 0–20, 22–23, 32, 48–55 | Variables, branches, calls, timers, screens, saves, macro tracks |
| 1 | 44F050 | 0–31 | Routes, asset volumes, text and UI configuration |
| 2 | 447810 | 0–23 | Sprites, MGR frames, tweens, masks and blends |
| 3 | 448DB0 | 0–3 | Transitions, tone and movies |
| 4 | 446D70 | 0–4 | Per-sprite callbacks and control roles |
| 5 | 44D3B0 | 0–7 | Dialogue, names, cursor and history |
| 6 | 449290 | 0–14 | Music, voices, effects, previews and timed callbacks |

### Presentation and volume commands

- 0.22 reads one byte. Zero forces presentation even when the frame timer
  falls behind. A late update can omit a presentation without stopping the VM.
- 1.22 selects a one-based palette index. Compact dialog 101 uses the first
  color of the corresponding 1.8 pair for its window transparency preview.
- 1.23 reads the logical directory and the MPK filename in that order.
  The adapter resolves the directory against installed client volumes. A
  missing volume sets the failure flag consumed by 0.51.
- 3.0 reads an effect, a rule filename, a duration and a keep-text byte.
  The render switches are at 403560, 45DA00 and 467CB0 respectively.
  Modes 2 and 46 use the first MGR frame, falling back to a crossfade if
  the rule is absent. Mode 1 cuts immediately while retaining the wait.
- 3.1 reads an effect, a duration and a keep-text byte. Modes 0–2 shake
  the camera, 3 applies a negative and 4–5 flash red or white. In Asairo,
  the negative selects entry 3 at 404420, then 4056B0 dispatches through
  vtable offset 72 to 411440 and the pixel operation at 411380.
- 3.3 reads the movie path and a nonzero skip permission. During 0.48
  read-ahead, compact skips all movies. Standard and wide stop scanning
  at a mandatory movie. A dismissal consumes the press.

## Execution and boundaries

A client-scoped task loads the script set. Sprite changes request bounded
decode jobs. Only the VM owner publishes the completed images and retires
unused generations. Foreground waits suspend script advancement while
independent macro tracks and input callbacks retain their own PCs.
The title, dialogue buttons and menu destinations come from the scripts.
A choice stops on command 0.6. The click jumps in the registering scenario
(`450090`, `45D2D0` in the wide build), so a save after selection retains
the new branch. The wide image loader at `463CF0` and the compact one at
`405080` clear the sprite if an image file is missing. A decode failure still stops playback.

In the compact profile, command 1.1 registers the scene setup script and
0.7 runs it before the selected scenario. Command 0.15 opens a three-page
settings dialog (resource 101, procedure `406AE0`). The desktop host
presents the shared controls in a separate window. Hosts without secondary
windows draw them in the game view. OK writes the settings to the client
save root. Cancel discards the changes.

## Storage

The storage task reads and writes LZF-compressed `sceneNNN.dat` files under
the client save root. The adapter retains the scenario position, local
variables, sprite state, message, looping sounds, main button handlers and
eight parallel macro positions. Standard and wide layouts also store the
return stack and up to 50 messages on the current page. The panel
uses slots 000–099 for manual saves. Slot 100 holds the latest quick save.
The thumbnail uses the scene backdrop. The save task also maintains
`system.dat` for settings, global variables and read flags in all three
profiles. The compact system record (`413530`, `413650`) expands to 266,980
bytes, with 1,024 globals starting at 728 and 256 read maps starting at 4,824.

The [layout definitions](src/save.rs) follow the scene writers at
`447230` (standard), `4576D0` (wide) and `409D90` (compact). Macro wait durations, in-flight
tweens and earlier backlog pages are not restored. Interchange with the original
Windows programs is unverified.

Wallpaper and sound-scheme commands export to the client save root.
They leave desktop settings unchanged. Message timing, transitions and
composite effects can differ from the original. Unsupported commands
report their script and PC.
