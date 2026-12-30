# Tmr-Hiro ADV System

The `tmrhiro` adapter targets the 800 × 600 Win32 line-SRP profile used by
*妹巫女・萌* (2006). Point the player at the installed game directory.

```sh
crysirror play "/path/to/game" --detect-only
crysirror play "/path/to/game"
```

Keep `srp.pac`, `grd.pac`, `vic.pac`, `mus.pac`, `se.pac` and `sse.pac`
together. The matching executable supplies the default names when present.
The launcher reads those fields without running Windows code.

Use the pointer or arrow keys and Enter to select an item. Click, Space or
Enter advances dialogue. In the bottom window, Save and Load (F5 and F9)
open the slot picker. Q-Save writes slot 900 and Q-Load asks before restoring
it. Skip advances through read lines and Auto waits for the voice to finish.
Back (Page Up) opens the last 32 messages. Use Previous, Next or the arrow
keys to browse, Voice replay or Enter to listen and Return or Escape to
resume. Voice repeats the current line and System opens Options.

The full-page reading mode keeps up to 16 lines until the script clears
the page. The nine bottom-window buttons are hidden in this mode.

In the slot picker, Prev and Next or Page Up and Page Down switch between
twenty pages of ten slots.
Enter confirms and Escape cancels. Replacing an existing slot requires a
second confirmation. Regular saves and the in-game Quit confirmation also
write global progress. The Extras pages use recorded CG and script visits.
Escape returns from a CG or follows the page’s cancel label.

On the replay page, select a scene to play it or add it to a list.
Double-clicking a scene also appends it. Each of the ten lists holds up
to 25 scenes. Confirm Quit to save the lists in `save/savedata.201`.
The Options page has three background switches for scripts that bind
alternate images. Enter or a click can skip a movie when input is enabled.

## Known gaps

- The other length-prefixed SRP format, loose file overrides and secondary
  PAC volumes are outside this profile.
- Patterned wipes, text timing, random sequences and panel layout use
  approximations. Movie formats depend on the shared media decoders.
- Regular slots preserve the script stack and static scene. Thumbnails,
  transient screen captures, active animations, replay queues, complete
  window state, persisted volume changes and generic host snapshots
  are outside the regular slot implementation.
  Interchange with the original Windows player remains unverified.

See the [adapter contract and opcode map](../../../crates/crysirror-tmrhiro/README.md).
