# Tmr-Hiro ADV System

Mode: `adopt`. The `tmrhiro` adapter implements the Win32 line-script VM.
[Source profiles](SOURCE.json) identify the executable used for the addresses below.
No executable, DLL, reference implementation or game data is linked into the adapter.

## Native contract

The 2006 loader (4080A0) reads a little-endian 32-bit line count followed
by LF-terminated records. The script alphabet is mapped per byte before
splitting operands (40DCE0). Names and dialogue use CP932. This profile has
one-byte operations, binary selectors, fixed-width hexadecimal coordinates
and decimal byte-bank indices. Empty records advance the PC. A 21 record
indexes the following line by label (4085A0). The 4084A0 fetch loop advances
the caller past the call. A load on the task pool publishes a complete frame
before fetch resumes. A failing operation reports the script, PC and opcode.

The launcher requires a PAC directory containing a line-format `srp/start`
and the GRD mount. Shared `crysirror-formats-arc` readers expose each of the
six PAC namespaces independently. GRD is decoded to a cropped image within
its logical canvas. The MUS mount supplies seekable WAVE views over PCM.
The VM submits layer changes through the scene service, requests audio from
the shared mixer, and waits for input, audio completion, task completion or
logical-clock deadlines. A missing voice cue leaves its dialogue playable.
Voice preparation errors are exposed in diagnostics. Required asset failures
remain errors.

## Dispatch

408870 has 97 explicit cases. The table groups their hexadecimal IDs by
handler. Operand layouts are specific to this build. Label metadata and blank
lines are outside this count.

| IDs | Handler and scope |
|---|---|
| 14–1B | 41DCE0 dialogue fields, optional voice and speaker, name substitution and input wait. 41E6A0 breaks CP932 lines and 41EEB0 positions ruby. |
| 1E–20, 22 | Jump, push, return and signed comparison. Current script or another entry, optional label. At most 19 saved callers (40FC40). |
| 23–26, 27–28 | Text and image choices, atlas hover regions and map enable reset. Keyboard and pointer hit testing. |
| 2A | 410380 / 410400 composite button menu, disabled tiles, hover atlas and consumption of the selected MAP flag. |
| 2D–2E, 31 | 410640 and 4122C0 counted map and tree panels. 31 is consumed only as a typed child row. |
| 32–3F, 46–4C, 50–51, 55 | Background replacement, plane slots, portrait groups, motion, scale, opacity and day overlay selector 001. Selector 002 binds a background pair to SYS 120–122 (413040 and 4174A0). Shared crossfade approximates patterned transitions. |
| 59 | 416890 freezes the displayed scene below the UI. A cropped region moves on plane 10 with zoom and optional fade. |
| 5A | 41AAD0 movie playback from the game directory via the shared media service. Wait for end or skip and release the stream. |
| 5B–5C | Flash and attenuated shake sampled on the host clock. |
| 61–63 | 425920 / 407310 prepare one-based GRD frames from a numeric filename pattern, play once at the specified millisecond interval and release the sequence. |
| 64–66, 69–6B, 6E–6F, 73–74, 76, 78 | Music, sound effects, voice and secondary effects, fades and stops. |
| 82–83, 9D, D2 | 41F550 byte-bank arithmetic, reset, conditional assignment and bounded random result. The random sequence differs from Win32. |
| 8C–91, 96–9C | Message window, menu lock, skip and ending controls, timed, channel and input waits. 98 observes the music source clock in 100 ms steps (428539). |
| A0–A1, A3–A6, AA | Script and chapter identity, quit confirmation, regular save/load, session volume controls and host text entry. |
| 29, 2B, D4 | The executable parses arguments, calls empty functions and yields. The adapter checks the payload and yields for one tick. |
| C8–CA | C8 modes 1–3 step through visited CGs, call a visited scene with return to the page, or play music while the page stays open. C9 reads a counted replay table. CA selectors 24 and 25 edit and play lists. Selector 26 displays a group heading when a member has been visited. |
| D3, D5 | 410010 draws from three GLO weights. 410270 ranks four scores in stable descending order, reading candidates from operands 3, 4, 5, 2. Both write GLO 000. |

The synthetic player test uses the saved line bitmaps to check dispatch
coverage and verifies counted records through their parent operations.
Run `python3 crates/crysirror-tmrhiro/tests/player.py target/dev-release/crysirror`
with FFmpeg available to generate the silent colour clip.

## Dialogue

41E6A0 starts each row with a two-byte indent or opening quote. It wraps
at 42 CP932 bytes, allowing one trailing mark from the 20-entry punctuation
table and a second from its first six entries. A literal \n starts a new
row. 8D selects the four-row window (01) or continuous 16-row page (02).
The latter places names on separate rows. 90 clears the page. The scene
service receives pre-broken rows on a 35-pixel grid.

41E180 and 4174A0 define the button atlas and actions in window mode.
8E 02 suppresses the four save/load actions. Quick save and quick load use
slot 900. The in-memory backlog retains 32 messages and their voice cues.

## Regular saves

4155C0 writes `save/savedata.NNN` in the client save mount. 414FB0 reads a
3,400-byte record. The first 256 bytes hold the display header. Four banks
follow (TMP, GLO, MAP and SSF). The active script and PC start at 1068,
twenty 40-byte return records at 1136, stack count at 1936, twelve 116-byte
plane records at 1940 and music at 3332. Byte 3365 stores the window mode.
Other trailing UI fields are reserved. Saving during dialogue replays
that line on load. Script-issued saves resume at the next line. Restoration
loads and validates the scripts and PCs on a worker before replacing the VM
stack. This format is independent of generic runtime snapshots.

## Global progress

The 1,028,729-byte `savedata.000` record is loaded before the first script.
It holds SYS, STA, HSC and CGV banks, 2,000 script read bitmaps, preferences
and player names. The VAR sections in `srp.pac` supply the native image and
replay indices (41A51F, 41A120). The player updates the read bits (41ED40),
names and observed progress when saving a regular slot or confirming Quit.
Each file is committed atomically through the game save capability. The
player preserves unknown preference bytes. It rejects unknown record sizes.

## Replay lists

410DF0 loads `save/savedata.201` at startup. 410DE0 writes it on confirmed
quit. The file holds ten lists with 25 records each. Each record contains
a 40-byte CP932 title and a 32-byte script name, both NUL-terminated.
Control IDs 1 and 2 play or append the selected scene. IDs 10, 11 and 12
play the list, remove the selected row and clear the list. A replay queue
belongs to its caller depth so nested script returns do not advance it.
