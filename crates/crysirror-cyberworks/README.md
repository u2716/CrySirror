# Cyberworks

Mode `adopt` under ADR 0102. The `cyberworks` adapter interprets the Win32
M-command profiles identified in [SOURCE.json](SOURCE.json). Addresses in
the 2005 modules refer to the older executable. The player uses CrySirror storage,
workers, layers, image filters, UI, playback and input. The adapter owns
the cursor, call frames, variable banks, page history and native timing.

## Launch

From the workspace root, run the player against a directory with a
readable scenario volume.

```sh
cargo build --profile dev-release -p crysirror-desktop --bin crysirror
target/dev-release/crysirror play "$GAME" --headless --frames 6000
```

The detector checks the shared `cyberworks/dat` directory for a typed
`a0` member numbered zero and validates its record boundaries. Generic
archive filenames alone are insufficient. A distinctive command signature
selects the 2005 ABI for the whole project. Detection follows up to three
initial direct scene transfers when the startup script is shared. Shared instructions alone keep
the 2018 ABI. The default canvases are 800 × 600 and 1280 × 720 respectively.
The Arc00 project block takes precedence when available.

| Source | Use |
| --- | --- |
| Arc00.dat | Canvas, text bounds, font size and variable banks |
| Arc01.dat and Arc04.dat | Scenarios, layers, UI, paths and timelines |
| Arc02.dat and Arc05.dat | Supported pictures and c0 animation tables |
| Arc03.dat and Arc06.dat | Supported audio members and external h0/i0 file names |
| Arc07.dat and Arc08.dat | Looping y0 movies for layers of the 2018 ABI |
| media/op.wmv | 2018 fallback for movie zero |

Data volumes may have contiguous parts with suffixes A through Z. A gap
leaves higher numbered parts unavailable. Older installations can pair
Arc00 with Arc02, Arc01 with Arc03 and Arc04 with Arc05. Additional layouts
use `data.01` through `data.08`, the
`dSch.dat` family, or extended `Arc07.dat` and `Arc09.dat` indices.
The detector requires a validated typed startup script. It checks the entire media
directory for a consistent type and the first members for a decodable
sound or picture. Ambiguous roles are unavailable. A single-letter
`a` record does not establish compatibility with the 2018 script VM.

The shared reader supports 18–23 byte rows in eight-digit directories,
and 17-byte rows or five-field UTF-8 CSV in four-digit directories.
Protected members need no per-title settings:

- Native pictures: the delimiters and the order of the header fields are
  recovered from the pictures of the volume. Every parsed header must agree.
  Rows run from the top if the program imports Direct3D or the volume holds
  PNG pictures, and from the bottom otherwise.
- Sounds: the cipher text is located in the game program with the constant
  start of an Ogg Vorbis stream. A packed program hides it.
- Dialogue and slot captions of the 2018 ABI: each string is XORed with its
  length. Several scenes decide whether a title uses this form. Codes outside
  CP932 are shown as a geta mark.
- Layer movies: single bytes after the first 2048 are changed with a fixed
  sequence. The third bank of an f0 table selects these files by their order.

The four-digit directories use the same readers, checked with synthetic
volumes only. Members that match no layout stay unavailable.

The 2018 player logs unsupported one-shot k0 effects and records their
file IDs in `skipped_effects`. Missing volumes, invalid cues and other
media failures are reported at the requesting instruction. Games that require
unavailable volume profiles can stop before reaching the title.

A directory of ordinary numbered `.a0` files can start at scene zero.
The detector checks every scene against the selected grammar. The `script_paths` mapping
preserves each numeric ID, name and extension. In a detected archive the
map only includes entries with type `a0`, so a jump cannot open an unrelated
resource as a script. User projects without a mapping retain decimal DAT paths.

A project can supply the same catalog through `Config`. Use a mounted
`scripts` directory with decimal `<id>.dat` names. File IDs in `layers`,
`panels`, `curves` and `timelines` are ordered by the corresponding native
index. The `gallery` value identifies one x0 table. The l0 table supplies
the drawing orders used by M#47. The v0 records supply `callback_args` in
archive order. The optional `pictures` and `audio` directories
contain `<id>.png` and `<id>.dat` members, respectively.
The `music_paths` and `movies` arrays map h0 and i0 indices independently.
The `layer_movies` array holds the asset path of each y0 movie.
Missing files retain their index. An invalid or unreadable path reserves an
empty slot and fails only when requested. Mixed volumes use `media_ids` for each
picture, voice, effect and music bank, and `sprites` for c0 tables.
The `message_layout` array gives x, y, width, height and font size. Supply
`variable_banks` for local declarations and `grids` for static integer
tables when those title-specific settings are known.

## Native boundary

The M# dispatch is documented in [script.rs](src/script.rs) and
[profile2005.rs](src/profile2005.rs). The `N` and `A` tags carry signed little-endian
integers and addresses. The separate M$ dispatch takes a layer number and
selector. Scenario calls retain a return cursor and local variables.
Worker tasks read bounded records, tables and image metadata. The owner
publishes the results after completion. Explicit waits cover input, scene
motions, media and page timing. M#70 keeps a completed dialogue page
visible until forward input or automatic advancement. M#50 uses its own
branch targets for each input.

The save mount holds 50 portable manual slots. In the 2005 profile, quick
save and load use the first entry in the ordinary slot list. The 2018
profile has a separate 50-slot quick-save ring. Both profiles use the
`cyberworks-v1-` prefix.
For a 2005 project with declared variable banks, normal window close and
M#71 flush the retained variables, channel gains and read history to the
save mount before stopping. The next launch still begins at scene zero.
The Windows original DAT layout is separate and cannot be imported here.

Unsupported commands report their scenario, record number and command ID.
The 2018 profile accepts ordinary f0 frames. M#103 and M#104 pause and
resume supported layer animations. M#139 reads plain expressions. M#155
prepares the parameter block for the 2018 callback, whose native handlers
are empty. M#170 asks for confirmation before requesting the fixed shop
URL through the host. It cannot execute arbitrary programs.
After deciphering, the 2018 text reader accepts UTF-8 and falls back to
strict CP932.

The 2005 interpreter reads CP932 through the end of an S record. It displays
readings beside their base text. Layer selectors 0 and 1 consume two and five
operands including the selector. The f0 frame numbers first address ordinary
images and then c0 animations. The older m0 format uses seven words per cel
and draws them in stored order. Static button and timeline images require
ordinary frames. Some menu, animation and transition details use portable
approximations. The mixer exposes the six
adapter channels.

## Tests

```sh
cargo test --release -p crysirror-cyberworks
python3 crates/crysirror-cyberworks/tests/player.py target/dev-release/crysirror
python3 -B crates/crysirror-cyberworks/tests/player_2005.py target/dev-release/crysirror
python3 -B crates/crysirror-cyberworks/tests/legacy_player.py target/dev-release/crysirror
python3 -B crates/crysirror-cyberworks/tests/legacy_media.py target/dev-release/crysirror
python3 -B crates/crysirror-cyberworks/tests/loose_player.py target/dev-release/crysirror
CYBERWORKS_2005_GAME="$GAME_2005" cargo test --release -p crysirror-cyberworks --lib installed_2005 -- --ignored
CYBERWORKS_GAME="$GAME" cargo test --release -p crysirror-cyberworks --test scenarios -- --ignored
```

The Python tests build temporary synthetic volumes, an audio impulse and an
explicit project. The main suite uses FFmpeg to create a silent movie. The
optional tests read existing Chou no Yume and Grand Guignol no Yoru
installations and check table layouts without playing the story.
