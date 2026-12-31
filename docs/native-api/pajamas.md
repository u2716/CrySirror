# Pajamas Adventure System

[Adapter guide](../../crates/crysirror-adv-machines/README.md#pajamas) · [Interpreter](../../crates/crysirror-adv-machines/src/pajamas.rs)

SF0001 starts at byte 32. The low byte counts command words including the
opcode in most cases. The 2004 style handler at 0x40B763 reads 20
operands for 80030B14. The 2019 handler at 0x40CED2 reads five for
01040805. The 2011 and 2019 handlers at 0x406471 and 0x4079C6
consume no operand for 00200C02. Both the VM and inventory use the observed widths. A preflight pass indexes command boundaries for branch validation.
TF0001 strings are NUL-terminated CP932 at byte offsets. FL0001 names are
one-based. Integer literals use signed 28-bit values and variable operands
retain the bank tag.

| Word | Implemented path |
| --- | --- |
| 00400001–00400501 | Local year, month, day, hour, minute, second read independently |
| 00410002, 00410103 | Set HHMMSS and read the play clock by unit and scope in the extended dispatcher |
| 04000902 | Test a one-based FL entry in snapshot history. Layer, music, effect and movie requests contribute. Other readers and cross-session persistence remain unverified |
| 05000201, 05000504 | Toggle music pause and fade in a new track with an independent loop operand |
| 05010101 | Immediately stop effect channels and reset the slot counter |
| 05000003 | Resolve BGM.ini sections, including WAV src and separate Ogg intro and loop files. Native WAV byte loop points are unverified |
| 01030D02 | Replace the working checkpoint, including the label, local banks, return stack, live picture and text state, window controls, thumbnail settings and looping audio descriptors |
| 01030903 | Resolve both thumbnail dimensions at the call site and retain them in VM snapshots. Shared by empty layers and slot previews |
| 01031103, 01031203, 01031204 | Write a thumbnail surface to a save file, load or create a blank surface, probe an existing file without allocation |
| 04040A03 | Copy a graphic object into a thumbnail or private copy of a decoded picture, clipping at destination edges |
| 01040002, 01040118, 0104020A | Clear one or all scroll groups, register track, knob and step buttons |
| 01040302–01040805 | Show, hide, set absolute value, query visibility, translate and clip. Includes reversed axes and linked scalar writes. Button auto-repeat timing is unverified |
| 01051102 | The controller selects the default cursor or PE cursor group 110. The worker decodes the first image and publishes a shared UI cursor. Native DPI image selection is unverified |
| 01010009, 03001003 | Selection templates, normal and focused label colors, sounds and font height. Uses the shared choice row layout |
| 80020402 | Bind the message control group. Buttons may call a subroutine and return to the same dialogue wait |
| 80020101, 80020201 | Restore and suppress the message layers without destroying the current text |
| 80020602–80020901 | Retain and release UI group 11 and 12 graphics. Their native display triggers remain unverified |
| 00101902, 00101C02, 00200401–00200601, 00201901, 00201C01 | Secondary bus gain controls and level queries |
| 00101B02, 00101D02, 00101E02, 00102002 and 0020 getters | Packed configuration fields including skip options in bits 8 and 9. Additional 00100C02 writes bit 28 |
| 05010103, 05020301, 05020403/04, 05020502 | Stop an effect or group, reset and update voice prefix filters and query exact entries |
| 05040002, 05040102, 05060404 | Secondary voice start and stop, secondary effect channel |
| 00101302, 00201301 | Continuous text rate overrides the preset. A confirm first completes the current message |
| 00101402–00101802, 00101A02 and corresponding 0020 getters | Write and query packed preference fields. The 24-bit field clears its preset without clearing adjacent toggles |
| 02000B02, 02010802 | Bitwise inversion and conversion to a boolean integer |
| 02001105–02001605, 02001905, 02001A05 | Indexed move, signed arithmetic, AND and OR. Source and destination use separate bank selectors and subscript expressions |
| 03010002, 03010101, 03010401 | Initialize, reset and compare the default and current name. Expand \y and select alternate voice filenames |
| 05010102, 05020101/02 | Fade all effect voices, stop voice immediately or with a duration |
| 80010604 | Wipe between retained images with a named mask, duration and skip option |
| 01000F03, 01001702–01001902 | Event registration, text-wait button and arrow callbacks, timer-posted click, CRT random value mixed with VM clock and counter |
| 01020002, 01020109/0A, 01020203 | Clear, register and activate button groups, left click or keyboard selection, ANM2 atlas regions or separate button images and sounds |
| 01020402, 01020502, 01020802 | Hide a group or the whole table, query active state or allocation separately |
| 80020B02 | Combine window alpha with image alpha in groups 11 and 13 |
| 80020003, 80020C03 | Assign normal and opaque window planes to groups 11/13 and 12/14 |
| 80020302, 80020E02 | Normal and auto wait marks. Read ANM1 images, tiles, timed waits and restart sequences |
| 01010707 | Four choice label alignments with offsets and span. Hit testing uses the original row |
| 03000802 | Query a message read bit by ID, retained in the session snapshot |
| 03000102–03000702 | Release, clear, print text or full-width signed numbers, show/hide, position and erase text in CP932 cells |
| 03001103–03001906 | Face and edge colours, font style, control flags, origin, ruby metrics and shadow offsets. See rendering limits below |
| 02000002, 02020002, 02020102 | Clear, stack and restore a variable bank |
| 0300000B, 80000104, 80020002, 80020501 | Message areas, routing and image-backed windows |
| 04001504, 04001604, 04001704 | Translate an image, change its atlas origin, copy an image with relative draw order |
| 04000304, 04000503–04000804 | Position, alpha, rotation, scale and pivot on individual layers |
| 04040103, 04040302 | Resolve a graphic definition or standalone image, validate and register its resource handle, release it |
| 05030002, 05030101 | Start blocking film playback through host media and close it |
| 01000202, 01000302, 01000401, 01000703 | Jump, local call, return and zero branch |
| 01000502, 01000602, 01000D02 | Timed wait, click wait with optional millisecond timeout, chapter label |
| 01010101, 01010203, 01010301 | Build choices, wait for a hit or confirmation and branch |
| 02000103 through 02000603, 02000702, 02000802, 02000903, 02000A03 | Assignment, arithmetic, increment, decrement, bitwise AND and OR |
| 80010104, 80010204 | Base and foreground groups with explicit or generated handles, replacement on the next group write after display and horizontal position selectors |
| 05030003 | Movie playback with an operand to preserve or stop music |
| 04000004, 04000102, 80010102 | Load and remove image layers, set backdrop |
| 00100E02, 00200E01 | Set and read the same auto interval nibble as 00100A02 / 00200A01 |
| 00100F02, 00200F01 | Set and query manual skip cancellation, independent of auto cancellation |
| 00200C02 | Read preference bit 28 without consuming the following instruction |
| 00100402–00100602, 00100902–00100B02, 00200901–00200B01 | Bus levels, masked preference writes and readback |
| 02010003–02010703 | Signed comparisons and logical tests |
| 05000003, 05010004, 05010102, 05020003, 05020101 | Music, effect and voice playback, effect and voice stops |
| 00100102, 00200101 | Change or query the host fullscreen state |
| 04010001, 04010102, 04010103 | Clear or run a timed group, with input-controlled completion on the extended form |
| 04010205, 04010206, 04010B03 | Replace a relative translation, append a timed displacement or append a pause. Automatic track selection depends on the player generation (below) |
| 04010505, 04010604/05, 04010704/05 | Timed opacity and short or timed scale and rotation records. Short forms replace the track |
| 04010307, 04010407, 04010504 | Constant acceleration, relative orbit with an explicit duration, and signed opacity deltas |
| 80010003, 80010004, 80010104 | Immediate or timed reveal, transition flags and background object placement |
| 80000307, 80000406 | Named or anonymous message, continuation and wait, optional voice for the seven-word form |

A normal or background graphic.def section resolves an FL0001 symbol to
a source image. The filepos rectangle uses pixel coordinates and dimensions
within that source. The alpha accumulator may start below zero. Clamp at
presentation so individual tracks can start fading at different times.

For 04000004 the loader checks compiled definitions first and also indexes
unsectioned .def files named by layer commands. A static filter with a
source image uses the image path. Other filter effects need separate
verification. LYRSADV at 0x438FA6 calls 0x437970 and then tests each
coordinate override at 0x438FAE and 0x438FC2. Position operands 1 through
6 use the plane anchors after image sizing. An explicit xpos or ypos,
including zero, overrides that axis. Mode zero keeps the existing layer
coordinates. Custom pivots and additional numeric marks on ordinary layers
have not been verified.

Layout and command references include [RxPJADV](https://github.com/ZQF-ReVN/RxPJADV/tree/298092fff155309f909c952a4d5be872e91b8b88) and
[PrismArkTools](https://github.com/Doddler/PrismArkTools/tree/4d940155920a4ae64c494fcd3fd4db0331ff57ae/PrismScriptSplit).
The command names in that reference are inferred. Timing units, mode flags
and audio loop behavior still need native comparison.

The history UI has entry selection, paging and single-voice replay.
Continuous scrolling, multiple simultaneous voices and the full native
pointer interactions remain unverified or missing.

The 0106 family registers menus, grouped hotkeys, callback stacks and
wait restoration. Menu images can bind an ANM1 object or filter.
LYRSADV 438560 and 436CE0 bind parallel BNM slots to a single graphic.
The ANM2 and ANM4 entry tables contain six and ten offsets respectively.
The menu tracks share the object scheduler for child references, sound,
motion and crop changes. The archive scan checks all 500 entries in 80
programs. The script path through the original menu is unverified.
The 2019 06000104 zero-handle form uses the shared plane allocator,
including context group offsets, collision checks and exhaustion.
The 0102 and 0107 extensions include button positioning,
hover callbacks and notification rectangles. Indexed hit masks, per-pixel
hits and complex child transforms are incomplete. Numbered 0103 saves
use the client save mount and preserve the system variable bank on load.
The saved marker resumes in the script after optional callback execution.
CrySirror JSON slots do not provide original SAV interchange.

In 2004 the 0401 constructors at 41F870–420310 reject unsigned IDs
outside 0–19. The 2011 allocator at 42E6D0 and the 2019 allocator at
43D2C0 instead use 64 tracks. IDs outside 0–63, including negative values,
request the first free track. If all are occupied they reclaim the first
track containing only pauses. With no eligible track or a 21st append,
the constructor declines the new record. A missing sprite consumes no
slot in the later handlers. Cancellation uses an explicit ID.
The 80030B14 style record identifies the early dialect in these samples.
An unmarked scenario defaults to the later allocator. None of the three
sample scripts directly encodes a negative track ID. The allocation tests
use synthetic SF0001 records through the interpreter.

Zero-duration keys inherit the batch clock. Finishing the batch applies
unfinished endpoints. Relative sprite motions from different tracks
combine. Wave turn rate −1 uses the shared CRT stream once per active
sample (420BB7, 42FAFB, 42FCFA, 43E83F, 43EA46). The early player truncates
wave offsets before adding the origin. Fractional overlap, simultaneous
changes to one scalar channel and random draws interleaved with other
subsystems still need comparison against running originals.

The 0402 group adds shake, flash and weather emitters. The 2004
04020005 controller accepts types 0–4 and at most 20 records. The 2019
04020507 group and range routes share an angular displacement within
each bucket. 04020204 in that build uses a backdrop for sepia and
grayscale (497EB8 and 497F18), and additive drawing for mode 8.
Native exclusion flags and groups without metadata remain unverified.
04020408 consumes eight operands. Its last operand controls warm-up.

The [dispatch inventory](../../crates/crysirror-adv-machines/tests/inventory.py)
reports SF0001 file observations separately from comparison candidates in
the 2004, 2011 and 2019 x86 dispatchers. The latter include commands unused
in the script samples. They do not exhaust computed jumps. The 2019 handler
at 0x40D06E consumes the operand of 01050102 without applying a setting.
The other 0105 settings still lack the complete controller service.
Remaining gaps include button repeat timing, additional events, display scaling,
additional ANM1 operations, use of retained graphic objects, compound
graphic definitions, child transforms and movie input callbacks.

### Text and message controls

The 2011 text manager at 0x4542A0 checks the 127-handle limit before
replacing an existing handle. Clear at 0x453390 retains the format. A
double-byte glyph occupies two cells. Cursor placement at 0x450B70 uses
unsigned 16-bit coordinates and backspace at 0x452810 rewinds both cells.
0x4509F0 replaces the font style without changing the height. 0x450C30
sets a second font and displacement for ruby read at 0x452950.
0x450E90 and 0x450EE0 write separate four-colour arrays. The shared
glyph path uses two endpoints for gradients and one edge colour.
Arbitrary four-corner interpolation, wrapped ruby and all embedded text
escapes have not been verified. Choice layout at 0x41C5B6 reads four
of the six fields stored at 0x40763A. The adapter preserves all six.

01000602 waits for a click or the auto policy for limits 0 and -1.
A timed wait resumes after the limit, excluding equality. All 96, 220
and 230 occurrences in the 2004, 2011 and 2019 samples pass zero.
All extended button registrations pass mode 1. Tests exercise disabled
and alternate registrations separately. The disabled-state animation
in the 2011 player still needs an atlas mapping.

The 2011 wait selector at 0x402E0D chooses the alternate mark when
bit 0x800 is set and a mark is assigned. A deliberately blank definition
differs from an unassigned mark. ANM1 wait animations use separate
dispatch tables at 0x40FF1C (2004), 0x4197B0 (2011) and 0x420020 (2019).
Command numbers here are decimal. Command 2 branches by byte offset
relative to the animation program. Command 3 restarts at the entry.
Command 4 takes a threshold and a byte offset. The branch is taken if
the shared time-mixed CRT sample modulo 100 is below the threshold
(0x40EFA6, 0x416F09, 0x41F1EE). The adapter rejects targets inside
operands or outside the program. Commands 11, 20 and 21 advance one
word, 18 advances two. Command 24 uses the same image arguments as 6
but continues dispatch on the same tick (0x40F4E8, 0x417496, 0x41F686).

For externally bound 2019 sheets, commands 7 and 48 move the sprite,
12 changes opacity, 23 changes visibility and 26 changes the sheet
origin. Commands 9 and 25 apply relative Z and XYZ rotations. The
projection at 0x444AB6 uses a negated Z angle and depth scaling about
the authored pivot. The interpolator at 0x41DED0 advances on the
dispatch tick. Commands 13 and 31 use velocity and acceleration,
14 and 32 rotate an offset, 30 shakes and returns to the initial
position, and 36 and 37 use quadratic and cubic paths. Command 38
accumulates RGB deltas before clamping. The mode-1 scale paths are
8, 33–35 and 39 (0x4330D0, 0x4332A0). Other renderer modes are
unverified. Command 27 waits for visibility, 44 compares animation
clock samples, 45 intersects local clip edges with the source tile
(0x444658, 0x459590), and 47 advances without yielding.

Commands 10 and 29 start another cursor on the same sprite. Command 10
yields and 29 continues the parent. The older image-table path activates
new slots on the next pass (0x40E927, 0x4164A4 and 0x416C60). The 2019
bound-sheet path appends a cursor to the live iteration (0x41F060,
0x41DDD0 and 0x420320). Each cursor has its own entry, waits and tween
progress. Completed tracks retain their contribution to the sprite.
The adapter rejects runaway spawning at its 512-cursor safety limit.

Directory tags 0x10 and 0x20 supply names indexed by the low nibble
(0x4100D5, 0x4199C1 and 0x41D5A1). Commands 16 and 50 allocate centered
one-shot effects on the primary and secondary buses. Commands 17 and
40 route through the two voice channels. Command 46 takes a loop flag
and a fade duration (0x417E09 and 0x41FCFC). The player consumes these
requests through the same mounted storage and audio services as script
playback. The `pj_mark_` tests cover cue ordering, channel allocation,
cursor activation, snapshots, branch boundaries, motion and projected
vertices. Retail pixels, timing, hardware playback and the 2004 voice
policy still need comparison. The legacy image-table path lacks the
bound-sheet tweens.

The 2019 extended blits at 41FBBB and 41FC02 use the eighth operand
as a blend index. 41 yields and 42 continues in the current tick.
The 2011 dispatch at 433231 ends at 8 and the 2019 table at 441908
ends at 12. The wait indicator retains decoded pixels for these
commands. It needs a known initial surface and rejects writes outside
its initialized rectangle. 43 (41FC49) interpolates amplitude,
frequency and integer velocity via state 19 (41EAB7). The velocity
increment truncates each fractional difference. Ordinary planar marks
share the scanline renderer with 040118. Compound XYZ projection and
ripple together still need a native comparison.

For single-source filters, 19 releases the object after the last
frame delay, 22 removes child graphics and yields, and 0 detaches the
cursor while preserving the displayed pixels. The 2019 image directory
includes two 512 × 307 filters with 22 frame copies followed by 19.
Ordinary graphic definitions have independent ANM1 cursors. 15 requests
a named graphic and yields, 28 continues immediately in the later ABI.
The low nibble of the name entry identifies the resource. A child may
have its own source image, initial opacity and animation. The 2004
ending programs use 15 with zero attachment flags. Delay and opacity
use elapsed milliseconds in this ABI. The interpreter also handles parallel tracks, random waits, fixed
rectangular copies, cropping and child transforms. Unrecognized ordinary programs
are reported as static graphics. Rotation and scale inheritance, mixed
programs outside this subset, and the complete ending remain unverified.

In 2019 the ordinary layer controller decodes entries 0–50.
16, 17, 40, 46 and 50 share the wait-mark sound queue and channel
allocator. The 41/42 raster operations decode source and destination
images before advancing, use the graphic object's pixel blend and retain
the result in the snapshot. The source budget is 32 MiB. This coverage
does not include high-bit extensions or confirm older 41/42 layouts.
Entries 1 and 49 share the default stop handler and
are not counted as independent commands.

The 2011 table at 0x403314 selects four native callbacks for
FFFF0001 through FFFF0004. Their active masks are 2, 0x42, 1 and
0x81. Bit 0x40 persists during a read-only skip pause. 0x4105DA reads
the fourth operand of 80000307 before setting it with 0x44E1B0.
The VM preserves the read set in snapshots. Cross-session read history
in the original system data and UI mode transitions still need comparison.

### Native checks

The 2011 dispatcher at 0x40A674 passes four operands to 0x401E30.
0x4010E0 resolves the indexed source before the destination is written.
The 2004 and 2011 effects-stop calls at 0x40A414 and 0x40FA95 both supply
slot -1 separately from the duration. The 2011 mask call at 0x41104D
resolves an FL entry. Mask coverage uses CrySirror's shared red channel
filter. Its exact feathering has not been compared to retail output.

The 2019 name records at 0x40E66B and 0x40E622 interact with the text
expander at 0x46EE3C and the voice resolver at 0x402360. Name editing
via the native dialog remains unavailable. 0x40750A clears the preset
bits when the continuous text rate changes. Glyph timing currently uses
a 60 Hz clock estimate. The option handlers at 0x40753D–0x4077B6 and
0x407A87–0x407B64 have readback tests. Presentation effects and persistent
settings have not been verified for each individual flag.

The 2011 group table at 0x5E8038 holds 32 pointers. 0x41D650 tests
active state while 0x407F1B checks allocation. Registration creates the
group, hiding it retains bindings, and resetting it clears the bindings.
The mode at +0x414 is consumed by 0x40594C and 0x405984. For
ordinary callbacks, mode 0 deletes the group, mode 1 keeps it active,
mode 2 hides it and mode 3 keeps the graphics visible while disabling
input until reactivation. The timed cleanup paths and additional focus
policies still need native comparison.

The 2011 SF0001 loop at 0x1EBC uses 80010004 with kind 0 at 0x1EF8
and jumps back at 0x1F08. When a button group is active, this immediate
display update yields for input even without a variable-bank restore.
In 3400-byte PJGraphicDef sprite and button records, the position floats at 3292
and 3296 agree with the compiled hit regions. The source rectangle at
3368 selects a tile within the atlas. The ANM2 hover state can play
a 0x10 cue before the 0x1A tile change. Resource IDs come from
the directory tags, so a 0x20 sound can follow a 0x11 image. Extended animation sequences
and the 5752-byte record layout still need separate verification.

The 2019 alpha setter at 0x416A98 applies the multiplier to group 11.
0x433707 scales the base alpha by that multiplier and divides by 255.

In 2019, 00101102 / 00201101 control MovieTexture volume. Playback
receives the clamped linear gain separately from the music and voice buses.
00101002 / 00201001 control automatic reading cancellation. 00300201
enables auto advancement, 00300301 disables it and 00300101 queries it.
The timer follows 0x402990 and 0x4197B4, selecting text duration or
voice duration according to the preference bits. Text counts Unicode
scalar values. Formatted text and device timing need player comparison.

The 2004 ANM2 files can supply the images themselves. The five program
offsets follow the tagged resource directory count and data offset. A
full-rectangle 18h blit selects a local image. Commands 10h and 12h handle
cues in the tested button states. Other command streams, crop variants,
latching and sound timing still need comparison. The short button command
supports built-in skip and automatic advance actions without treating their
reserved words as bytecode addresses.


The executable handlers at 0x406F5C (2004), 0x408C5A (2011) and
0x40B30C (2019) resolve two integers into adjacent globals. In the
2019 player, 0x455538 sizes a THUM buffer from the pair and the
empty-preview code at 0x40BFC5 passes the dimensions to 0x43CC60.
These are separate operations from the setter. The 2011 working record
capture at 0x408E12 (01030D02) calls 0x44F910. It copies 0x1F40 bytes
from bank 1 and 256 dwords from bank 3, plus the result register. The
2019 routine at 0x46B4C0 copies 0x1F40 bytes from each of banks 1 and 3.
The adapter uses extended audio commands in the script to distinguish
the two observed layouts. The working record is replaced on the next
capture and never captures itself. Bank 2 remains outside the record.
Native suppression during specific controller activity, device playback
positions and restoration from original disk slots remain unverified.

### Clock and audio dispatch evidence

Both observed Windows builds import GetLocalTime (2011 IAT 0x46807C,
2019 IAT 0x497078). The 2011 path at 0x40676E sends 00410002 and
00410103 to 0x411D4E, advancing by the encoded width without reading
operands. The 2019 code at 0x407D61 and 0x407E2B instead sets or reads
two counters. Its tick at 0x472B40 carries only above 3,600,000 ms.
The adapter uses host elapsed milliseconds independently of skipped
transitions. PJGraphicDef record widths 3400 and 5752 distinguish the
observed builds. Without a binary directory the mixer opcodes and the
elapsed query provide a heuristic. Other revisions need independent checks.

At 0x40F772 the 2011 player masks off the loop flag for ordinary
playback. Its faded counterpart at 0x40F884 also masks off the pause bit.
The 2019 equivalents are at 0x413CB3 and 0x413DE5. The pause control uses
the shared pending/live channel API. The 2019 resource history helper at
0x469460 sets a bit for file number minus one, queried by 0x469420.
Only the VM snapshot preserves this history here. The muted replay
tests control flow and asset resolution, not physical audio output.

### Thumbnail surfaces and composition

The 2019 dispatcher at 0x40BE20 uses subtraction to select the two read
forms. A probe of an absent file returns zero. The short form and mode
zero create an empty layer using the configured size (initially 160 × 90).
0x469590 supplies thumbNNN.gra and 0x469600 builds the 16-byte THUM
header. 0x4354E0 appends unpadded rows. The desktop harness compares the
saved header and BGRA bytes and launches a new process to check displayed
pixels. No external original slot was used for a cross-engine comparison.
These are image files only. Restoring a complete native game slot is separate.

At 0x415AC5 and 0x415C8C, the first operand supplies the object handle.
The original uses groups 1 and 4 and clears them lazily after display,
unless bit 2 is set at 0x4182FD. 0x42C392 (2011) and 0x437970 (2019)
give different horizontal anchor tables and vertical baselines. The current
path handles plain images. Authored pivots, compound graphic objects and
other version-specific position rules still require comparison.
The 2019 movie handlers at 0x4143CE and 0x41442B issue the same music
stop as 0x413C83, except when operand two of 05030003 is nonzero.

### Input table differences

The 2019 allocator at 0x46A5E0 reserves five 0x4C-byte tables. The
dispatcher at 0x402740 uses the key-up table at 0x402930. Enter shares
event 0 with the left mouse button, whereas Space selects 14. Page Up,
Page Down, Home and End select 15–18. Registration at 0x4084E7 reads
both operands through the variable resolver. The adapter accepts complete
taps as well as held/released pairs during message waits. In the earlier
dispatcher at 0x4025A0, Space still shares the Enter callback.
Extra mouse buttons, polling inside all menu contexts and event slots
outside these verified paths need separate checks.


### Wait marks and transitions

The 2019 lookup at 0x441B50 can read a separate .def file in addition
to the compiled table. The wait state selects the manual or automatic
mark before resolving the graphic. The sample has 15 compiled entries
and one external entry among the 16 referenced marks. The ANM1 reader
tracks visibility, additive drawing and the current atlas rectangle.
The tests advance a hidden mark before it becomes visible again.

The 2011 transition 80010004 at byte 0xD5DC selects mode 6 with a
300 ms duration. The outgoing image scales about its center and fades
while the UI stays in place. The renderer still draws separate layers.
Overlapping translucent layers can differ from a flattened original frame.

### Speaker graphics

The 2019 dispatcher at 0x414A44 clears the speaker list (06010001).
06010103, 06010104 and 06010106 push a name with one, two or four
FL references. The four fields at offsets 0x10–0x1C are the message name,
history name, message portrait and history portrait. 06010202 removes
the newest match, or clears the list for a null pointer. Lookups use
the suffix in dialogue and the prefix in history when the original
0x41C1C0 routine encounters a full-width at sign or a horizontal arrow.
The portrait renderer supports still graphics and atlas rectangles.
Animated expressions and exact placement in a multi-entry log still
need comparison.

### Context clocks and inline data

01000801 samples the clock at 0x405200, 0x406947 and 0x4083DB.
01000A02 waits until elapsed time is strictly greater than the argument.
The unsigned comparisons at 0x40CFDD, 0x41374C and 0x41982C all retain
the wait at equality. 01002602 reads relative to the current context.
The adapter uses VM milliseconds and separates menu interrupt levels.
Timing through nested script contexts remains unverified.

01000B02 writes the result register. 01000C03 resolves both operands
and stores the value in the second bank at the given index. 01000901
returns directly to dispatch in all three samples. The 2019 branch
at 0x408C52 skips the DWORD array in 01008002, while 01008103 at
0x408C5D consumes no additional words. Data inside the array is
excluded from the jump target table.

### Slot captions

The 2004 script uses 01030505, 01030606, 01030706, 01030806, 01030B06
and 01030C06 to position text in a retained text area. The chapter
label, scenario date, weekday and period come from the saved state.
File date and clock use the slot's local modification time. The 2011
system settings write (01031001) uses the separate profile described below.

### Field controller

The 2019 dispatch at 0x412450 resets the plane collection and writes
nine values. Six use thousandths. 04030210 creates or replaces a plane
by ID. 04031005–04031403 set or add position and rotation and set
opacity. The 0x45F940 cleanup path leaves the vectors intact, clears
the plane table and disables the field. The field state persists in
adapter snapshots independently of the older weather system.

04030302 starts the field. Only empty emitter lists can reach this
branch. 0403010E emitter creation, live particle geometry, warmup
of active emitters and emitter parameter changes remain unsupported.
The state tests do not establish particle rendering.

### Relative picture operations

The 2011 routine at 0x427D30 and the 2019 routine at 0x432D90
add displacement to the current coordinates. The atlas setter at
0x4348BA retains width and height. The short copy form at 0x40F2E4
uses the second argument as the source. The new layer shares the
image and has its own transform, crop and drawing order. The ordinary
image path accepts handles through 4095, including handles 2050 and
2051 observed together in the 2019 script. Compound objects, copying
a running animation and the longer 04001705 form need separate work.

### Window handles and motion channels

LYRSADV 41666E and 416B63 select groups 11 through 16. The allocator
at 43CA25 combines the group with a 20-bit serial. Returning this handle
through the result cell lets 04000304 move each window image independently
at its decoded size. 80020501 releases the handles. The compiled
PJGraphicDef layer word at offset 4 selects entry 7 (4B12A8, l_trueadd)
for additive wait marks. The 2019 button path at 4265AE calls 43CAD0.
The draw group from 438AB9 is retained and sorted at 43C9F7, so group
29 buttons are above group 11–16 window images. Additional context depth
offsets remain unverified. PF001 lookup uses external glyph cells and keeps
their advance even for missing masks. The inline parser counts whole
escapes for reveal and formats bank 1 decimal fields at execution time.

04000C06 replaces source edges, 04000D04 sets independent scales and
04001105 sets raw RGB. The timeline applies 040109 tilt, 04010A source
edges, 04010D positioning, 04010F endpoint orbit, 040111 and 040112
axis scales, 040116 color, 040117 texture offsets and 040118 scanline
waves. The ordinary sprite tests do not cover a composite made by 04000B03.

01031001 persists system data in pj-v1-system.json on the save mount.
The player also flushes newly unlocked backgrounds, batches of ten new
lines and a normal script halt. The bank 2 limit is 1000 or 2000 by profile.
The 2019 third bitmap, separate secondary timer, older display settings
and closing the application before script halt still need verification.

### Nested contexts and dispatch boundaries

The 2019 event tables at 46A5E0 and the 2011 tables at 44F100 separate
callbacks by call depth. Context returns release child layers and button
groups before resuming the parent. Exit state 6 and parked state 7 have
different behavior. A parked context can receive a callback.

In the 2019 player, 03001D05, 03001E02 and FFFF0102 reach 41829A and
advance by the encoded word count. The adapter limits this behavior to the
observed cases. For 02001703, 02001803 and 02001B03 the original indexed
unary helper rejects the original selector in all three examined releases.
The VM reports this error instead of performing a different operation.

### Picture groups and object surfaces

04000B03 at 40B5B0 (2011) and 40EE3F (2019) merges a range of groups in
the current context. The exclusive default upper limits are 13 and 11
respectively. A zero handle allocates a group 1 handle in RET. At SF+AFB4
the 2011 script selects groups below 4 and later uses the handle for a
wave. 04040C02 at 41327C instead scales live root layers into an existing
object without replacing the scene. The detached render runs through the
presenter after immutable assets have been prepared. The desktop harness
checks displayed pixels and reduced BGRA data in a separately written THUM.
Nonstandard drawing flags and blending still require comparison.

04040207 and 04040905 read untransformed texture rows. 04040D0B and
0404110B draw checkpoint text and chapter text into the image. PF001
external glyphs use the packed coverage mask. Host font fallback and GDI
rasterization may differ. The 2019 picture commands cover visibility,
ordering, scrolling, waves and loose-image replacement. The two observed
single-atlas ANM1 filters are supported. Arbitrary animated replacement
definitions and multiple-source filter programs remain open.

History controls register click regions and voice or rewind actions.
The VM retains the last 16 rewind points when the script uses rewind.
They do not persist across processes. Hover animation, disabled artwork
and multi-line layout have not been verified against the original.

### Additional SF0001 controllers

* 0403000A through 04031604 use independent field planes and emitters.
  45E420 updates an existing plane in place. 45E0E0 projects into camera
  space and fades by distance. The two depth queues share 1024 entries.
  Tests cover prewarm, random state across restore, near and far clipping,
  equal depths and batching. Trails and special UVs remain unverified.
* 01040107 and 01040204 operate on existing scroll groups. 01050504
  moves the idle image. Tests include the four directions, edge clipping,
  binding volume channels and releasing the last available button.
* 80000202 reads two operands at 414B6F despite the encoded count. The
  second sets the wait duration. A click can resume early. A nonzero
  finite wait expires strictly after the limit at 419751. The timer
  survives snapshots and pauses during menu callbacks.
* 00500001, 00500202 and 00500302 submit minimize, visibility and title
  changes to the host. Tests check the VM commands, not OS window focus.
  FF010004 accepts the packed duration form.
* Extended choice lists allow 254 entries on the later player. The
  default limit remains twelve. Long lists retain the original spacing.
  01002701 clears active choice and scrollbar hover without selecting a
  row. The 2011 player uses a mask and releases a focused scrollbar drag.
  The 2019 player preserves dragging. Multi-stage leave animations remain
  unverified.
* 04050203 reads three operands. The ANM1 controller currently accepts
  a single full-frame track. 04060203 evaluates its arguments and the
  original helper returns immediately.

00500102 requests activation or transfer to the next foreground window
(LYRSADV 408166). The OS can decline the request. Only Windows can request
the latter. 01001A04 registers a process-level exit request and 01001B01
clears it. 01002303 and 01002401 request Explorer and volume control.
The 2019 player leaves fullscreen before dispatch. Arbitrary software
launch is unavailable. Immediate and deferred requests report this at
their point of use.

03001A01 (TSADV 40AFF5 to 451720) retires text drawing records in the
shared 1,024-glyph pool, including ruby and image alpha. Special slides
and indirect writes still need verification. LYRSADV 413BA4 and 413BE8
address movie-backed graphics (04060103 and 04060304). The player reads
up to 32 PJADVLISTFILE entries and switches the active clip through the
host media service. The desktop test uses three generated MPEG clips.
The local 2019 graphics definitions do not exercise this path.

80010D04 (41657C) reads the slot, duration and flags. The empty slot,
disabled and skipped paths are supported. A declared external transition
DLL remains unsupported and produces an explicit error.

The raw inventory retains three comparisons inside handlers.
40000001 compares weather parameters at 409B51, 40E1C8 and 411A4D.
The 2004 checks at 404B5F and 404B68 compare the saved button target
at 44F314 against FFFF0001 and FFFF0004, also used at 402C01.
