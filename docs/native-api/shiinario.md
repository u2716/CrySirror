# ShiinaRio developer reference

[All engines](README.md) · [Adapter](../../crates/crysirror-shiinario/README.md)

## Input and dispatch

A `.SCN` module is loaded into flat 32-bit guest memory. An instruction is a little-endian 16-bit opcode followed by the operands that its [table](../../crates/crysirror-shiinario/src/ops) names. The program counter counts bytes. Typed operands begin with a kind byte:

| Kind | Operand |
| --- | --- |
| 02, 04, 06, 08, 0A, 0C, 0E | Bank G, constant, flag bank S, stack, bank A, task bank F, bank B |
| the same + 1 | The value that the operand points at |
| 10, 11, 12, 13 | String in place, expression, named variable |
| bit 40, bit 80 | Address of the operand, value relative to the module |

The version in the settings file selects one of four opcode tables: up to 2.39, 2.40–2.48, 2.49 and 2.50. One thousand slots run as cooperative tasks. A handler goes on, ends its task, fails with the script position or waits and runs again in a later round. `0034` ends the turn of a task. The clock is constant within a frame, so a frame also ends after three million instructions.

## Code pages

The [code page](../../crates/crysirror-shiinario/src/vm/page.rs) is a constant of the program. In the traditional Chinese 2.48 release, `CreateFontA` at VA 431A44 gets character set 88h and `CharNextExA` at VA 433B84 gets code page 950. That program maps every single byte to a full-width space where a text record asks for full-width characters. The corresponding tables of simplified Chinese and Korean programs are not known and use the full-width forms of their code page.

The `.text` and `.data` sections of a program with a `.riox` section are exclusive-ored with the low byte of `x = x * 5 + 3711h`. [recovery.rs](../../crates/crysirror-shiinario/src/archive/recovery.rs) removes this layer to find the archive key and the code page.

## Shared services

| Native interface | Service |
| --- | --- |
| Window surface and WM_PAINT | One retained image layer |
| CreateFontA, GetGlyphOutlineA, GetTextExtentPoint32A | Client font library |
| MessageBoxA | Engine dialog |
| DirectSound buffers | Prepared audio channels; volume and balance in 1/100 dB |
| DirectShow and MPEG playback | Media players with published frames |
| Edit controls | Text input session |
| `C:\ShiinaRio` files | Client save mount |
| Machine code of `0276` | Shared interpreted x86 processor, or a routine of the same bytes |
| LoadLibraryA | A handle if the file is beside the archives; no code of it runs |
| `HID_ONAHOLE.dll` | USB device library, version 1.0, no device |

## Handlers

