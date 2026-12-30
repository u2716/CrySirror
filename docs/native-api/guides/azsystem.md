# AZ System

[Game compatibility](../../wiki/engines/azsystem.md) · Adapter ID `azsystem`

Open the installed directory that holds `system.arc`, `scenario.arc` and the
game's own program. The program is read for the key of the scripts.

```sh
crysirror play "/path/to/game" --detect-only
crysirror play "/path/to/game"
```

The original menu opens at the upper edge of the window. F1 shows the version,
F2 saves, F3 loads, F4 changes to the full screen, F5 skips, F7 opens the
backlog, F8 plays by itself and F9 opens the settings.

## Known gaps

The adapter handles every
record of the program.

- Other AZ System games are recognised and refused: their screens are part of
  their own programs.
- The game's Japanese system face is replaced by the host's font, fitted to
  the original cells. The settings have no choice of font.
- The settings leave out the MMX switch and the window position.
- Other platforms than macOS are unverified.
