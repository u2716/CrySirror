# rUGP

Mode: `adopt`. This crate runs games of the relic Unified Game Platform (rUGP) from their own archives. It needs no part of the Windows player running.

## Launch

Pass the game folder.

```sh
cargo build --profile dev-release -p crysirror-desktop --bin crysirror
./target/dev-release/crysirror play "/path/to/game"
```

| Generation | Archive | Checked with |
| --- | --- | --- |
| 1 | `.rio` | 君がいた季節 ～Primary～ (1999) |
| 2 | `.rio` with a `.rio.Op` folder | 君が望む永遠 (2001) |
| 3 | `.rio.ici` index with `.rio`, `.rio.002` and further parts | シュヴァルツェスマーケン 殉教者たち (2016) |

A configured client uses adapter `rugp`, an empty program and this config:

| Field | Meaning |
| --- | --- |
| `file` | The archive `.rio`, or the index `.rio.ici`, below the asset root |

Two things of a game are not in its archive and have to stay in the folder:

- Generation 1 plays its music from the disc. The tracks are read from `CD/track02.flac` onwards.
- Sounds in the archive need tables that are read out of the programs beside it. Without them the game runs silent.

## Structure

[The commands and messages](../../docs/native-api/rugp.md) are listed in the native reference. [world.rs](src/world.rs) reads the archive as one tree of objects and [model.rs](src/model.rs) knows their classes. [machine.rs](src/machine.rs) runs generations 1 and 2 with the boxes of [stage.rs](src/stage.rs), and [later](src/later) runs generation 3, whose figures stand in a room with a camera.

Each screen goes to the engine as retained layers with shared filters and projected quads. Pictures, sounds, films, smoke and snow are computed on workers. The archive and sound formats are in `crysirror-formats-arc`, the picture formats in `crysirror-image`, fonts and layer lists in `crysirror-runtime`.

## Keys of generation 3

| Input | Effect |
| --- | --- |
| Click, Enter, Space | go on |
| Ctrl | read fast |
| Right button, Escape | menu |
| Wheel up, Page Up, F4 | texts that were read. A click on a line plays its voice |
| Q, F7 | quick save |

## Differences

- Saves have their own format under `rugp`. Those of the original hold the memory of its objects and are not read.
- Letters use the installed MS Gothic or a replacement. The prepared letters in the archive of generation 3 are not used.
- Scripts that open a web page write the address to the log.
- Other programs of the platform have classes and versions that were not seen here. An object with an unknown version stops the game or its picture with an error. An unknown message stops a game of generation 1 or 2 with its name. In generation 3 it is reported and skipped.
- Messages and meshes that no script of these three games uses follow the code of the programs and have only synthetic tests. The [native reference](../../docs/native-api/rugp.md) names the values without a visible effect.

| Target | Scope |
| --- | --- |
| macOS | Desktop player and offscreen input replays. Sound output needs a check by ear. |
| Windows, Linux | Same host services. No platform run recorded here. |
| iOS, Android, browser, Vita, Switch | Unverified. |

## Checks

```sh
cargo test --profile dev-release -p crysirror-rugp --lib
cargo run --profile dev-release -p crysirror-rugp --example survey -- "/path/to/game.rio" ""
```

The second command reads every object of an archive and names those that it does not understand.

## Sources

The archive tree and the first picture formats follow GARbro under the MIT licence. See [SOURCE.json](SOURCE.json) and [LICENSE-MIT](LICENSE-MIT).