| Source | Subject | Opcodes |
| --- | --- | --- |
| [core.rs](../../crates/crysirror-shiinario/src/vm/core.rs) | Tasks, modules, jumps, calls, variables, memory and strings | 0000–0002 0009–000A 000C–000D 000F 0012 0016 001E–001F 0032–0034 0048 01F4 01FE–01FF 0208–0209 0212–0213 0258–0259 0262 0267 026C–026D 0280–0281 0283 0285 02C6–02C7 02CB 02D0–02D1 02D3–02D6 02E4–02E9 02EE–02EF 02F8–02F9 0302–030B 030D 0316–0317 0320–0321 038E–038F 0391–0394 0396–03A0 03A2–03A5 03AC–03AE 03B6–03B8 03BD 03CE–03D0 03DE 0BCF–0BD0 0BD4 AA82 D382 |
| [draw.rs](../../crates/crysirror-shiinario/src/vm/draw.rs) | Brightness, mixing, fills | 002A 04C6 04F6 0500 0568 07D0 |
| [edit.rs](../../crates/crysirror-shiinario/src/vm/edit.rs) | Edit controls and window text | 07A8–07A9 0960 097E |
| [effects.rs](../../crates/crysirror-shiinario/src/vm/effects.rs) | Transitions, blurs, scaling, mosaics | 04D8 04E7–04E8 04EE 04F0 04FB–04FC 055F 0563–0564 0566 056C 0574 1072 |
| [events.rs](../../crates/crysirror-shiinario/src/vm/events.rs) | Window messages and timers | 0AF0 0AFA–0AFB |
| [files.rs](../../crates/crysirror-shiinario/src/vm/files.rs) | Archives, script files, settings, saves | 00C8–00C9 00CE–00D2 00DD 00DF 0104 0107 010E 0113 0123 0138–013B 0154–0159 0A28 0A30–0A31 |
| [gdi.rs](../../crates/crysirror-shiinario/src/vm/gdi.rs) | Library calls | 01A4 |
| [input.rs](../../crates/crysirror-shiinario/src/vm/input.rs) | Keys, pointer, joystick, waits | 03E8–03EC 03FC 0456–0459 0492 049C–049D |
| [layers.rs](../../crates/crysirror-shiinario/src/vm/layers.rs) | Layer operations | 0562 |
| [menus.rs](../../crates/crysirror-shiinario/src/vm/menus.rs) | Native menus and settings pages | 0014 012D 0294 030C 0395 06CC 07E5–07E6 0898 08AC 08C0 08E8 08F2 08FC 09DD 0A00 0BCC |
| [mod.rs](../../crates/crysirror-shiinario/src/vm/mod.rs) | Dispatch | 012F |
| [movie.rs](../../crates/crysirror-shiinario/src/vm/movie.rs) | Movies | 0514 0516 055E 05B4–05C3 05C9–05D8 |
| [native.rs](../../crates/crysirror-shiinario/src/vm/native.rs) | Embedded x86 code, with [kernels.rs](../../crates/crysirror-shiinario/src/vm/kernels.rs), [pixels.rs](../../crates/crysirror-shiinario/src/vm/pixels.rs) and [routine.rs](../../crates/crysirror-shiinario/src/vm/routine.rs) | 0276 |
| [pictures.rs](../../crates/crysirror-shiinario/src/vm/pictures.rs) | S25 pictures | 04B0–04B2 04CE 055A–055C 0560–0561 0FD4–0FD5 |
| [printf.rs](../../crates/crysirror-shiinario/src/vm/printf.rs) | Formatted strings | 02DA–02DB |
| [sound.rs](../../crates/crysirror-shiinario/src/vm/sound.rs) | Music, voices, effects | 06A5–06AB 06AF–06B1 06D6 06D8–06DC 06DF 06E3 06E6 06E8 06EC 06EF–06F0 |
| [sprites.rs](../../crates/crysirror-shiinario/src/vm/sprites.rs) | Sprite lists and composition | 04B7–04BD 04C4–04C5 04C7–04C9 04CB 04D3–04D4 04E2 051E |
| [surfaces.rs](../../crates/crysirror-shiinario/src/vm/surfaces.rs) | Surfaces and tables | 04B5–04B6 0528–0529 0546–0548 |
| [system.rs](../../crates/crysirror-shiinario/src/vm/system.rs) | Window, version, dialogs, time | 0028 00FA 00FD–00FF 0136 0140 02BC–02BD 02C1 02FD–02FE 03BB–03BE 03C0 03C2 0410 0456 0458 0502 06A4 06BA–06BB 06C2–06C3 073F 076C–076D 0776 0778 077A 0780 078A 0794 079E–079F 07B2–07B3 07BC–07BD 07BF 07D1–07D2 07E4 07E8 07EE–07EF 09E2 09F6 0A5C 0A8D FDF2 FDFC FE06 FE10 FE12 FE1B FE2E–FE2F |
| [text.rs](../../crates/crysirror-shiinario/src/vm/text.rs) | Text records, control codes, fonts | 0066 0069 006F 0078–007A 0083–0084 0096 009C 00A0–00A1 00B4–00B7 |

Versions before 2.40 use the variants of `03BD`, `0456` and `0458` in system.rs.

## Unresolved opcodes

These entries of the native tables have a known operand layout and no established behaviour. They stop the script with `Opcode without an implementation`. [A test](../../crates/crysirror-shiinario/src/vm/mod.rs) compares the handlers with [this list](../../crates/crysirror-shiinario/src/ops/unresolved.txt).

