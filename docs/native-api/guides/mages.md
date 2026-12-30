# MAGES.

[Game compatibility](../../wiki/engines/mages.md) · Adapter ID: `mages`

The MAGES. (5pb.) adapter runs SC3 scripts. It descends from [KID](../../wiki/engines/kid.md)'s engine. The early PC releases
of *Chaos;Head* and *Steins;Gate* use [N2System](../../wiki/engines/n2system.md) instead.

## Memories Off 6 ~T-Wave~ (PC)

The game folder needs `SCRIPT`, `BG`, `CHARA`, `MASK`, `SYSTEM`, `BGM` and `SE`.
`VOICE` and `MOVIE` are optional. Each can be a `.CPK` archive or a `.cls` list
next to a folder of loose files. Detection compares SC3 string counts in
sampled chapters for the inline edition. For the multilingual PC version,
point the player at the folder containing `script.cpk` and the other CPKs.
The adapter matches 196 script IDs, sentinel filenames and paired MES
headers. It selects the first available bank from `mes00`, `mes01` and
`mes02`. This edition has a different title menu, a two-byte MES glyph
encoding and separate HCA sound banks. Its title currently offers New Game.
Use Enter to confirm and an arrow key to focus an option at a choice.
The movie CPK can supply an ordinary USM stream with MPEG-2 video and
ADX audio. Playback starts the separate audio channel at the first
published frame. Real-time synchronization remains unverified.

## Memories Off Sousou – Not always true – (Steam)

Partial support. Point `crysirror play` at the MPK directory. This profile
starts at `_startup.scx`, pairs SC3 scripts with external messages and
selects Simplified Chinese, Traditional Chinese or Japanese in that order
according to the installed banks. Press Enter at the title prompt and
again for New Game. Use arrows to focus a choice and Enter to select it.

`01 1E` manages two Choco transcripts, messages and stamps, scroll offsets
and animation waits. Actor meshes can switch eye and mouth overlays.
System-data step 40 captures the shared save block. Steps 45 and 46 set
flags, and the Steam interpreter advances past 41 and 47 without writing a
result. PadAct and PadActEx use the host rumble service.

Known gaps include title actions beyond New Game, original save compatibility,
read-history ranges, exact chat styles, speaker mapping and transitions. The delay interpretation
of `00 50` and chapter cleanup of `10 2C 0A` are inferred from script usage.
Keep `movie.cls` and the `movie/webm/` directory beside the MPKs.

## Save files

Sousou keeps its adapter state under `mages/sousou/`.
The inline T-Wave edition uses `mages/SYSTEM.DAT` under the client save root.
The multilingual edition keeps adapter data in `mages/twave-mes/`. A failed mount
preserves the existing file and blocks subsequent writes until a successful
mount. Quick saves retain empty slots. CrySirror stores thumbnail drawing
commands in `mages/pictures.bin` and matches each picture by slot and date.
A damaged thumbnail file does not prevent loading a readable slot.

## T-Wave limitations

The multilingual profile supports the New Game path. Additional title
actions, the complete menu set, later routes and interchange with the
reissue's save files are unverified. The script can configure cut-in slots
but the composite effect is missing.

Character motion (`10 0D`) supports table and direct records, blocking and
single-step execution and duration queries. The multilingual edition uses
40 words per character, the inline edition 20. The pose lookup (`10 16`)
uses the paired indices of the multilingual PC edition.

Known gaps include drawing character waves (`10 30` stores the parameters), effects
on backgrounds (`10 36`), cut-ins (`10 2A`), two music tracks at once (`00 3A`),
system voices and sounds of the interface, and the slider for a television's picture size.
The T-Wave motor ranges and the extended vibration arguments are unverified. The pictures of saves and the options are
kept in files of their own, and framework snapshots are refused. Movies play as far as the
shared media path knows their format.

With voice sync enabled, text waits for the matching dialogue decoder and
follows playback. Music streams from the compressed entry. The shared
ADX decoder preserves predictor history at loop points. The player treats
`00 40` as a wait for a pending music stop fade. The original game's
condition remains unverified.

The separate sound commands `00 39`, `00 3C`, `00 3E`, `00 3F`
and `01 0B` lack verified wait or reset behavior. The VM reports them once
and consumes their operands.

Some instructions have no known meaning; they are logged once and passed over. One that is
not in the list of the game stops it with its script and place. The
[adapter guide](../../../crates/crysirror-mages/README.md) lists all instructions with
their state, what is unconfirmed, and how to make a report on an owned copy.
