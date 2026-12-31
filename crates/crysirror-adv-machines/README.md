# Native ADV script adapters

Mode `adopt`. The three factories use separate instruction formats and share
client storage, a bounded script worker, CrySirror layer commands, input edges,
host audio preparation and VM snapshots. The launcher reads data files only.

```sh
cargo build --profile dev-release --locked -p crysirror-desktop --bin crysirror
target/dev-release/crysirror play "/path/to/game"
```

Left click, Enter or Space advances the message. Use Up and Down followed by
Enter for a PJADV choice, or click its row. For several loose ADVScript2 files,
pass the intended script file to `play`. There is no inferred scene order based
on the title, game executable or alphabetical sorting.

## Pajamas

`pajamas` reads PJADV SF0001 from loose files and GAMEDAT volumes. The launcher
looks for `scenario.dat` in a package and accepts `textdata.dat` or
`textdata.bin`, and `filename.dat` or `filename.bin`. Loose tables take
precedence. The filename table uses 32-byte fields. Playback includes branching,
choices, messages, simple picture placement and audio preparation. The adapter
also accepts the dlscenario/dltextdata/dlfilename table set. It uses a shared
message window and an 800 × 600 default canvas. The launcher selects
1280 × 720 for a packed PJGraphicDef directory with 5752-byte entries. Normal and background entries
in graphic.def map symbolic layer names to source files, atlas regions,
coordinates and initial opacity. Simple reveals, parallel motion and opacity
tracks, button groups with ANM2 hover states, message rectangles, film
playback, mixer controls and a subset of script preferences are implemented.
Scroll groups support rail and thumb registration, buttons, dragging, clipping and
variable writes. Registered speaker graphics, log selection, paging and voice replay are available. Continuous log composition, arbitrary BNM animation and extended
transition programs remain incomplete. A recognized archive does not establish the script version.

[Instruction details](../../docs/native-api/pajamas.md)

## NekoSDK

`nekosdk` follows ADVScript2 node IDs, starting with the first physical node.
It recognizes binary .bin and .txt entries in loose directories and NEKOPACK4A
volumes. The packed layout associates each volume with its stem. In cfg/init.ini
the adapter prefers a present EntryPointScriptFilename, then FirstFlow.
For older packs with a message window and no FirstFlow it accepts a unique
episode 00 scene ending in _000_000.txt. The 2007 player also has a compiled
outer controller. The adapter checks its initial pair of script calls against
the player before chaining them. These entries may go straight to the story.
The compiled 2007 title is reachable on the ending return path.
The player handles nested script calls, flag arithmetic, conditional flow,
dialogue, scene images, sprite motion,
mask reveals, per-layer shake filtering, pivoted transforms, the 2007 sand
emitter, rain, foreground glow, slash frames, feedback blur and queued voice cues. Other particle controllers and older text macro dialects remain incomplete.

[Node details](../../docs/native-api/nekosdk.md)

## ArcGameEngine

`arcgameengine` reads S3IC/S4IC base catalogs and SYS3/SYS4 scripts. Catalog
launches read the declared screen dimensions and start at resource zero. A
standalone module cannot resolve other script IDs. It supports numeric and
string operations, module calls, local integer references, text layouts,
hotspot callbacks, AGF surfaces, SYS3 rectangle fills, flips and full-screen fades, animated wait markers,
font lookup, retained image handles, timed callbacks, prepared effects and
voice channels. The catalog accepts append volumes and packed resource IDs.
Integer and string profile values use the client save mount. Polygon strips
and fans, surface movies and channel 11 music use host services. SYS4 can
draw a selected range into an image, animate groups around a shared pivot,
load text and binary X meshes, render rain and snow, and draw static CMO
meshes with embedded vertex colours and catalog textures on SYS4482 and
SYS4485. The CMO reader rejects skeletons and skinning. It samples the top
DDS level. Exact native lighting and transparency order are unverified. Retained
range effects sample live imagery. Blur kernels are approximations. The
player keeps read flags and message preferences in the isolated save mount
and stores the separate scrollback index in VM snapshots. Full scene
scheduling, weather, native saves and version-specific audio behavior remain incomplete.

[Instruction details](../../docs/native-api/arcgameengine.md)

## State and testing

Snapshots contain script positions, call frames, variables, text, menu and
input state. Original save formats and resumption at a specific audio sample
are unsupported. Unknown instructions report their script and execution
position. Limits include 64 MiB per script/table, 64 nested script callers,
256 local returns, and 12 PJADV choices (254 on the later player).

