# Director Score and Lingo

The adapter reads RIFX/MV93 or XFIR/39VM using imap, mmap and VWCF or DRCF.
PJ93, PJ95, PJ00 and PJ01 headers can locate a movie or APPL directory.
Resource offsets are validated against the container bounds. CAS* maps cast
slots to CASt chunks. KEY* links BITD, PICT, STXT, CLUT, OLED and sound payloads. Lctx or LctX
identifies Lnam and compiled Lscr chunks. The cast information script ID
maps a context slot to its member even when Lscr uses a different index.

| Score layout | Control bytes | Sprite bytes | Data |
| --- | ---: | ---: | --- |
| 4 | 40 | 20 | Direct frame deltas, script indices |
| 7 | 48 | 24 | Direct deltas and cast library/member pairs |
| 11 | 144 | 24 | Frame directory and behavior spans |
| 13 | 288 | 48 | Larger channel records and behavior spans |

The picture reader handles QuickDraw v2 clip rectangles, foreground and
background RGB, Line, PaintRect, BitsRect and PackBitsRect. Unsupported
opcodes fail during preparation. A PICT cast entry and a BITD entry
can share a frame.

VWSC deltas persist across frames. A zero-sized sprite may still own active
behaviors. On a span boundary the VM ends departing behaviors, creates
entering instances and runs beginSprite and prepareFrame. An explicit exitFrame
handler takes priority over the unnamed handler. On classic movies, release
over a different interactive sprite routes mouseUp to the release target.
The frame script handles unclaimed events before movie handlers.

| Operation | Implemented path |
| --- | --- |
| 01–03 | Return, push zero |
| 04–09 | Signed integer multiply, add, subtract, divide, modulo and negate |
| 0A–0B, 15–16 | Concatenation, space join, contains, starts |
| 0C–14 | Comparisons and Boolean operators |
| 17–18, 1E–1F, 21 | Text chunk, hilite, list and property-list construction, swap |
| 41–45 | Integer, argument lists with and without return, string/integer literal, symbol |
| 46, 58 | Variable reference and named FileIO calls on named, argument and local receivers |
| 48–49, 4E–4F | Read and write named global slots |
| 4B–4C, 51–52 | Parameter and local access, versioned slot offsets |
| 53–55 | Forward branch, repeat back edge, conditional branch |
| 56–57, 66 | Local and named calls, built-in property calls |
| 59–5B | Assign, insert, append and delete variable or text chunks |
| 5C–5D | Selected sprite geometry, visibility, puppet, editability and field properties. 5C bank 7 reads lastClick, pauseState and timer |
| 5F, 61–62 | currentSpriteNum, sprite and field object properties |
| AE, EF | Signed wide integers |
| 64–65 | Stack peek and drop |

Above 3F the high two bits select one, two or four operand bytes.
AE and EF are raw opcodes. Other values denote normalized forms.
D4 uses six-byte literal records, D5+ uses eight and D8.5+ addresses them
by index. Offset scaling for assignment and deletion varies by opcode.
Branch distances are relative to the opcode. Each invocation owns its argument,
local and operand slots. Nested calls share an instruction budget.
Long startMovie and frame enterFrame handlers may yield at bytecode
boundaries, including inside ordinary nested calls. The call stack and
pending function results survive snapshots. Repeated clock reads can yield
earlier so timer loops see the next host tick. Sprite events, dynamic source
and message sends still require bounded synchronous handlers.
Score scripts with an unnamed handler run on exitFrame. The VM dispatches
prepareMovie, startMovie, enterFrame, idle, exitFrame, mouseDown, mouseUp,
mouseUpOutside and keyDown. Clock units are host milliseconds converted to
60 Hz ticks. Ordinary playback uses the movie rate or a Score tempo.
D4 and D5 use tempo 128 for input waits and 196–255 for delays of
256 minus the unsigned tempo byte in seconds. D6 and later store a
16-bit cue at offset 4 of the tempo channel. Code 246 sets the frame
rate from that cue, 247 delays for that many seconds and 248 waits
for a click. A wait does not replace the inherited rate. Sound and
video cue waits remain unsupported.

The movieName property reads the virtual asset leaf. The virtual pathName is `Movie:`. FileIO supports mNew in write mode,
mWriteString with Mac Roman encoding and mDispose. objectP checks live
stream handles. The FileIO Xtra write subset also accepts createFile,
openFile in write mode, writeString and closeFile. A client may hold eight streams of up to 64 KiB each.
Only leaf filenames are accepted and writes go to the host save service.

