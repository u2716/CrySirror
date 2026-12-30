# ShiinaRio

Mode: `adopt`. This crate runs the SCN scripts of ShiinaRio (椎名里緒) 2.x games from their own archives. It needs no part of the Windows player.

## Launch

Pass the game folder. It holds `RIO.INI` or an older settings file, the `*.war` archives and the program of the game.

```sh
cargo build --profile dev-release -p crysirror-desktop --bin crysirror
./target/dev-release/crysirror play "/path/to/game"
```

A configured client uses adapter `shiinario`, an empty program and this optional config:

| Field | Meaning |
| --- | --- |
| `root` | Game folder in the asset mount |
| `fonts` | Aliases for a gothic and a mincho face that is not installed |
| `encoding` | `sjis`, `gbk`, `big5` or `korean`. The program decides without it. `play --nls` sets it. |

## Archives and keys

[archive](src/archive) reads WARC 1.0 to 1.7. Versions above 1.1 are encrypted with data of each title. The [reader](src/archive/recovery.rs) finds that data in the code of the player's own program and checks it against files of the archives. The crate has no keys of games.

Some titles have one more encryption. Newer programs hold it as a block of x86 code, which [program.rs](src/archive/program.rs) runs on the shared interpreter. The encryptions without a key are found by trial. Other titles need a GARbro `Formats.Json` beside the archives. The error says so when no key fits.

## Host services and limits

[The VM](src/vm) composes one picture in guest memory as the original does. [The adapter](src/adapter.rs) shows it as a retained layer. [bridge.rs](src/bridge.rs) and [devices.rs](src/devices.rs) connect fonts, dialogs, audio, movies, text input, clocks and saves to the shared services. Archives open on a worker, and background loads of the scripts are tasks.

Saves keep the format of the game under `shiinario/` in the save mount, with names in lower case. A save folder of the Windows release can be copied there.

- Opcodes without established behaviour stop the game with their number. See the [native reference](../../docs/native-api/shiinario.md).
- Machine code in scripts runs on the shared x86 interpreter. [pixels.rs](src/vm/pixels.rs) has full-screen routines of two games, found by a hash of their instructions. Other builds of them run on the interpreter and may be slow.
- USB devices of the `HID_*` libraries are never found.
- A missing font is replaced by a face with the cell sizes of MS Gothic or MingLiU.
- Disc checks get a stand-in answer.

| Target | Scope |
| --- | --- |
| macOS | Desktop player and offscreen input replays. Physical sound output needs a separate check. |
| Windows, Linux | Same host services. No platform run recorded here. |
| iOS, Android, browser, Vita, Switch | Unverified. |

## Checks

```sh
cargo test --profile dev-release -p crysirror-shiinario --lib
cargo test --profile dev-release -p crysirror-desktop --test shiinario -- --ignored
SHIINARIO_GAME="/path/to/game" cargo test --profile dev-release -p crysirror-shiinario --lib -- --ignored --nocapture
```

With a game, the checks decode its archives, look for opcodes without a handler, and compare the routines of `pixels.rs` with the x86 code in its scripts.

The last command decodes every file of an installed game and lists the opcodes of its scripts that have no handler.

## Sources

The VM follows OpenShiina 0.6.0 and shiinario_rs, and the archive formats GARbro. All three are under the MIT licence. See [SOURCE.json](SOURCE.json) and [LICENSE-MIT](LICENSE-MIT).