| Table | Opcodes | Unresolved | Numbers |
| --- | ---: | ---: | --- |
| 2.34 | 543 | 262 | 000E 0010–0011 0013 0029 003C–003D 0064–0065 007D–0080 008C–008D 00D3 00DC 00DE 00E6–00E7 00F0–00F1 00FB–00FC 0105–0106 0108 0118–0119 011B 014B 015A 0190–0191 019A–019C 0263 026F 02C8 0318–0319 031B 0384 0390 03BF 03C1 03CA–03CB 03D4–03D6 03DF–03E0 03ED–03EE 03F2 044C 045A–045B 0460–0461 046A 0474–0475 0477 047E 04EC 0504 050A 050C 0515 0517 051F 052A 0532–0536 053C 054B 0550–0554 056A 0578–057B 057D–0582 058C–0594 0596–0598 05AA–05AF 05DC–05DE 060E–0610 0614 0640–0641 0643–0645 0654 0672–067C 0686–068B 06AC–06AE 06B2 06B5–06B9 06C4–06C5 06D7 06DD–06DE 06E0–06E2 06E4–06E5 06E7 06E9–06EB 0708–0716 073A–073E 0777 077B–077C 078B 0795–0796 07B4 07BE 07C6 07DA 07E7 0802 083E 08A2 08B6 08CA 08D4 08DE 096A 0974–0975 09C4 09CE–09CF 09D8 09EC 0A29–0A2D 0A2F 0A3C–0A3D 0A5A–0A5B 0A8C 0A96–0A97 0B54–0B55 0B5E 0B68–0B69 0B72 0B7C–0B7D 0B86 0B90 0BB8–0BC4 0BCD–0BCE 0BD1–0BD3 0BD5 FDE8 FE11 FE1A FE24–FE25 |
| 2.47 | 704 | 354 | 000E 0010–0011 0013 0015 0028–0029 003C–003D 0046–0047 0049–004C 0064–0065 006A–006B 008C–008D 009B 00AA–00B1 00B9 00CC 00D3 00DC 00DE 00E6–00E7 00F0–00F1 00FB–00FC 0105–0106 0108 0118–0119 011B 012F 013C–013D 014B 015A 0190–0191 019A–019C 0263 026F 0295–0296 0299–029A 02C8 0318–0319 031B 0322–0325 0384 0390 03BF 03C1 03CA–03CB 03D4–03D6 03DF–03E0 03ED–03EE 03F2 044C 045A–045C 0460–0461 0465 046A 0474–0477 047E 04CA 04DD–04DE 04E3 04EC–04ED 04EF 04F1 0504 050A 050C 050F 0515 0517 051F 052A 0532–0536 053C 0541–0542 0549–054B 0550–0554 055D 056A 0570 0578–057B 057D–0582 0587 058C–0594 0596–059A 05A0–05A1 05AA–05AF 05DC–05E1 05E5 0640–0641 0643–0645 0654 0672–067C 0686–068B 06AC–06AE 06B2 06B5–06B9 06C4–06C5 06D7 06DD–06DE 06E0–06E2 06E4–06E5 06E7 06E9–06EB 06ED–06EE 0708–0716 073A–073E 0777 077C 078B 0795–0796 07AD 07B4 07BE 07C6 07DA 07E7 07F1 0802 083E 0848–084A 0852–0853 08A2 08B6 08CA 08D4 08DE 096A 0974–0975 09C4 09CE–09CF 09D8 09EC 0A0A–0A0B 0A29–0A2D 0A2F 0A3C–0A3D 0A5A–0A5B 0A64–0A65 0A8C 0A96–0A97 0B04 0B0F 0B18 0B54–0B55 0B5E 0B68–0B69 0B72 0B7C–0B7D 0B86 0B90 0BB8–0BC4 0BCD–0BCE 0BD1–0BD3 0BD5 0C1C–0C1D 0C22–0C30 0FA0–0FA2 0FA4 1004 100E 1068 FDE8 FE11 FE13 FE1A FE24–FE25 FE38–FE39 |
| 2.49 | 1658 | 1305 | 0003–0004 000E 0010–0011 0013 0015 0028–0029 003C–003D 0046–0047 0049–004C 0064–0065 006A–006B 008C–008D 009B 00AA–00B1 00B9 00CC 00D3 00DC 00DE 00E6–00E7 00F0–00F1 00FB–00FC 0105–0106 0108 0118–0119 011B 012F 013C–013D 014B 015A 0190–0191 019A–019C 0263 026F 0295–0296 0299–029A 02C8 02F3–02F4 0318–0319 031B 0322–0325 0384 0390 03BF 03C1 03CA–03CB 03D4–03D6 03DF–03E0 03ED–03EE 03F2 0406–0407 044C 045A–045D 0460–0461 0465 046A 0474–0477 047E 04A6–04A7 04CA 04DD–04DE 04E3 04EC–04ED 04EF 04F1 0504 050A 050C 050F 0515 0517 051F 052A 0532–0536 053C 0541–0544 0549–054B 0550–0554 0559 055D 056A 0570 0578–057B 057D–0582 0587 058C–0594 0596–059A 05A0–05A1 05AA–05AF 05DC–05E1 05E5 0640–0641 0643–0645 0654 0672–067C 0686–068B 06AC–06AE 06B2 06B5–06B9 06C4–06C5 06CD–06CE 06D7 06DD–06DE 06E0–06E2 06E4–06E5 06E7 06E9–06EB 06ED–06EE 0708–0716 073A–073E 0777 077C 078B 0795–0796 07AD 07B4 07BE 07C6 07DA 07E7 07F1 0802 083E 0848–084A 0852–0853 08A2 08B6 08CA 08D4 08DE 096A 0974–0975 09C4 09CE–09CF 09D8 09EC 0A0A–0A0B 0A29–0A2D 0A2F 0A3C–0A3D 0A5A–0A5B 0A64–0A65 0A8C 0A96–0A97 0B04 0B0F 0B18 0B54–0B55 0B5E 0B68–0B69 0B72 0B7C–0B7D 0B86 0B90 0BB8–0BC4 0BCD–0BCE 0BD1–0BD3 0BD5 0C1C–0C1D 0C22–0FA4 0FAA–0FAB 0FAF–0FB1 0FB4 1004 100E 1068 1388–138B 1392–1395 139C–139F 13A1 13A6–13AC 13B0–13B1 13BA–13BD 13C4–13C7 13C9 13CE–13D1 13D8 13DD–13DE 13E2–13E7 13EC 13F6 13F8 13FE 1400 140A FDE8 FE11 FE13–FE14 FE1A FE24–FE25 FE38–FE39 |
| 2.50 | 1587 | 1228 | 0003–0004 000E 0010–0011 0013 0015 0028–0029 003C–003D 0046–0047 0049–004C 0064–0065 006A–006B 008C–008D 009B 00AA–00B1 00B9 00CC–00CD 00D3 00DC 00DE 00E6–00E7 00F0–00F1 00FB–00FC 0105–0106 0108 0118–0119 011B 012F 013C–013D 014B 015A 0190–0191 019A–019C 0263 026F 0295–0296 0299–029A 02C2 02C8 02F3–02F4 0318–0319 031B 0322–0325 0384 0390 03BF 03C1 03CA–03CB 03D4–03D6 03DF–03E0 03ED–03EE 03F2 0406–0407 044C 045A–045D 0460–0461 0465 046A 0474–0477 047E 04A6–04A7 04CA 04DD–04DE 04E3 04EC–04ED 04EF 04F1 0504 050A 050C 050F 0515 0517 051F 052A 0532–0536 053C 0541–0544 0549–054B 0550–0554 0559 055D 056A 0570 0578–057B 057D–0582 0587 058C–0594 0596–059A 05A0–05A1 05AA–05AF 05DC–05E1 05E5 0640–0641 0643–0645 0654 0672–067C 0686–068B 06AC–06AE 06B2 06B5–06B9 06C4–06C5 06CD–06CE 06D7 06DD–06DE 06E0–06E2 06E4–06E5 06E7 06E9–06EB 06ED–06EE 0708–0716 073A–073E 0777 077C 078B 0795–0796 07AD 07B4 07BE 07C6 07DA 07E7 07F1 0802 083E 0848–084A 0852–0853 08A2 08B6 08CA 08D4 08DE 096A 0974–0975 09C4 09CE–09CF 09D8 09EC 0A05–0A07 0A0A–0A0B 0A29–0A2D 0A2F 0A3C–0A3D 0A5A–0A5B 0A64–0A65 0A8C 0A96–0A97 0B04 0B0F 0B18 0B54–0B55 0B5E 0B68–0B69 0B72 0B7C–0B7D 0B86 0B90 0BB8–0BC4 0BCD–0BCE 0BD1–0BD3 0BD5 0C1C–0C1D 0C22–0C30 0FA0–0FA2 0FA4 0FAA–0FAB 0FAF–0FB1 0FB4 1004 100E 1068–1071 1073–138B 1392–1395 139C–139F 13A1 13A6–13AC 13B0–13B1 13BA–13BD 13C4–13C7 13C9 13CE–13D1 13D8 13DD–13DE 13E2–13E7 13EC 13F6 13F8 13FE 1400 140A FDE8 FE11 FE13–FE14 FE1A FE24–FE25 FE38–FE39 |

In 2.49, 881 numbers between 0C2F and 0FA1 share one native function. In 2.50, 799 numbers from 1069 share one. In 2.34, 0384, 03D6, 070F, 0710, 0712, 0713, 0715 and FDE8 share a function without operands.

The control codes `_n` and `{ruby}` are unresolved too. The third operand of `06EF` is taken as the start of the loop. Its loop count and the one of `06D9` are not applied.
