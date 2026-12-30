# Unity

[Game compatibility](../../wiki/engines/unity.md) · Adapter ID: `unity`

## Which file do I open?

Select the game's `.exe` if the folder also contains Studio or a second
Unity player. Keep the matching `<name>_Data` directory next to it. The
detector distinguishes Mono via `Managed/Assembly-CSharp.dll` and IL2CPP
via `GameAssembly.dll` plus `il2cpp_data/Metadata/global-metadata.dat`.

```sh
./target/release/crysirror play "/path/to/Game.exe" --detect-only
```

[Runtime and binding details at revision 67c322c7](https://github.com/xmoezzz/CrySirror/blob/67c322c727f1f15ef7c484d22c2f35773776f53c/docs/wiki/engines/unity.md)
