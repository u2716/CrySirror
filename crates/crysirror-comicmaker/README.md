# Interactive Comic Maker

Mode: `adopt`. This crate runs games of Interactive Comic Maker (コミックメーカー) 1, 2 and 3 for Windows from their own packages. It needs no part of the Windows players.

## Launch

Pass the game folder.

```sh
cargo build --profile dev-release -p crysirror-desktop --bin crysirror
./target/dev-release/crysirror play "/path/to/game"
```

| Version | Package | Script |
| --- | --- | --- |
| 1 and 2 | `.cpf`, or the `.ci` installer | `Comic.csf` |
| 3 | `.cp3`, a program with a package behind it, or a `.cf3` script by itself | `comic.cf3` |

A configured client uses adapter `comicmaker`, an empty program and this config:

| Field | Meaning |
| --- | --- |
| `file` | Name of the package. Saves of versions 1 and 2 are named after it. |
| `script` | Path of the script below one of the roots |
| `roots` | Folders in the order files are looked for |
| `third` | The script is one of version 3 |

## The library of version 3

The menu bar, the save pages and the marks for a key are a script with pictures in `comicrt3.cml`, which the runtime installs. CrySirror reads it from the game folder. If only the installer `cm3rt*.exe` is there, it reads the library out of its cabinet. Without either the game starts after a message, but without these menus. The library is not part of CrySirror. It can be copied into the game folder.

## Structure

[The commands](../../docs/native-api/comicmaker.md) are listed in the native reference. [second.rs](src/second.rs) runs versions 1 and 2, [third.rs](src/third.rs) version 3 with the layers of [stage.rs](src/stage.rs). Both use one [desk](src/desk.rs) of files, fonts, sounds, variables, dialogs and saves. Each scene goes to the engine as retained layers. Pictures are decoded on workers. The archive formats are in `crysirror-formats-arc` and the MAG decoder in `crysirror-image`.

Saves have the format of the original. Version 3 keeps its settings in `c_save00.svi`.

## Differences

- Letters of the proportional MS fonts have approximate widths when those fonts are not installed.
- Pictures that need a Susie plug-in are read when CrySirror has a decoder. The others give the message of the original.
- The help entry of versions 1 and 2 reports a missing file, since `.hlp` files are not shown.
- `MenuCtrl` with `Setup` in versions 1 and 2 is written to the log and has no effect.
- Version 3 draws a letter each time its window can draw again. CrySirror draws one in 16 ms.
- A text of version 3 that waited for a key in a save appears again from the start of its page.
- Packages of the Windows 3.1 release (1.26) have not been examined.
