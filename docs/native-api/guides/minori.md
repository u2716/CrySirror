# minori

[Game compatibility](../../wiki/engines/minori.md) · Adapter ID: `minori`

## Known gaps

- **Ef presentation.** **Location** [VM](../../../crates/crysirror-minori/src/vm.rs), [host adapter](../../../crates/crysirror-minori/src/lib.rs) and [presentation](../../../crates/crysirror-minori/src/presentation.rs).
- **Native saves.** **Location** [globals](../../../crates/crysirror-minori/src/globals.rs) and [adapter](../../../crates/crysirror-minori/src/lib.rs).
- **Eden runtime.** **Location** [profiles](../../../crates/crysirror-formats-arc/src/minori/profiles.rs), [factory](../../../crates/crysirror-minori/src/lib.rs).
- **Paz verification.** **Location** [shared PAZ reader](../../../crates/crysirror-formats-arc/src/minori.rs) and [detection](../../../crates/crysirror-launch/src/detect/minori.rs).
