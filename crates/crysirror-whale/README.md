# Whale

Mode `adopt`. The adapter interprets the scenario scripts of a Whale game in
Rust. No game program or plugin runs. `script.dat` and `arcN.dat` are read by
`crysirror-formats-arc`, and so are the pictures and the films in `mv`.

Workers read files, decode pictures and load the save folder. A command that
needs something which is not there yet is made again in the next frame, so
everything is loaded before state changes. Every visible picture is a texture
of its own and the GPU composes them. The host owns fonts, sound, dialogs and
the window.

## Builds

`player.rs` looks at the commands of the scripts to tell three builds apart.

| Build | How its commands differ |
| --- | --- |
| Dotted | Names such as `sp.xy`; results come first |
| Plain | Names such as `sp_xy`; results come last |
| Late | Movements have one more argument: how long ago they began |

`natives.rs` has the table that leads from the dotted names to the later
ones, with the places of their arguments.

## Scripts

A line is a label, commands between colons, or text. All scripts share their
labels. The game begins with `script/0.txt`.

| Module | Contents |
| --- | --- |
| `script.rs`, `expr.rs`, `value.rs` | Lines, expressions, variables |
| `flow.rs` | Calls, loops, commands of the language |
| `text.rs` | Strings and regular expressions |
| `natives.rs` | All other commands |
| `world.rs` | Reading a line, skipping, going on by itself, events |
| `squirrel.rs` | Functions written in Squirrel or Lua |

Strings are CP932 bytes, and positions count bytes. An unknown command stops
with script and line. A command about a sprite that is not there does nothing.

Screens in `embed/*.nut` see every native command as a function. A function
rests while a command waits and goes on in a later frame. Lua functions cannot
rest; a command that has to wait is an error there.

## Picture

`stage.rs` keeps up to 1000 sprites. Each has the state that shows and the one
commands change; `draw` puts the second in place of the first. Movements,
quakes and the camera change what shows. `effect` goes from one to the other:
`effects.rs` has the kinds, and the 64 named ones are in
`crysirror_scene::named_wipe`.

A game may have pictures twice as large in `z/`. They are used when the
scripts ask for a larger screen; scripts go on counting in the smaller units.

`message.rs` breaks lines, waits and keeps 200 pages of the log. Each page
remembers its sprites for the small picture in the log.

## Files

These stay below the client save mount and keep the names of the original.

| File | Contents |
| --- | --- |
| `save/setting.dat` | Settings, locked saves and `s_` variables |
| `save/already.dat` | Lines that were read |
| `save/saveNNN.dat` | States of the choices so far and of the present line |

They have the container of the original: the size and a deflated text. The
settings and the list of lines have its layout too. The text of a state is the
adapter's own, so saves of the original program cannot be loaded.

## Limits

Unity parts, downloads and wallpapers do nothing. The motion blur of `sc_mb`
is not drawn. All text is drawn in the engine's font.
