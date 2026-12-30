# Yuuki!Novel developer reference

[All engines](README.md) · [Adapter](../../crates/crysirror-yuuki/README.md)

## Input and dispatch

The Windows [R.9.3 sample](https://www.vector.co.jp/soft/win95/game/se207014.html) uses revision 7. The author's [SPARTOI 0703s](https://www.freem.ne.jp/win/game/670) uses revision 8. The [R.9.7 player](https://www.freem.ne.jp/win/game/20946) checks for revision 9 at 0x48CC17. The dispatch addresses below identify the inspected players. Detection does not depend on an executable name or checksum.

| WorkFile | Native dispatcher VA | Named commands | Reference binary SHA-256 |
| --- | --- | ---: | --- |
| 7 | 0x47E24C | 22 | `a101f5168af57611a8d482cc3473c3c1ba69722655f51f4dc4b821d65ff6ecbc` |
| 8 | 0x487EB8 | 23 | `c8480cbaf5e9e43eed495ef32c1e74a8bd122bb89ff130207b50f35ddca5b286` |
| 9 | 0x486C48 | 27 | `b15d29834690d6df96950d7a6c70198029dd1a3c3ab22980515004851273b812` |

[work.rs](../../crates/crysirror-yuuki/src/work.rs) reads the Pascal signature, little-endian revision at byte 33 and revision-dependent table layouts. Node scripts contain CP932 lines. [script.rs](../../crates/crysirror-yuuki/src/script.rs) translates case-insensitive dot commands and quoted arguments to owned operations. Unknown commands fail with node and line context. There is no separate numbered syscall table in these dispatchers.

[player.rs](../../crates/crysirror-yuuki/src/player.rs) counts operations within a named node and UTF-8 byte offsets within a decoded text operation. Commands mutate VM state without a script stack result. An unresolved character size suspends the current operation. Execution yields on waits, picture changes, user input or budget exhaustion. A trailing semicolon suppresses line advance. An at sign in dialogue waits for confirmation. The host measures and wraps the text.

The player tables at 0x487D34 and 0x490CC8 accept effect names or indices 0 through 9 in the order DEFAULT, NONE, BLIND, SHUTTER, BLEND, PUZZLE, R-SUTTER, CAMERA, WIND and CROSSLINE. Background defaults use header bytes 2401, 2362 and 2366 for name, variant and duration. Character defaults use 2434, 2467 and 2471. All three players initialize the text rectangle to (26, 26, 590, 460).

## Early project import

The R.9.3 editor imports earlier charts through 0x4A0F38 and 0x4A1318. The reader preserves their input bytes and uses R.9.3 script semantics for imported charts. Native command counts above refer only to the inspected players. Earlier player dispatchers have not been independently verified.

| Input | Fixed bytes before tables | Following records |
| --- | ---: | --- |
| Alpha 1 `.ynw` | 8 | Editor coordinates followed directly by nodes. No WorkFile signature or revision. |
| WorkFile 1 | 1586 | Nodes. The editor supplies title, font, speed and effect defaults. |
| WorkFile 2 | 2401 | Nodes. Project settings include a numeric background effect. |
| WorkFile 3 | 2401 | Local counters, then nodes. |
| WorkFile 4 | 2481 | Local counters, then nodes. Background and character effects have independent names. |
| WorkFile 5 | 2481 | Four-byte table word, counters with sharing flags, then nodes. |
| WorkFile 6 | 2482 | Same record layout as 5 after an additional header byte. |
| WorkFile 7 | 2483 | Same record layout as 5 after another header byte. |
| WorkFile 8 | 2484 | Same record layout as 5 with link numbering in the header. |
| WorkFile 9 | 2484 | Counter table, window table and nodes. |

0x44A8F0 initializes defaults before 0x44AD50 reads the available header fields. The editor converts the v2/v3 background index at offset 2358 with the table at 0x4A6EC4. Its order is DEFAULT, BLIND, SHUTTER, BLEND, PUZZLE, NONE, R-SUTTER, CAMERA, WIND and CROSSLINE. The adapter rejects a recursive project DEFAULT. The legacy ordinal mapping applies only to the project setting.

0x44A818 reads a count followed by each CP932 counter name and signed initial, minimum and maximum values. 0x44A758 adds the table word and the sharing byte. All imports use the node reader at 0x44A360 with eight links per node. R.9.3 falls back to the first stored node at 0x479600 if the start name does not resolve. The [import harness](../../crates/crysirror-yuuki/tests/early_replay.py) constructs each early format independently.

## Command contracts

| Command | Profile | Operands and effect | CrySirror boundary and gaps |
| --- | --- | --- | --- |
| .NextPage, .Wait | 7–9 | Clear text or wait for the supplied milliseconds | Page state and host clock |
| .GraphLoad, .GraphFill | 7–9 | Asset path or RGB bytes and optional opacity (default 100%). Optional effect name or index, variant and duration | Background and solid layers. NONE cuts and BLEND fades. BLIND, CAMERA, CROSSLINE, PUZZLE, R-SUTTER, SHUTTER and WIND approximate their patterns with shared effects. An `@filename` effect selects a [custom mask](#custom-masks). |
| .CharSet, .CharDelete, .CharClear | 7–9 | Key, path, TOP/MIDDLE/BOTTOM and LEFT/CENTER/RIGHT for set. Key for delete. Clear removes all. | Intrinsic image bounds, keyed sprite layers, project transition. Page reset follows 0x47D014 and 0x486BC0. |
| .MidiPlay, .MidiStop, .MidiFadeout | 7–9 | MIDI path, immediate stop or fade duration in milliseconds | Looping music channel 0. Instrument sound depends on the host sound bank. |
| .SoundPlay, .SoundStop | 7–9 | File or stop | One-shot effects channel 1 |
| .CounterSet, .CounterPlus | 7–9 | Counter name and signed value | Assign or add, clamp to declared range. Shared values go to atomic client storage. |
| .CounterRndSet, .CounterRndPlus | 7–9 | Name and two inclusive bounds | Seeded draw, then set or add. The seed survives snapshots. |
| .FontType, .FontSize, .FontColor, .FontDefault | 7–9 | GOTHIC or MINCHO, size, RGB bytes or project defaults | Font library aliases and text runs. Exact Windows metrics unverified. |
| .CDPlay, .CDStop | 7 | Disc track number or stop | No disc source. Play reports an error. Stop targets reserved channel 3. |
| .BGMPlay, .BGMStop, .BGMFadeOut | 8–9 | File and optional fade-in, immediate stop or fade-out duration | Looping music channel 2 |
| .WindowSet, .WindowHide | 9 | Select an exact window name or clear the reading panel | 0x4878CD and 0x487A61. Change the reading bounds and begin a new page with the character transition. |
| .LinkWindowSet, .LinkWindowDefault | 9 | Select the window for manual links or restore default bounds | 0x487B61 and 0x487C0B. Automatic links stay independent. |

## Revision 9 windows and packaging

0x44C9F4 reads the window table between counters and nodes. A four-byte table word precedes the count. Each record has four length-prefixed CP932 strings (name, image, vertical and horizontal anchors) and four signed coordinates (left, top, right, bottom). 0x44C974 uses the last matching definition. 0x48B874 preserves slots 14 and 15 when clearing characters. 0x489004 lays out enabled links at left + 8, starting at top with a step of 140% of text height rounded down. The adapter uses the font size as a height estimate. The original GDI metrics are unverified. Byte 2483 selects plain, decimal or alphabetic captions in revisions 8 and 9.

The R.9.7 package loader at 0x4718D8 reads a Pascal `PackageFile2` marker, a signed 16-bit count and 264-byte records. Each record has a 256-byte Pascal path field, a relative offset from the end of the index and a byte length. The inspected executable has a 52,059-byte `autorun.yne` without a plain WorkFile header. Its script does not boot. The [desktop replay](../../crates/crysirror-yuuki/tests/windows_replay.py) exercises the raw-entry path with synthetic data.

[Link resolution](../../crates/crysirror-yuuki/src/state.rs) uses project-defined node names. An enabled gated slot requires its counter to reach the signed threshold. Mode 0 offers eligible links in ascending slot order. Mode 1 selects the highest eligible slot. Mode 2 ends reading. See revision 7 at 0x47FB0C and 0x480194. A missing target fails at dispatch. Empty choice sets are errors. Named command counts describe the three inspected dispatchers only. They do not establish operand parity or end-to-end coverage.

## Custom masks

| WorkFile | Effect 255 | Lookup under `trans/` | Pixel path |
| --- | --- | --- | --- |
| 7 | 0x480C44 | 0x481054 → 0x46F980 | 0x480FE4 → 0x46EF14 |
| 8 | 0x48A966 | 0x48AAF6 → 0x4732D8 | 0x48AC60 → 0x4765F8 → 0x4720F8 → 0x472820 (default) |
| 9 | 0x489C56 | 0x489E07 → 0x473798 → 0x473390 | 0x489F85 → 0x4768F0 → 0x4721B8 → 0x4728D8 (default) |

The effect argument holds `@` followed by up to 255 CP932 filename bytes. Lookup tries the exact relative name before replacing the extension with PNG and then BMP. [The shared layer clock](../../crates/crysirror-scene/src/layer.rs) computes whole percent first, then truncates `percent × (256 + feather) / 100` to obtain the phase. Revision 8 releases the script when the whole percentage exceeds 100. At 100 the destination is already visible.

[The wipe kernel](../../crates/crysirror-shaders/wgsl/wipe.wgsl) gives the old image weight 255 for mask bytes at or above the phase and zero below the ramp. Within the ramp its weight is `floor((mask + feather − phase) × 256 / feather)`. The incoming weight is 256 minus that value. Revision 7 uses each channel's own mask byte and truncates each weighted contribution before adding. Revisions 8 and 9 take the blue mask byte and truncates after adding. At 0x4729C8 and 0x472CC5 the revision 8 player alternates even and odd scanlines. CrySirror retains the previous field time and reconstructs that field without a second mask buffer. At completion it replaces both fields. The [desktop replay](../../crates/crysirror-yuuki/tests/mask_replay.py) uses synthetic WorkFiles because the two playable reference scripts do not exercise this effect.
