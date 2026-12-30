# KaGuYa

Mode: **adopt**. The workspace adapter interprets native SCR records, resolves
table references and owns script state. The player mounts the LINK volumes.
CrySirror owns image decoding, scene composition, input, text and audio.
No original executable or plugin is loaded into the player.

## Native boundaries

- Adv05 loads LIN2 `start.scr` at 0x40D6D0. The interpreter at 0x40D8F0
  dispatches length-prefixed records from byte 16. Branch offsets refer to
  the record stream. The 61 dispatch slots include an error handler and two
  shared return-zero slots (22 and 23 at 0x410380). The variable accessors
  at 0x40DE90 and 0x40DEF0 separate global slots 0–399 from frame slots
  400–599. File and text references use the companion tables.
- Start.exe dispatches SCR 5.1 opcodes 1–28 at 0x4C75C0. Opcode 0
  takes the error path. Opcode 28 returns zero at 0x4E4120. Branch addresses include
  the 16-byte header. File IDs and layer groups come from SCR-PARAMS 05.7. Dialogue (0x4CF740) and choices
  (0x4CFCE0) index separate pools in SCR-MESSAGE 4.0. A choice writes a
  zero-based index to register 0. Scene indices refer to the script's
  appended LAYER section, outside the instruction stream.

Script reads, image metadata, filters and storage operations use worker jobs.
The VM polls the owning job before consuming the next command. Detached layer
captures require a presenter tick, including in headless mode.

## Adv05

The adapter handles the commands at slots 1–60. Planes retain their original
image coordinates through partial clearing, copying and clipping. Commands
45–47 hold two independent snapshots. The twelve reveals, fades, blur and
alpha operations use shared image workers and renderer layers.

Command 55 uses full filenames for independent script and CG records.
Command 56 reads a preview bank or stages a full slot. Its final restore
copies the two names and 400 global values without reverting the gallery.
Player slots live under the save mount in `kaguya/*.slot`. They have their
own format and cannot be exchanged with native Windows saves. Gallery
records and persistent SCR variables live in `kaguya/profile.json`.

Command 60 binds script variables to the item system. Its page layouts,
item transformations, event flags and scoring depend on the read-only data
tables in the recognized Adv05 executable. Builds with other layouts need
their own table readers. The adapter never executes the game binary.

## SCR 5.1

The SCR-PARAMS 05.7 path starts at the new-game script. It supports local,
cross-script and follow returns, message and choice groups, voice references,
AN00 sequences, scene motion, animation waits, movie playback and audio
channels. Animations use a 60 Hz clock. The A key toggles automatic dialogue
advance. The player uses portable menus for the program commands at 0x4D1D70.

The message bar uses the installed AP-2 frame, command sprites and hit masks
from `vrm.arc` when available. A text button row covers missing skins.
Use A for auto advance, Ctrl for held skip, right-click to hide or restore
the message window, and Up or Page Up to review dialogue. The voice button
replays the displayed entry. The affinity panel follows register 40 and
displays registers 43–48. Title, affinity and slot selection use portable menus.

SCR 5.1 has eight player slots and a separate quick slot under
`kaguya/scr51/` in save storage. They store dialogue checkpoints, return stacks,
registers, scene references and history. Loading restarts animations and
music. Native Windows save exchange is unsupported.

The original map, character selection, ending presentation and custom cursors
use approximate visuals and interaction. Blur and multi-layer alpha blending
may differ from the original pixel arithmetic. SCR scene timing and resource
variants outside the identified layouts need separate verification.
