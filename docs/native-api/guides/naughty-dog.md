# Naughty Dog / Uncharted

[Game compatibility](../../wiki/engines/naughty-dog.md) · Adapter ID: `naughty-dog`

## Which installation do I open?

Pass the folder containing `PS3_GAME`, not a single PSARC. The detector checks
for `pakNN.psarc` and `pakNN.txt` in `PS3_GAME/USRDIR/build/main`: `pak19`
(Uncharted), `pak22` (Uncharted 2) or `pak23` (Uncharted 3). `--level NAME`
opens a manifest level in the viewer.

```sh
./target/release/crysirror play "/path/to/disc" --detect-only
./target/release/crysirror play "/path/to/disc" --data-dir "/path/to/test-saves"
```

[Level and rendering details at revision 67c322c7](https://github.com/xmoezzz/CrySirror/blob/67c322c727f1f15ef7c484d22c2f35773776f53c/docs/wiki/engines/naughty-dog.md)