In D5, member and cast can reference named and numbered cast slots.
Palette duplication records the source of the copied CLUT in snapshot state.
For Windows D5 standalone movies with allocated destination child slots,
saveMovie repoints the destination CASt and CLUT entries, updates the resource
links and writes a separate movie via the host save service. Object activation
and arbitrary cast edits are outside this subset.

D4 imports compiled movie scripts from a sibling SHARED.DIR, remapping
Lnam symbols and script IDs. The snapshot identity includes the library.
The UnitTest XObject exposes mIsRealDirector and mScreenshot. The latter
queues a host frame capture for atomic PNG output under the save mount.
Date and time use the host civil clock. Native Xtras are never executed.

D5 linked movie members use a separate Score, stage and playhead.
Sprite castNum assignment can select a linked movie. One active child
receives stage-relative pointer events and can use go movie to replace
itself with a sibling DIR or DXR. Parent and child exchange scalar globals
by name. An active child can hold another child. The adapter allows four
levels below the root, with one movie channel per timeline. An ancestor
link or a fifth level raises an error. A missing external movie stops
playback with the required filename.

Stage composition transforms the child layers into the movie sprite's
rectangle at each level. Mouse coordinates follow the inverse transform.
Score sound channels use a separate pair of PCM voices per level. Linked
video IDs are allocated within the host's 1024-ID space. Replacing a child
removes its decoders and stops its voices, including those of descendants.
Snapshots retain the active movie chain, per-Score state, PCM frame offsets
and video clock positions. Host handles are reacquired after content checks.
The first restored presentation does not advance the parent scripts.

Built-ins cover frame, marker, go, pause, continue, halt, quit, put, clickOn,
mouseH, mouseV, mouseDown, mouseUp, ticks, timer, startTimer, integer, abs,
length, string, puppetTempo, puppetSprite, play and play done. Returning
from play in a frame script resumes on the next frame. Idle resumes on the
current frame. sendSprite and sendAllSprites dispatch through attached
behaviors. An unhandled event falls back to the movie. lastClick measures
elapsed ticks from a pointer press. The Director command nothing is an
explicit empty statement. Unknown commands still fail.

Lists and property lists share reference identity. sort supports homogeneous
integer, text or symbol keys and keeps property values with their keys.
findPosNear returns a one-based position. numToChar and comparison use
single-byte Mac or Windows ordering inferred from the container endianness.
The character weights and equivalence classes come from the published
[D6 character probes](https://github.com/scummvm/director-tests/tree/6b08cb811d3f0777a0d53791b66c34c30c9d3a04).
The platform choice is a heuristic for movies moved between systems.
Other locales and multibyte text have not been validated.

Script-assigned fields and bitmap cast members share channels with the Score.
rect, point, sprite, member, rollOver, constrainH and constrainV use Director
coordinates. updateStage commits the current hit geometry for subsequent
queries within the same handler. The host displays retained layers on its next
presentation. The explicit-channel and topmost-hit queries differ for hidden
and cleared channels. Score takeover after puppetSprite and constraint updates
differ between classic, D6 and D7-style players.

Field styles support additive changes and plain resets for character, word,
item and line spans. hilite, selStart, selEnd and selection share zero-based
selection endpoints. Retained glyphs use the host project font, with bold,
italic, underline, shadow and line selection backgrounds. Font names remain
script-visible. Original Macintosh faces, box scrolling and the full set of
typographic styles are not reproduced.

A restricted do evaluator implements declared globals, named
movie handlers, case, repeat with, next/exit repeat, return, set, put and
word edits on dynamically created fields. It cannot invoke host commands. Diagnostic output keeps the last 64 put messages.
The VM bounds execution, nesting and stored strings. Unsupported dispatched
operations fail with the movie frame and script context. Chunk, list, property,
factory, object and Xtra dispatch and full input propagation remain incomplete.

Reference material: [Director test movies](https://github.com/scummvm/director-tests/tree/6b08cb811d3f0777a0d53791b66c34c30c9d3a04),
[DirPlayer opcode identifiers](https://github.com/igorlira/dirplayer-rs/blob/68376fbb4494a6bbad4c70081ecdcb99814a74c9/vm-rust/src/director/lingo/opcode.rs),
[ScummVM Director record and dispatch research](https://github.com/scummvm/scummvm/tree/700835d0629418ee8a6755eaef3d5877ada995dc/engines/director).
