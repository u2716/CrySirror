# ArcGameEngine SYS3 and SYS4

[Adapter guide](../../crates/crysirror-adv-machines/README.md#arcgameengine) · [Interpreter](../../crates/crysirror-adv-machines/src/age.rs)

The S3IC or S4IC base directory is expanded once with shared LZSS. Raw resource
ordinals index 80-byte records. Reads use the listed ALF byte range or a loose
file for an unassigned offset. The module body starts at byte 52 for SYS3087 with a two-table header and byte 60 for three-table modules. The
PC and table offsets count 32-bit words relative to the body. Operands are
type and payload pairs. Types 0–5 cover immediate and global integer,
single-precision and string values. Types 9–11 select locals. Type 12 dereferences a frame-local integer reference.

| Hex opcode | Implemented path |
| --- | --- |
| 196, 197, 2FE | Horizontal furigana, size and face independent of primary text. 2FE is documented for SYS4448 |
| 2ED–2EE | SYS4443 message fade percentage readback and publication timing |
| 131, 141, 1B5 | Message-window transparency (0–16) and persisted per-glyph delay. 74 overrides live delay only |
| 1C7, 1CA–1CC | Effective skip, shared read-skip preference and transient page state |
| 83, 85, 1BB, 1D0, 1D2–1D4, 2F3 | Newest entry outside text view, clear, suppress, relative navigation and typed metadata and voice lookup |
| 1CE | Explicitly start or erase the animated wait indicator for the last waiting layout |
| 24D | Delayed, retimed green-channel MPEG movie masks on retained object ranges |
| 223–225, 24F–251 | Retained range opacity, clear, erase, wipes and directional or radial blur |
| 7B, 7C, 199 | Per-frame hide and restore handlers, script owner check, parked input wait and consumption of the restoring action |
| 1AD | Numbered save depth marker, cleared on unwind. Original numbered serialization remains outstanding |
| CC–CF | Interval callbacks with independent deadlines and owner checks |
| 13A, 2DA, 23B, 2EB | Decimal formatting, digit fields and catalog version fallback |
| 1BF, 1CF | Voice duck mask, one-shot release and 100-step BGM return |
| 20C–20E, 222, 23D | Present, select or clear a target, render a range and release transient surfaces |
| 216, 258, 259 | Live and page resource identities and reload policy flags |
| 217–21A, 21E–220, 226–22F, 253–257 | Object and range transform clocks, pivots and pose queries |
| 230–235, 239, 264 | Independent sheet, tint, scale, rotation and translation cycles, timed cell sequences and one-way translation |
| 238, 24E | Shared animation window seeded on first wait poll, force inhibition and one-shot service flags |
| 324–32F, 33D | D3D9 and D3D11 scene effects, mesh slots, lighting and camera |
| 01, 06–08, 143 | Exit at the current PC, preload, unload or call reusable script slots, run append modules in order |
| 0B–0F, 11, 13–16, 1E, 1F, 34 | Surface copy, clipping and blits including SYS3 blend variants |
| 60, 63, 66–6B, 12C, 12D, 12F | Typed references, comparison and cell operations |
| B7–B9, BF–C3 | Retained and one-shot channel 11 tracks, pause, fade, queries and selection. Older builds use BGMnnn.OGG. XAudio2 builds use the numbered catalog and packed sound-list references |
| 25A, 25B | Reset to solid presentation margins or load a fullscreen background, keeping the game viewport independent |
| 2FC, 2FD, 308, 30A | Primary contact, ordered contact arrays, registration and gesture-to-action mapping. Input tracks can supply a one-frame touch_gesture ID. Physical gesture recognition remains open |
| 353 | DPI-aware window resize when both dimensions change, with physical size saved in the profile |
| 35C, 35D | Latch independent PCM first-pass and repeat regions at play. Compressed tracks keep their full buffer |
| 358, 35A, 35B, 35F, 360, 363, 364 | Configure room reverb or echo, cancel a fade and clear the pending effect, fade in or out, arm the next load and query the configured effect |
| 330, 332, 334–33B, 33E | SYS4443 model and mesh slots, transforms, projected geometry, textures and animation |
| 341–352 | Cubism model slots, motion and display state, with version-specific handling of rotation |
| 384, 386–389, 38F–393, 396, 398, 399, 39B | Retained brushes, vector geometry, text formats, layouts and animated transforms |
| FB, FD, FF, 100–105, 108–109 | Input table, callback registration, stepping and queries |
| 20F, 236, 23A, 23E, 23F, 241, 245–246 | Surface movies, modal and service waits, delay, seek, playback rate, status, current position and stop time |
| 237 | Mirror either axis of a texture |
| 32, 33, 35–37 | Scale, grayscale, mosaic, timed mosaic transition and horizontal blur |
| C5–C7, 1BA | Mixer volume, route switches, live gain changes and profile persistence |
| 214, 21C, 21D, 242–244 | Swap, wait, copy, detach, finish and restart color tracks. Click fast-forward during the wait remains unverified |
| 320–323 | Snapshot seven vertex arrays, update the texture stages and draw a strip or fan through projected mesh commands |
| 12E, 147, 148 | Resume a rectangle intersection scan, test a polygon by even-odd crossings, query the unsigned top-edge dwell value |
| C8, D0–D6 | Timed callback sequences |
| 132–139, 13C–13F | Queue and stack services |
| 1F4–1F8, 1FA–1FF, 202, 203, 207, 208, 20A, 20B, 215 | Batched updates, bitmap handles, transforms, tint, timed changes and tiled surfaces |
| 80, 198, 1A5, 2BD | Current layout, origin, font selection and per-run weight |
| 88, 97, 19A–19C, 1B6–1B9, 2CC–2CD, 2E6–2EA | Skip control, action-bound hotspots, wheel and Auto timing |
| C4, 1BC–1BE, 1C4, 1D5, 2BF, 2C0, 2F4–2F8 | Playback status, queued or delayed voices, mute-next, stop and per-voice pan |
| 2C5–2C8, 2EC | CP932 byte and character lengths, slicing and decimal parsing |
| 02–05, 8C, 8F | Frame exit, call or replace script, local return, jump, local call |
| 09, 130 | Restart from script zero, distinguish first execution from restart |
| 0A, 0D, 1F9, 73, 2BC | Load AGF or allocate a blank surface, configure atlas regions for wait markers |
| 17 | SYS3 in-place horizontal or vertical picture reversal, including alpha |
| 26–28 | Blocking edge wipes, parallel and staggered reveals from all four edges |
| 21–25 | SYS3 front-buffer and SYS4 backbuffer fades, including scratch allocation for solid endpoints |
| 2A | Captured picture shake in either or both axes over black |
| 306–307 | Persistent effect skip input policy for blocking screen transitions |
| 20, 25A | SYS3 clipped fills on picture surfaces, SYS4 display background color |
| 6D | Exchange active and alternate global integer, float and string banks. Preserve current locals and snapshot both sets. Native shared-save import remains outside this operation |
| 61–62, 64, 6C | Bind integer references with signed offsets, copy inline arrays and clear ranges |
| B4–B6, BA | Preload a base or append catalog sound, play once, release or loop on channels 0–12 |
| 1A2–1A3, 1A9–1AA | Read or write global integers and strings in client profile storage |
| 2DC–2DE | Enumerate and look up the client font catalog, including vertical face names |
| 50–5F | Wrapping integer arithmetic, signed division and remainder, moves, bitwise operations, shifts and comparisons |
| 6E–72, 74–76, 79, 7A, 7F, 8B | Retained text runs, layout, reset, input, reveal speed, font size, color, cursor and spacing |
| 90–94 | Inclusive hotspots, modal waits and poll callback, cancellation, text-wait activation |
| A0–A3 | Conditional branch and integer switch |
| 192–195 | Copy, concatenate and compare strings |
| 2D0–2D3, 2D5, 2D7, 2DF–2E4 | Float arithmetic, assignment, truncation and comparisons for numeric operands |

An intra-script callback pushes a return word address. A modal activation
clears its menu and transfers control directly. A text-wait callback returns
to the waiting instruction. The implementation uses a single active module
and does not provide a general scene coroutine scheduler.

[SYS4 format notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/sys4-format-notes.md)
and the [opcode reference](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/opcode-reference.md)
document multiple revisions. A matching header alone does not establish
per-revision behavior for a specific game.

The 4.72 XAudio2 route has 32 effect slots, a reserved channel,
music and three voices. It keeps a source master level and a separate
mastering gain. A scaled voice replaces only the source master.
Channel fades use the VM clock to model 30 ms worker polls. Physical
audio timing, native effects, multiple monitors and touch hardware
remain unverified.

The [inventory](../../crates/crysirror-adv-machines/tests/inventory.py) compares
operand counts against the [multi-revision catalog](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/vm-map/opcodes.toml).
531 of its 558 entries have matching dispatch and arity. All 502 distinct
IDs in the catalog's 24 script observations have a dispatch arm. The 56 IDs
outside those observations include all 27 missing handlers. These totals span
21 script revisions. They measure decoder coverage only.
Native DAT compatibility, voice history,
text-view navigation, message settings, weather, 3D scene services
and other commands remain incomplete. The annotation handlers 1A7 and 1A8
consume only their declared operands. The 12F stable permutation writes
an initial zero even when the input count is empty.


The 27 remaining catalog IDs are 10, 2C, 65, 81, B0, B1, C9–CB, D7,
145, 146, 14A, 190, 1C6, 1D6, 200, 201, 206, 209, 210, 240,
2BE, 2C1, 2C3, 2C4 and 2D9 (hex). Separate revision notes also mention
handlers outside this catalog. Supplying the pinned [revision notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L2829-L2838)
to the inventory adds the 4.72 and 4.82J unused comparison rows and
4.85Q's drawing opcode 385. These yield 16 more distinct IDs. Of these,
255, 2ED, 336 and 338–33A have dispatch. The other ten are 24B, 24C,
2CA, 2CB, 309, 331, 333, 33C, 359 and 385. Combined coverage is
537 of 574 known candidates, with 37 missing dispatches.

The 4.15D retail S4IC415 catalog of Ikusa Megami Zero spans seven ALF
archives. All 1,251 SYS4415 modules matched the three instruction indexes
and used 245 distinct IDs across 1,665,495 instructions. The public bg0
observation also uses 143. Neither corpus exercises the 27 gaps above.
An address label alone does not establish registration in this revision.
At CHANGECHAPTER word 0x576, 6C clears 313 integer cells per iteration.
Range clears remove stored keys after checking both bank boundaries,
so untouched zeros no longer consume the VM's occupied-cell budget.

For SYS4415, object scale commands 1FD and 21E can collapse a quad
to zero area. The renderer omits that draw while advancing its tracks.
A collapsed depth axis alone keeps the drawable plane. SC0000 contracts
an object at word 7169 before the fast-forward submission at 64815–64816.

FIELD binds 17 AGERC services using 14C at words 3–83. The
[field adapter](../../crates/crysirror-adv-machines/src/age_field.rs)
uses typed slots and VM integer cells. The eleven map setters at DLL
offsets 1100–12FF copy 10,000 coordinates per axis or 100 counts,
flags or indices. 1310 sets the three active row counts. 1340 captures
points with a stride of 100, resetting minima while preserving existing
maxima. 1610 and 1650 set character movement and search wall segments.
A direct crossing clips the next search, while a radius contact preserves
the destination. 1A50 and 1AD0 use a segment from (-1,-1) to the query
point and return the first matching land value or zero-based event index.
The [installed-script test](../../crates/crysirror-adv-machines/src/age_border_tests.rs)
feeds controlled coordinates to the original 19 call sites. This tests
the script boundary separately from playing through to the field.

In the same edition, saving from the dialogue menu suspends 72 at word
3833. That runtime return address has no T3 ordinal. The terminal frame
keeps the local calls below the first hotspot callback. The live menu still
returns to 72. In the slot-zero test, 19E writes SYSTEM4 T2[7] and SC0000
T1[1] with T3[19]. Restarting and loading through 1A1 reproduces the frame
at word 3836 and the next wait at 4469. This checks CrySirror slots only.

The [4.43B model notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L1313-L1367)
identify 336 as a rotation applied after scaling. 33E accumulates rotations
before scaling. The scale, rotation and translation tracks 338–33A share a
clock seeded on first draw and reset by 244. Their operand layouts and
interpolation follow the corresponding Live2D channels. The native model
handlers have no known script calls in the compared set, so their precise
wire encoding and timing still need independent confirmation.

For [SYS4438 range transforms](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L3720-L3727),
255 uses first handle, count, XYZ axis and angle in degrees. It changes
the current rotation only on existing objects in the half-open range.
The six-operand layout follows the described worker and the individual
axis-angle setter. No retail script call was available to independently
verify its encoding. A synthetic desktop scene checks the rotated
rectangle and its unaffected neighbour. Position setters and queries
219 and 21A keep fractional coordinates through the draw matrix and VM
snapshot. Only integer output operands and the host layer rectangle
truncate the coordinates.

The [SYS4422 layout selector](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L15557-L15571)
resolves a zero slot through 80 before 1D9 writes layout +70.
[SYS4443 4588F0](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L1421-L1426)
publishes vertical text for value one. The adapter follows the other layout
commands' slot-first operand convention. No observed script uses 1D9, so the
operand order, exact column origins, glyph metrics and other revisions
remain unconfirmed. The generated SYS4443 harness exercises column flow
through the host's upright CJK glyph transform. SYS3 rejects this command.

42A4A0 reads IMediaPosition +24 (23E, current playback position).
42A520 reads +28 (23F, stop time). The adapter reads the current media
clock in milliseconds, including delayed starts and explicit seeks. It
uses the adjacent stop-time query's -1 convention for unbound slots.
This last boundary still needs confirmation on a native 23E call.

1BC stops the three voice slots together and retains resident data.
2F6 releases one voice. SYS4482 458980 consumes the pan operands
without evaluating references. SYS4485 505890 latches 2F8 pan in
[-10000,10000] on the next load. Host stereo panning has not been
compared to the original XAudio2 matrix.

The SYS4485 effect configuration survives a restart of a resident voice.
A new load consumes the apply flag. Clearing the configuration leaves an
already attached effect intact. A desktop test measures a 4,800-sample
delay at 48 kHz for a fully wet 100 ms echo. Room reverb uses a shared
feedback delay network with room size in feet. Its impulse response has
not been compared with XAudio2.

The AGE path uses the shared DirectX reader for text and binary X
0302/0303, including MSZIP tzip/bzip, named materials and animation.
Skin weights remain unsupported. SYS4482 and SYS4485 use CMO instead. The Cubism tests use synthetic
model and motion data. The 4.85Q handlers at 45F340 and 45F640 skip
rotation operands for 348 and 34C. Original model output and the small
native delay remain unverified. Vector targets capture the drawing at
render time, while independent copies retain their own transform clocks.
Text layout currently uses solid ink and limited typography. The adapter
limits gradients to 64 stops and geometry to 8,192 vertices.

The [engine notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md)
describe the animation clock, flag lifetime, voice duck envelope and hidden
window. Tests exercise script and input entry, cross-module rejection and
restoring a suspended page without advancing it. Voice gain uses the default
50 percent in the engine volume domain. The original configuration registry,
click skip policy, interrupted background voice hardware timing and numbered
save file restoration remain unverified.

The [leaf mesh notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/superpowers/specs/2026-11-20-title-leaves-design.md)
and SYS4438 module 21257 at word 0x62A identify the camera, directional light,
two mesh resources and a 30-leaf emitter. The adapter reconstructs the mesh
cache from catalog IDs on restore. The D3D9 path uses X geometry, with
directional lighting. D3D9 point and spot lights remain unsupported.

On SYS4482 and SYS4485, [329](../../crates/crysirror-adv-machines/src/age_cmo.rs)
loads static [CMO geometry](../../crates/crysirror-scene/src/cmo.rs).
The loader collects all eight texture names per material, searches the base
catalog before mounted appends and binds the diffuse map with linear wrap.
A missing catalog texture fails the load. No loose files are opened by model
paths. DDS decoding uses the top mip. Skinned meshes and skeletons are rejected.

The [4.82J display rules](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L2604-L2706)
give 32E and 32F three light slots and retain the supplied direction length.
32D changes the model ambient. Leaves use white ambient, 33F RGB, height fade,
vertex colour, and normalized inverse-transpose normals. Leaf draws share
depth within a projected frame. The step consumes the two jitter draws without
applying them and keeps the random respawn height. D3D9 projected particles
have a half-pixel offset relative to D3D11. Specular material response, shared
depth across separate layers and exact native transparency order are unverified.
The desktop harness uses two overlapping generated CMO meshes, a transformed UV,
and a DX10 DDS to check colour, occlusion and wrapping.

The [polygon reference](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/superpowers/specs/2026-11-19-polygon-objects-design.md)
describes the retained vertex arrays. The desktop harness checks zero, one
and two texture stages and the movie rectangle. Audio tests exercise retained
IDs, pause, interpolation, snapshots and restarting after silence. They do
not measure speaker output, disc-specific ducking or every revision's
same-track policy.


SYS3 captures full-size transition inputs before touching surface zero.
Intervals up to 64 ms use sixteen steps. Longer intervals use 256 steps
spaced by the integer interval divided by sixteen. The last frame is
published before script execution resumes. Unit checks cover elapsed
time, slot aliasing, alpha-preserving flips, active skip and endpoints.
The optional click-to-skip setting, native save behavior for flipped
pictures and capture of SYS4 offscreen targets are unverified. Snapshots
are unavailable during the blocking fade.


### Range effects and ADV state

SYS4438 module 323 at word 0xD1A runs 250 with a 2500 ms clock. The
[compositor](../../crates/crysirror-adv-machines/src/age_composite.rs) keeps
each command until erased, including at the end of its clock. A new draw
samples current source layers. The two-entry capture cache has a 16 MiB
limit. The CPU blur samples 13 taps. Its kernel and the backbuffer policy
have no pixel-equivalence result against the D3D9 implementation.

The same module reads 131 at 0xC4FE and records metadata types 4 and 5
starting at 0xF9A. Module 39 queries both at 0x847 and 0x87A. Recording is
suspended for the history interface. Native text-view cursor movement,
the metadata output on a miss and all revision-specific error paths have
not been independently verified. The backlog lives in the VM snapshot.

The read database uses the packed module and the original unsorted T1
ordinal. Advancing a page stages a mark and the next reset commits it.
The desktop harness in tests/replay.py checks an unadvanced page, an
advanced page and a fresh process using the same isolated profile. The
profile format is CrySirror's own. Neither RT.DAT nor numbered native
saves have been round-tripped.

### Host callbacks and additional SYS3 paths

The two-table SYS3087 reader adds an empty third descriptor before
execution. Code, strings and both footer offsets remain body-relative.
The SYS3 surface text path restores the selected background, updates the
layout surface and copies the changed cells into the destination. The
82 suppression flag keeps the update off the target. GDI coverage and
marker restoration still need original frame comparisons.

| Hex | Runtime behavior and scope |
| --- | --- |
| 12, 2D | Surface residency and ACI type 2 masked blending. Type 1 has sample validation only. Its two colors remain unresolved |
| 95–96 | Separate choice wait, polling, cancellation and highlight. Nonempty SYS4 tables tested with prepared entries only |
| D8–DA | Interrupt registration, return and local clock. One local time sample supplies all six fields |
| 106–107, 10A–10F, 2E5 | Key and mouse mapping, pointer warp, wheel consumption, system-key mask and asynchronous F1 capture. Desktop horizontal input coalesces by direction per tick. F10 has no AGERC focus menu |
| 140, 142 | Catalog picker, suffix filtering, paging and disabled menu command state. LABEL mode needs original label records. The disabled commands are observable through diagnostics |
| 144, 14B–14D | Text entry with preedit, accept and cancel under revision-specific limits. The module path binds the name length export on later builds and 17 field services on SYS4415. No external DLL execution |
| 1C2–1C3, 204–205 | Background and output surfaces for layout cells, plus text rasterization into pictures |
| 2F9–2FB, 30C | Controller mapping and queries for normalized host devices. Physical WinMM numbering unverified |

Numbered slots use CrySirror payloads and thumbnails on the isolated
save mount. AE restores the saved callback chain. Slot metadata, played
time, save-depth limits and previously opened resources have separate
tests. A save round trip in an installed game and text input in a real
window remain unverified.

### Text layout and catalog fonts

Slot zero resolves to layout 1 after construction and restart. Defining or
resetting another layout leaves the selector unchanged. Op 80 changes the
selector, including explicitly selecting layout 0. Ops 212 and 213 always
use the literal index. Module 323 in SYS4438 draws at word 0xFF7 through
slot zero and waits at 0xFFC. The first two CP932 cells are F041 and F043.
The catalog worker finds AGE-EXTEND.TTF by name and registers its bytes
with the client font service. Each private-use glyph selects the published
face. Snapshots exclude host handles. A mode-1 shadow and mode-3 circular
outline use the glyph renderer. Joined dash seam correction, noncircular
outlines, mode 2 and original GDI coverage remain unverified or incomplete.

The [row builder](../../crates/crysirror-adv-machines/src/age_text.rs)
splits readings at CP932 unit boundaries and leaves the cursor at the end
of the base row. A test checks separate publication of the first reading
and the remaining readings on SYS4422. The later timing test covers
SYS4472, including a wrap and a mid-reveal snapshot. Exact per-face GDI
metrics, the next-run chain flag in older revisions, proportional wrapping,
vertical writing and ruby placement over the full revision range remain
unverified. Module 323 reaches 196 at 0x12C0 after the first text waits.


### Cyclic animation and finite cells

The [cycle sampler](../../crates/crysirror-adv-machines/src/age_cycle.rs)
keeps a clock for each active channel. Sprite sheet offsets use the crop's
existing width and height. Op 230 clears the five cycles and preserves the
base pose and one-shot channels. Op 239 also moves the source rectangle,
but shares the finite transform clock and participates in 21C waits. Op
264 uses the translation channel with a sawtooth phase, as documented for
AGE 5.02. It has synthetic coverage only.

The combined pose regression exercises translation before scale and
rotation, a subsequent cyclic translation, sampled tint and UVs, reset
and a snapshot in mid-cycle. A second regression checks delay visibility,
final cell commit, detach and forced completion. SYS4438 module 323 at
0x1C0C and 0x1C25 requests two 5400 ms scale cycles followed by a 10000 ms
translation at 0x1C30. Native phase alignment to the first display sample
and interactions between concurrent timed and looping sheet channels
remain unverified.


### Polygon state before vertex creation

In SYS4438 script 323 a fade at word 0x2471 can address a polygon without
a current vertex buffer. The [native record layout](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/superpowers/specs/2026-11-19-polygon-objects-design.md)
distinguishes a handle from a drawable polygon. The adapter keeps its
material and pending fade without scheduling a draw or a blocking wait.
The test arms an invisible polygon, advances 800 ms, adds three vertices
and checks the midpoint alpha, then cancels the fade with duration zero.
The precise retained fields on repeat vertex replacement still need an
independent native comparison.

The [6500-frame input track](../../crates/crysirror-adv-machines/README.md)
passed word 0x2471 in the muted offscreen player. Before 024D the first
failure was word 0x2B21 after 847489 dispatches and 25 text runs.

### Movie masks and strip transitions

The [technical notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md)
describe the packed 32-bit mask multiply in the movie-mask section and
the 4.38D pattern timer under the geometry of pattern reveals. The shared
MPEG decoder works from the catalog member. An indexing pass counts
presented frames at the decoder's constant frame rate, then one cursor
streams frames at the requested rate. This adds startup work. VM state
holds the resource, geometry, mode and elapsed time. It never owns decoded
movie frames. The duration calculation is unverified on variable-rate or
interlaced clips. The 16-bit target path is unverified.

The desktop harness uses a two-second MPEG with white and blue halves
that exchange places after one second. The target changes sides between
frames 15 and 40 of the 800 ms transition. At frame 105 the old range is
gone and the script is waiting at its next line. The original SYS4438
script asks for resource 348 on surface 59 over 800 ms. After implementing
024D, the same play command reached 34 text runs and a wait at frame 6500.
A longer run first stopped at 0x3B7E, opcode 26, after 46 text runs.

For blocking reveals the SYS4 player captures the preceding frame and
publishes whole frames separately from the object surfaces. SYS3 captures
the new picture in slot 1 and writes the front buffer in slot 0. The
third argument to an edge wipe is pixels per step on SYS3 and divisions
on SYS4. Tests check direction, step count, stagger, selector aliases,
skip, invalid dimensions and non-divisible extents. Sub-screen transition
areas and older builds' malformed-input differences remain unverified.

The desktop harness samples an in-progress SYS4 wipe. At frame 32 the
left sample is the new red surface and the right sample is the prior
green frame. At 105 the script has resumed. Replaying the original to
10800 frames with Enter through frame 10740 then reached 63 text runs
and stopped at word 0x4CE4. Opcode 25 was dispatched but rejected SYS4.

### SYS4 blocking transitions

For 21–25 the transition clock and captured endpoints are shared with
SYS3. SYS4 output goes straight to the presenter. The black or white
endpoint uses scratch slot 32. SYS4422 and SYS4433 distinguish a
forced tick from fast-forward at dispatch. In modes 0–3 the last tick
releases slot 32, even when forced. Direct finalization (4399C0 or
43A320) reads only the endpoint. A solid endpoint remains in slot 32,
and a picture endpoint leaves that slot alone. The desktop replay
draws this slot over red after a normal fade and after fast-forward.
The shake uses the countdown
phase and both half-swings described in the same technical notes, with
a separate positive horizontal half-swing in diagonal mode. The timer
waits one extra period at phase zero. Tests cover the 30 ms crossfade,
scratch state, displacement, exposed black border, invalid mode,
and independent click and wheel-down skip settings. The preference
is stored in the host profile. Native INI interchange is unverified.

### Surface, text and saved audio state

S3IC288, 290, 309, 321, 324 and 335 retain ACIF separately from
opaque RGB. In the [early builds](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L5301-L5337)
the rejection of out-of-bounds rectangles depends on the operation.
SYS3309, 3321 and 3324 reject crossing rectangles for 0B and 1E.
The fill behavior for the two SYS3324 revisions still needs a way to
distinguish them. The
[blit tests](../../crates/crysirror-adv-machines/src/age_agf_tests.rs)
check writes under the mask, snapshot restoration, paired clipping and
the order of alpha and level operations in 11, 1F and 34. The desktop
[harness](../../crates/crysirror-adv-machines/tests/replay.py) loads a
generated AGF with bands of alpha 0, 128 and 255, paints its RGB blue,
then blends it onto red using 11. It checks the resulting RGB triplets
(255, 0, 0), (127, 0, 127) and (0, 0, 255) on the presented frame.

On SYS3309, 3321 and 3324 hard breaks and automatic wraps move the
cursor without emitting a history record. SYS3335 redraws the background
before replaying the entire retained text record.

On SYS4433 the history view drops the extra live ruby pixel. From SYS4443
ruby shift mode 2 follows the current top padding during live drawing,
redraw and history display. The [text tests](../../crates/crysirror-adv-machines/src/age_text_tests.rs)
also exercise 1C1 and 303 across a snapshot, checking the different widths
for live and retained rows and the marker position after history display.

The [numbered save tests](../../crates/crysirror-adv-machines/src/age_save_tests.rs)
cover 32 effect channels on S4IC472, S4IC482 and S4IC485. Recorded selectors
0–10 map directly and 11–31 resume on host channels 15–35. This keeps
music and voices separate. Earlier profiles retain ten effect slots.
The tests cover sparse and full saves and reject incompatible channel
layouts. They use private adapter data and do not test native DAT exchange.

### Texture filters, movie service and mixer

The [filter workers](../../crates/crysirror-adv-machines/src/age_filter.rs)
use the arithmetic in the [scaling and clipping notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#scaled-surface-rectangle-copy----opcode-0x32-2026-08-19).
The SYS3 path samples a [quarter-pixel grid](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/engine/Ome.Engine/Sys4/PictureSurfaceOps.Mmx.cs#L155-L200).
SYS4 clips paired rectangles, enlarges with bilinear sampling and shrinks
with area weights. Mixed-axis copies consume scratch slot 32. In the
[transition](../../crates/crysirror-adv-machines/src/age_screen.rs),
period 80 selects the second surface and period 159 ends the effect.
The desktop harness checks pixels on both sides of the switch, including
the output of scaling, grayscale, mosaic and blur, and checks resumption.

[Surface movies](../../crates/crysirror-adv-machines/src/age_movie.rs)
own independent host media handles. The generated two-clip harness checks
delay, speed, duration, service wait, seeking and the lifetime of the
remaining slot. Hardware audio, interlaced duration, unusual frame rates,
mixed mirror flags on original data and snapshots during active playback
are unverified or unsupported. The [mixer](../../crates/crysirror-adv-machines/src/age_music.rs)
uses basis points and the DirectSound-era volume curve. The desktop
harness reads changed music volume and effect enablement in a new process.

On SYS4422 and SYS4433, B4 and B6 index ten SFX resources. B5 and BA
use the effect switch but address thirteen playback channels. With the
DirectSound music route, 11 can restart the last music source. Channel 12
can restart the resident voice after 1BC. A restart keeps the buffer gain
and takes the loop flag from the command. Invalid unsigned play indices
are diagnosed and ignored. Delayed playback (2BF) accepts slots 0–9,
ignores higher positive indices and rejects negative indices. A playing
query (1BE) returns zero above 12 and rejects negative indices. These
boundaries follow the [sound manager analysis](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md#L15597-L15630).
The command and audio-request tests do not verify hardware output.
Native INI exchange, exact low-volume rejection and later XAudio2 gain
laws have not been verified.

The extended [desktop replay](../../crates/crysirror-adv-machines/README.md)
passed the 30 ms crossfade, movie at 0x5D60 and mosaic at 0x629F in
module 323. Before the input and history changes, at 14,100 frames it was waiting for input at word 0x8864
after 877,491 dispatches and 192 text runs. The test was headless with
audio output disabled. Neither branching nor a save round trip was tested
on that route. After the changes to input and history the same track reached
191 text runs and 877,389 dispatches at word 0x8838. This is one
text run behind the earlier capture. The cause of that difference
is unverified.

### Numeric text and layout

The ordinary string reader widens numeric cells (including the sign)
and replaces the decimal point with a full-width question mark.
The diagnostic 1B2 and integer conversion 1C8 retain ASCII.
SYS4438 uses individual JUSTIFYCHAR entries for overhang
(466000 and 457950). 20A resolves slot zero to the selected layout.
25D uses the literal slot. Clearing a page also retires its configured
line images.

### Numbered PCM lists and window state

At 0x42E800 and 0x42E850 the player manages PCM lists independently of
playing a sound. Reset (01D7) grows the list table through the requested
ID or clears it. Append (01D8) reuses an empty entry or returns a packed
list and index on growth. Invalid list IDs return -1. Snapshots retain
these lists. Query 02CE reads the host window mode. 02CF accepts windowed
and fullscreen modes. The callback lookup checks the base directory
before append selectors on 4.46E and later (453290).

### Additional version-specific handlers

* SYS3087 BB–BE switch sound modes and preserve the music selection.
  Reloading drops the ten effect channels before their next preparation.
  The disc path accepts user-provided DiscMusic/TrackNN.wav or .ogg in
  the asset mount. Physical CD and MIDI playback are unverified.
* Older SYS3 1C0 uses a named movie, action 4 to skip, and surface 2
  scaled to screen 0. A native retry dialog is still missing.
* SYS4448 2C9 at 433210 addresses expandable global and local integer and
  string vectors. The tests cover pointer aliasing, range failures and
  snapshot validation. Native numbered vector saves remain unverified.
* SYS4443 2EF–2F2 at 42F530 through 42FB60 intersect winding polygons and
  ellipses by shared integer pixels and test point inclusion. Large ellipse
  quadrants of at least 1024 pixels use wide arithmetic and have not been
  compared to the Windows two-stage flattening path.
* 33F controls weather blending and leaf tint on the X and CMO paths.
  SYS4448 340 changes triangle culling across scene resets and restores.
  Tests exercise the CPU rasterizer. They do not cover CMO loading or GPU
  output on later releases.

### SYS4422 and SYS4433 index handling

The retained texture table has 1000 slots. The separate 216 query may
also read the page snapshot. Queues, stacks and digit styles have ten
entries. For 132–134, 137–139, 13A, 2DA and 23B an index above 10
(unsigned) emits a diagnostic and skips the work. Index 10 would address
an adjacent table and stops with a bounds error. For 64 the inline
count is signed. A nonpositive count leaves the destination untouched.

### Additional controller and screen paths

The older screen controller has tiled reveal (2B), spiral (2F), horizontal,
vertical and diagonal slide (30), local reveal (31) and rotation (38).
Tests cover diagonal entry, edge clipping and the final service tick. For
SYS4433, 2E can finalize the target during fast-forward, including a negative
target that fills the scratch surface black. Normal playback of this mask
and the non-origin lower strip variant of 31 still need verification.

7D formats the VM address of the requested cell and uses the 6E text path.
The value identifies a guest cell and differs from a Windows process pointer.
AF uses the same single-word marker handler as 1A8. FC resets the key jumps
in the active, suspended and preloaded frames. 211 pauses and resumes a
bound movie, with delayed startup kept independent. The original policy
for an empty movie slot is unknown.

SYS4485 has pixel locking and unlocking (262 and 263), and negative alpha
in 20B preserves the destination alpha. 2CF sends the fullscreen request,
updates the setting and schedules CALLBACK_WINDOW.BIN. Native menu reattachment,
focus loss and text refresh during a physical display switch remain untested.
