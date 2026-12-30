# ExHibit

[Game compatibility](../../wiki/engines/exhibit.md) · Adapter ID: `exhibit`

## How can I identify the build?

Open the folder containing `ExHIBIT.ini` and keep its script and resident
files beside it. Detection distinguishes the v1 path and the later
`resident.dll` path. When a script is rejected, record the detected ABI,
title revision and operation instead of assuming all ExHibit releases share it.

## What was actually tested?

The December 2 report records native operation tests and parser counts from
Famisupi v1 and Midori 2011. That report did not run those games. The table above links to the earlier playback reports.

## Known gaps

- **Rld.** The [ABI inventory](../../../crates/crysirror-exhibit/NATIVE_ABI.md) records original dispatch separately from implemented operand forms and static script usage. The v1 interpreter has 44 sample opcode IDs with no handler and additional unsupported forms in its handled IDs.
- **Resources.** The shared [voice bank](../../../crates/crysirror-resource/src/exhibit_voice.rs) indexes a single companion volume. The [loose voice decoder](../../../crates/crysirror-resource/src/exhibit_pcm.rs) produces stereo WAV from admitted PCM and IMA pages.
