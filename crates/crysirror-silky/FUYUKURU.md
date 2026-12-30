# Fuyukuru 1.01

Mode `adopt`. Use `play` with the reviewed Japanese-fix executable or the matched official 1.01 release. They are identification data only. The explicit update replaces the script archive. The VM starts in START, registers LIBLARY, then executes MAIN.

## Detecting an installation

Pass the selected executable to `crysirror play` and choose a separate
`--data-dir` for test runs. The Japanese repair can use the reviewed 1.01
root script or replace a recognized 1.00 root with the reviewed 1.01
`官方修正补丁备份/image/script.arc`. The official 1.01 executable requires
the 1.01 root. Never merge script archives. Unknown executable or script
digests, unsupported `update.arc` or `upd_jp.arc` contents and missing
required mounts are errors. All seven archives, including the movie archive,
are required for this profile. The Kimaten movie archive remains optional.

## Contract

- Primary-label secondary indices remain checked by the MES decoder. The VM registers only executed 1B declarations. LIB 8 suspends at SYS 29/20 with the previous line and speaker. The host returns an enabled 1-based slot. LIB and the caller own variable 18 and all subsequent transfers.
- SYS 29/13 stages body, face, translation, plane or removal, then joins with operation 2. Planes are static AKB layers. SYS 29/1007 uses the common little-endian VO header and millisecond deadlines. Payload 0 targets the message portrait. Payload 1 includes a stage plane and percentage before the three member fields. Do not interpret these as E-mote banks.
- For a timed replacement in an occupied plane, keep the old stage intact and blend one opaque Scene snapshot of the target stage at the join's byte opacity. This preserves unchanged pixels, including partially covered hair edges. Shake applies to both endpoints. Snow and message UI stay outside the snapshot. Transform-only moves, standalone entrances and exits use the direct layers. The snapshot is presentation-only and is discarded on completion or skip.
- SYS 23/0 opens a blocking movie, 3 waits for its outcome, 2 closes it. 23/1 runs a looping background concurrently with messages. The script supplies its fallback still and chooses the disabled route. Group 112 joins the two canvas tasks before the next service. Unknown operations are errors.
- The native choice wait, subsequent input and movie results are part of the save contract. Save authority is the per-title CrySirror data directory. No native FLAG file is imported or overwritten.

This is a bounded scenario profile. It does not support arbitrary scripts or claim full-game completion.

## Restore and coverage

The v3 save bank accepts v1 and v2 saves. Route receipts record movie decisions, selection history, the wait kind, module, label, seed and timed cue positions. Replay starts at START. An exact state digest and a resource check precede publishing the new wait. The reader first verifies a v1 receipt under the former voice latch convention. Read-skip frontiers diverge after the first answer. A checked input prefix is sufficient here because no free-form VM mutation or generic PC jump is needed. Long-running or non-deterministic routes may need versioned VM snapshots later.

The three decision sites lead to four input histories. The two early exits converge on FK004C. Both final answers reach FK035. The lower answer at the third choice calls FK028A before resuming FK028. The snow pool is a deterministic presentation model with a ten-minute cycle. Background media and music restart on restore. Exact native particle randomness, composite pixels, device latency and original save exchange remain outside this contract.

SYS 29/14 performs a rolling chapter save at a cleared presenter (including FK019 label 304). At the reviewed choice the same rolling bank captures the actual LIB wait. Slots 101 through 200 are independent of the seven manual slots and quick slot. The Load screen toggles between them. Loading an entry resumes its suspended service once, without rotating the bank on restore. No original thumbnail or save is written.

For a timed voice event the elapsed time is in milliseconds. The saved voice
position is a source-frame index passed to the audio service when the voice
is still active. An ended voice stays silent on restore. Kimaten restores
its event cursor and replays the line from the beginning.

## Background patches and save UI

SYS 29/12 operation 1 patches the current photograph. The zero-mode copy at
0x48b523–0x48b554 skips exact RGB (0,255,0) in the overlay, including holes
inside its coded rectangle. Compose before zoom, offset, shake and transitions.
The AKB decoder and other usages retain their original pixels.

At dialogue and selection waits the first four MESSAGE_P controls are save,
load, quick save (F5) and quick load (F9). Desktop forwards these keys without
attempting a generic live snapshot for this game. SAVELOAD.AREA provides the
row and tab hit regions. Create uses the first free manual slot. Selecting
an occupied manual row in Save requires confirmation. Quick save replaces
only the quick slot. The title Load menu also exposes the rolling bank.

The v3 bank atomically stores the same checked receipts and optional local
date, caption and 128 × 72 scene previews for manual and quick saves. The
host captures the layer prefix below the menu and downsizes it asynchronously.
No thumbnail is needed to replay a receipt. On first use v2 then v1 can seed
an absent v3 bank. The older files remain unchanged. Each bank belongs to
the selected data directory. This is a wait checkpoint, not frame-by-frame
movie seeking or conversion of the original game's saves.

## History and later scenarios

START configures 497 history rows. Publish the current nonempty dialogue once
at the message wait, including rapid and automatic turns. A selection prompt
is not another read. The Log presents the newest three rows, supports checked
voice replay on a separate lane, and jumps via a verified receipt. The
session keeps chronological reads across title changes and same-route loads.
Incompatible branch rows are pruned. A cold dialogue restore publishes one
row, a cold choice restore none. The detached verifier never populates the
Log. Kimaten shares the line payload while retaining its own rewind budget.

The reviewed 44-module set includes START, MAIN, LIBLARY and 41 FK members.
FK005 uses two independent difference slots. Nonempty slots in display
order identify the published PE catalogue variant. Mode 1 uses source alpha.
The permanent bank records 520 CG keys and the menu, music and scene banks
at 3001, 3051 and 3101. Merge monotonically before MAIN clears volatile bytes.
Store progress and deeper read frontiers in a separate per-profile file on
save, chapter, choice, title and in-game exit. Loading an older receipt cannot
downgrade unlocks. Gallery counters are exposed, playback is still pending.

With movies enabled FK035 joins three VSD plays. The alternate path has
still cards and the timed 29/990 horizontal staff presentation. A title
return alone is insufficient evidence of completion. The final music
bit 3073 and the last CG variants distinguish the full path in the reviewed
runs. No original executable code, saves or assets ship with the adapter.

## Installation checks

For the optional installation checks, set `FUYUKURU_INSTALL` to the reviewed
Japanese installation with its replacement archive. `FUYUKURU_SCRIPTS`
points to the extracted effective script set and `FUYUKURU_VO` to its
matching event tracks. Keep these fixtures and generated saves outside
the repository. Run the installed route checks with all three inputs set.

```sh
cargo test --locked --release -p crysirror-silky --lib scenario::routes::installed_ -- --ignored --test-threads=1
```

The tests cover both first answers with movies disabled, completed and
skipped. They also check all four choice histories, the nested return on
`122`, progression through `FK035` and the staff sequence with movies
disabled on `121`. They supply movie results to the VM. Device playback
needs a separate check.