```sh
cargo test --profile dev-release --locked -p crysirror-adv-machines --features crysirror-image/clip --lib
python3 crates/crysirror-adv-machines/tests/replay.py target/dev-release/crysirror target/adv-replay
```

The desktop harness requires Pillow. With `--movie` it also uses local ffmpeg
to generate a silent test pattern and checks playback and return to the script.
It writes synthetic binary scripts, a
small EP image, WAV test intervals and ALF catalogs under the output directory.
It checks pre-input and post-input captures and VM diagnostics without a window
or audio device. Retail game compatibility is tracked separately in the Wiki.

## Dispatch audit

Run the inventory from the workspace root with Python 3.11 or later. The
first command only needs the source tree. The second also checks the
[AGE opcode catalog](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/vm-map/opcodes.toml)
and local SF0001 archives. Pass the matching [revision notes](https://github.com/OpenMaid/OpenMaidEngine/blob/2a4beb8fcab6d0c879a76ba82b5b619f21cfb6e0/docs/engine-re.md)
with --age-notes to include additional unused registrations.
The optional x86 comparison scan requires
`pefile` and `capstone`. It reads the named files without executing them.

```sh
python3 crates/crysirror-adv-machines/tests/inventory.py --list-missing
python3 crates/crysirror-adv-machines/tests/inventory.py --list-missing \
  --age-reference /path/to/opcodes.toml --age-notes /path/to/engine-re.md \
  --pajamas /path/to/archive.dat \
  --player /path/to/aneimo.exe /path/to/tsadv.exe /path/to/LYRSADV.exe \
  --neko-2007 /path/to/メイドと魔術師.exe --neko-2017 /path/to/er_lucifer.exe
```

Add `--require-dispatch` to the second command to return a nonzero status
when a reference ID has no dispatch or an AGE operand count differs. Supply
all local reference files to reproduce the scope below. The inventory counts
numeric Rust match arms, including conditional arms.
It cannot establish that a branch has full behavior. It excludes the
separate NekoSDK flow interpreter from the scene count. Comparison constants
are leads for further analysis and can include unrelated operands.

### Coverage snapshot

| Reference set | IDs | Dispatch matches | Missing dispatch |
| --- | ---: | ---: | ---: |
| PJADV SF0001 script words across three samples | 308 | 308 | 0 |
| PJADV additional comparison candidates absent from those scripts | 242 | 239 | 3 |
| NekoSDK 2007 scene registrations | 63 | 63 | 0 |
| NekoSDK 2017 scene registrations | 114 | 114 | 0 |
| NekoSDK 2017 flow factory | 17 | 17 | 0 |
| AGE multi-revision catalog | 558 | 531 | 27 |
| AGE additional rows in 4.72, 4.82J and 4.85Q comparisons | 16 | 6 | 10 |
| AGE combined unique IDs | 574 | 537 | 37 |

With the two NekoSDK players supplied, the inventory decodes the scene
constructor stores and checks the slot IDs against both observed tables.
Each row includes the store address and the first two virtual function
addresses. Only the later build has the corresponding class names in RTTI.
A different constructor layout is rejected. The earlier build's second
address is a common method, not an independent second translator.
The separate 2017 flow factory has 17 assigned IDs. Flow and scene
commands with the same number can invoke unrelated operations.

The PJADV script scan includes unreachable code and may include data. The
executable scan follows immediate comparisons and simple subtract chains.
It can miss jump tables. The union has 550 candidate values. Two additional
Rust dispatch values lie outside that union. The two NekoSDK scene lists
overlap. Their counts include separate registrations of a shared translator.
The AGE comparison checks operand counts for all 531 matches. There were no
arity differences against this revision. Unknown and conditional semantics,
version differences and unsupported variants require separate checks.

The pinned AGE catalog supplies 24 script observations across 21 script
revisions. The inventory prints each profile separately. SYS3288 bg2 has
195 of 195 IDs matched and SYS4438 arterial has 303 of 303. Across all
observations 502 of 502 IDs match. The other 56 catalog entries still count
towards the objective, with 29 dispatch matches and 27 gaps. These are
published script observations, not 24 local runs or complete native tables.

The 550 PJADV candidates include 547 dispatch matches. The three player
comparison sets match 216 of 219 (2004), 386 of 387 (2011) and 530 of 531
(2019). Their scenario sets match 134, 186 and 244 words respectively.
The three unmatched comparison values are a weather sentinel and two
reserved button targets. They remain in the raw scan to preserve comparability. The three external
launch requests among matched values do not execute host processes.
Three 2019 words reach the original default PC advance. Three indexed unary
forms reach an error in the native helper. Neither case establishes a working
script service. AGE 0x2E has only a fast-forward path on SYS4433.
NekoSDK flow 40 reaches an external scene that remains unavailable.

Compare the two sets with the same local archives and executables. The NekoSDK optional installed
tests take paths in NEKO_PLAYER_2007 and NEKO_PLAYER_2017. NEKO_FLOW_2017
points to the 2017 selection chart next to the original FirstFlow and
MainFlow1 scripts. NEKO_INIT_2017 points to the matching cfg/init.ini.
These tests read static tables without executing either Windows binary.

A shared match counts once in each applicable column even if a particular
operand still fails. For example, scene 71 handles slash types 0–4, while flow
41 covers the device-absent path. The 2007 scene column does not audit
its separate flow interpreter. PJADV now consumes the second operand of
80030E02. This removed a stray 41 from the scenario inventory.

~~~sh
cargo test --profile dev-release --locked -p crysirror-adv-machines --features crysirror-image/clip --lib -- --include-ignored
python3 crates/crysirror-adv-machines/tests/replay.py target/dev-release/crysirror target/adv-replay --movie
python3 crates/crysirror-adv-machines/tests/neko_mask.py target/dev-release/crysirror target/adv-replay
python3 -B crates/crysirror-adv-machines/tests/neko_title.py target/dev-release/crysirror "$(mktemp -d target/title-qa.XXXXXXXX)"
~~~

### Local playback checks

To verify the 4.15D retail disc without executing any game scripts, set
`AGE_ZERO_ROOT` to the directory containing sys4ini.bin and DATA*.ALF.
The Rust test checks all three script indexes in every SYS4415 module
in the base catalog. The optional Python harness then plays the installed
game offline with isolated data, checks the actual DAT and STH, and compares
the dialogue before and after restarting the desktop player.

~~~sh
export AGE_ZERO_ROOT="$HOME/Downloads/game-arcgameengine-Senmegami-ZERO"
cargo test --profile dev-release --locked -p crysirror-adv-machines --features crysirror-image/clip --lib zero_retail_script_boundaries -- --ignored
python3 -B crates/crysirror-adv-machines/tests/age_zero.py target/dev-release/crysirror "$AGE_ZERO_ROOT"
~~~

The 2007 sand and subtitle check uses the installed project with no
input. At frame 1200 the previous renderer drew black rectangles on the
moving sprites. At frame 2250 it obscured the landscape with a black
plate. The masked renderer keeps the desert visible during both scenes.
The script positions are 169 and 201 respectively. Animation phases can
vary with asynchronous image preparation.

The earlier dev-release desktop player ran eight routes across seven installations
(47,220 frames) using separate data directories, headless rendering and
muted audio. All eight ended with the same script positions and dialogue
counts as the previous adapter baseline. Seven final captures matched
pixel for pixel. In the 2007 NekoSDK opening, frame 10,500 is partway
through a selector 2 wipe (593/1024 in this run). This now masks the
composed scene including the solid background, changing that capture.
No original Windows render was available for a pixel comparison.
Lilycle reached the same dialogue after 19,745 dispatches versus 18,737
in the baseline. On one earlier run the SYS3288 main opening reached
the baseline frame one tick later. Frame-identical timing is unverified.
The separate 41,600-frame NekoSDK run also reached the second script.
Intermediate observations in the table come from separate runs.

The contact and gesture tests, client size profile check, scrolling
color blends, NekoSDK scene 9 selectors 0–55, PJADV child attachment,
independent fading, graphic release and retained wait-mark blits, vector targets,
movie playlist, seek position and PCM echo, fade and loop checks use
synthetic data in `tests/replay.py`. They exercise the desktop play
entry without real touch hardware, an OS window or an audio device.
None of these runs establishes a full playthrough or original save compatibility. No retail assets belong in the
test tree.

| Local edition | Observed progression | First remaining boundary |
| --- | --- | --- |
| Aneimo (2004) | Title at frame 1250, new game at 1255, first line by 4500, 11 lines by 5040 | Later choices, save and reload unverified |
| Trouble Spiral (2011) | Title at frame 1600 after 31,979 dispatches. A separate run clicks (115,525) at frame 1590, reaches the first line by frame 3200, then presses Enter every 50 frames from 3205 through 9355. It passes the transition at byte 0xD5DC and reaches 62 lines by frame 9500 | Waiting at byte 0xDB24. Later choices and saves unverified |
| Lilycle Rainbow Stage (2019) | Creates a 1016 × 582 THUM file in isolated storage. The 1280 × 720 title is visible at frame 3000. Clicking Start Game at (285,617) reaches the first line and an input wait at byte 0x155DC by frame 4600. The background now replaces the title. The two window images have bounds (105,566,1098,114) and (32,515,1211,203). The two external glyph escapes no longer appear in the text. The animated wait mark uses additive blending. | The compiled buttons now draw above the window. Exact text metrics, later choices and save compatibility still need comparison |
| Maid to Majutsushi (2007) | 200 nodes in 10500 frames without input. A separate 41600-frame run advances through the compiled episode change, transition 55 and the `liner` motion. It reaches 169 dialogue runs after 1126 nodes | Waiting at node 152 of the second script. Branches, title return and save reload are unverified |
| Eden's Ritter (2017) | Six prologue lines by frame 880 from FirstFlow | Further branching and save/load unverified |
| Ikusa Megami 2 (SYS3288) | Main and side openings, 1300 frames each, modules 2352 and 530 | No dialogue reached |
| Ikusa Megami Zero (4.15D, SYS4415) | New Game passes CHANGECHAPTER and enters SC0000 at frame 2300. The first line waits for input at word 3783 by frame 3550. Enter advances to the second line, right click opens MENU, and Save writes slot 0. Loading it from the title in a new process reaches word 3836. Enter advances to word 4469. Both frames match uninterrupted play pixel for pixel. | CrySirror DAT only. Later routes and combat unverified |
| Soukoku no Arterial (SYS4438) | Logo in 21255, title with mesh effects in 21257 by frame 2400. A separate Game Start click enters module 323 and reaches the first visible line and input wait at word 0xFFF by frame 4800. Advancing passes movie mask 024D, strip wipe 26 and crossfade 25. The longer track passes 0236 and 36, then reaches 191 text runs in 14,100 frames | Waiting for input in module 323 at word 0x8838. Branching and native saves unverified |

Example reproduction from the repository root using a local install and
a fresh QA directory on each run.

```sh
qa=$(mktemp -d)
python3 - "$qa/title.json" <<'TRACK'
import json, sys
track = [dict(frame=1255, pointer=[375, 331], pressed=["mouse_left"])]
track.extend(dict(frame=n, pressed=["enter"]) for n in range(4505, 4950, 35))
with open(sys.argv[1], "w") as f:
    json.dump(track, f)
TRACK
CRYSIRROR_OFFSCREEN_PACING_MS=1 target/dev-release/crysirror play "$HOME/Downloads/game-pajamas-Aneimo" \
  --headless --no-audio --data-dir "$qa/data" --frames 5040 --input-track "$qa/title.json"
```
Reproduce the 2007 ADVScript2 episode handoff and animation sequence.

```sh
qa=$(mktemp -d)
python3 - "$qa/input.json" <<'TRACK'
import json, sys
with open(sys.argv[1], "w") as f:
    json.dump([dict(frame=i, pressed=["enter"]) for i in range(10300,37500,50)],f)
TRACK
CRYSIRROR_OFFSCREEN_PACING_MS=1 target/dev-release/crysirror play "$HOME/Downloads/game-nekosdk-Maid-to-Majutsushi" \
  --headless --no-audio --data-dir "$qa/data" --frames 41600 --input-track "$qa/input.json"
```

Reproduce the SYS4438 title handoff. The pointer enters the button before
the press. The hold spans several render ticks so the hotspot poll observes it.
The longer run includes the overlapping surface movies and mosaic transition.

```sh
qa=$(mktemp -d)
python3 - "$qa/start.json" <<'TRACK'
import json, sys
track = [dict(frame=i, pointer=[910, 320],
              pressed=["mouse_left"] if 2315 <= i < 2325 else [])
         for i in range(2300, 2360)]
track.extend(dict(frame=i, pressed=["enter"]) for i in range(4800, 14000, 60))
with open(sys.argv[1], "w") as f:
    json.dump(track, f)
TRACK
CRYSIRROR_OFFSCREEN_PACING_MS=1 target/dev-release/crysirror play "$HOME/Downloads/game-arcgameengine-Soukoku-no-Arterial" \
  --headless --no-audio --data-dir "$qa/data" --frames 14100 --input-track "$qa/start.json"
```
