# Interactive Comic Maker developer reference

[All engines](README.md) · [Adapter](../../crates/crysirror-comicmaker/README.md)

## Inspected players

| Player | Versions of games | Commands | SHA-256 |
| --- | --- | ---: | --- |
| Comic Player 1.41 | 1 | 17 | `608ef8bdea6a731d4a43990d74ecf1e04983abc06a322d8dd54f2e33f0298870` |
| Comic Player 2.02 | 1 and 2 | 17 | `0a0751f56548ffdcddbbbdc56fcca9f266473c63ca9f38b9b06a079e4aee3d44` |
| Comic Maker 3 Runtime 3.10 | 3, `@CommandVersion` 19 | 25 | `90d086bf3c6edad62a8b529f4f3053d969060b89fb8c426b308e7c73900564b1` |
| Comic Maker 3 Runtime 3.12 | 3, `@CommandVersion` 20 | 25 | `dc26eb5fb3d3c8f0cdca4b827f344137f62910a8a39a772d79df2fe582b275c2` |

Scripts are CP932 text with `<Head="…">`, `<Book="…">` and `<Page="…">` blocks. There is no byte code. A place in the program is a book, a page and the index of a line (1 and 2) or a command (3). Names of blocks and commands ignore case, names of variables do not.

## Versions 1 and 2

A line holds a command, parameters between commas, and options like `"/POS:x1,y1,x2,y2"`. [csf.rs](../../crates/crysirror-comicmaker/src/csf.rs) parses it and [second.rs](../../crates/crysirror-comicmaker/src/second.rs) runs it. `/IF` and `/IFS` are conditions, `/WIN` chooses one of six windows, `/TIME` and `/TIMEHIDE` limit a wait for a click.

| Command | Yields | Notes |
| --- | --- | --- |
| `MsgDlg` | while letters appear and for keys | Styles `Cut`, page, line and scroll variants |
| `Graphic` | during an effect | Ten effects, also for a part of the window with `Sect` |
| `SelectDlg` | for a click on a line | |
| `MouseClick` | for a click | Anywhere or only on an area |
| `ClickAble`, `ClickAbleClear` | no | Areas with up to three looks |
| `StrInput` | for the dialog | |
| `WaitTime` | for milliseconds | |
| `Sound` | when it is told to | |
| `Music`, `MusicStop` | no | |
| `FlagCtrl`, `ValueCtrl`, `StringCtrl` | no | Only variables that the head lists |
| `PageJump`, `WindowShow` | no | |
| `System` | for its dialogs | `AllDataSave`, `AllDataLoad`, `ValDataSave`, `ValDataLoad`, `StrDataSave`, `StrDataLoad`, `Call`, `Return`, `MenuCtrl`, `SaveNameSet` |

## Version 3

Lines `Name=value` before `@Command` are its parameters and count for this command only. [third.rs](../../crates/crysirror-comicmaker/src/third.rs) runs it. All commands up to the next wait run in one frame.

| Number | Command | Yields |
| ---: | --- | --- |
| 2–4 | `If`, `Else`, `EndIf` | no |
| 5 | `MessageDraw` | while letters appear, and at `<KEY>`, `<Wn>` and the end of a page |
| 6 | `GraphicDraw` | during an effect |
| 8, 10 | `Music`, `MusicStop` | no |
| 9 | `Sound` | with `Sound.Wait`, or for an earlier one with `Sound.Protect` |
| 11, 12 | `ValueCtrl`, `StringCtrl` | no |
| 13 | `LayerCtrl` | no |
| 15 | `Wait` | for time, a click or a key |
| 16 | `Select` | for a click or time |
| 17–19 | `Move`, `Call`, `Return` | no |
| 20, 21 | `DynamicLayer`, `DynamicLayerClear` | no |
| 23 | `StringInput` | for the dialog |
| 24 | `SaveCtrl` | no. `Open`, `Create`, `Append`, `Close`, `LoadValue`, `SaveValue`, `AutoSave`, `AutoLoad` |
| 25 | `System` | no |
| 1, 7, 14, 22 | `Rem`, `Effect`, `GraphicCtrl`, `WindowShow` | No operation in the original |

The runtime reads some parameters without using them: `GraphicDraw.Area.ViewLeft` and `ViewTop`, `DynamicLayer.Clickable.Button`, and the effect of `<FAST>`, `<NORMAL>` and `<SLOW>` in texts. It calls the pages `_init`, `_timer` and `_reload` of the book `_system`, which a game can replace.

Runtime 3.12 adds `FontSize` and `FontDPI` to the head and to dynamic layers, `_musicvolume` and `_soundvolume` as variables with the volume, and a question before it loads a save with another `BuildID`. A library that sets `_musicvolume` on its own page `_init` belongs to an earlier runtime and keeps its own levels there.

## Files

| Format | Contents |
| --- | --- |
| `ICM95`, `CMINST` | Table of packages for versions 1 and 2 |
| `CM3PKG`, `CM3LIB`, `CM3SAVE` | Packages, library and saves of version 3. Entries may be deflated and combined with 256 bytes of the header |

Every header and entry has a checksum: a rotation by one bit to the left and an exclusive or with each byte as a signed number. For an entry it covers the name, one byte for each of the flags 31, 23, 22 and 20, and the numbers in little-endian order, although the file stores them in big-endian order. [comicmaker.rs](../../crates/crysirror-formats-arc/src/comicmaker.rs) reads and writes them.
