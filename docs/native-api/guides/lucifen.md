# Lucifen

[Game compatibility](../../wiki/engines/lucifen.md) · Adapter ID `lucifen`

Open the installed directory that holds `SCRIPT.LPK` and the game's own
program. The program's file name is part of the archive keys: keep the
original name, and keep the program beside its archives.

```sh
crysirror play "/path/to/game" --detect-only
crysirror play "/path/to/game"
```

## Known gaps

The adapter answers every
native function of both programs. Functions neither game calls follow the
original program's code and have had less testing against it.

- Decoder plug-ins (`.SLL`) stop with an error; neither game ships one.
- Game pads reach scripts only as the keys the host maps them to.
- The display mode cannot be changed by scripts; the host scales the window.
- The games' Japanese system faces are replaced by the host's font, fitted to
  the original cells.
- The music and expression pages of SHUFFLE! Essence+ need more finished
  routes than were played and are untested.
- The property sheet has no game pad page.
- Only these two titles were run. Other Navel games and other platforms than
  macOS are unverified.
