# Yuka System

[Game compatibility](../../wiki/engines/yuka.md) · Adapter ID `yuka`

Open the installed directory containing `data01.ykc` and its companion
volumes. Keep the original file names. Mouse and keyboard input use the
logical screen size from the game's configuration.

```sh
crysirror play "/path/to/game" --detect-only
crysirror play "/path/to/game"
```

## Known gaps

The [adapter](../../../crates/crysirror-yuka/README.md) handles every command
the three executables register. Commands that none of these games use follow
the original program's code and have had less testing against it.

- Original save files are not imported, and generic snapshots are unsupported.
- There is no disc audio; the `CD*` commands answer as an empty drive.
- The games' MS Gothic and MS Mincho faces are replaced by the host's font.
  Half-width characters are fitted to the original cells.
- Titles after 2012 and other script revisions are unverified, as is playback
  on Windows, Linux, mobile, web, Vita and Switch.
