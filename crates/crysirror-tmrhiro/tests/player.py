# SPDX-License-Identifier: MPL-2.0
"""Exercise the 2006 line dispatcher via the desktop player using synthetic PACs."""

import io
import json
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import wave

# 408870 switch targets. 21 is label metadata. FF fails the test if reached.
DISPATCH = set(
    bytes.fromhex(
        """
14 15 16 17 18 19 1A 1B 1E 1F 20 22 23 24 25 26
27 28 29 2A 2B 2D 2E 31 32 33 34 35 36 37 38 39
3A 3B 3C 3D 3E 3F 46 47 48 49 4A 4B 4C 50 51 55
59 5A 5B 5C 61 62 63 64 65 66 69 6E 73 6A 74 6B
6F 76 78 82 83 8C 8D 8E 8F 90 91 96 97 98 99 9A
9B 9C 9D A0 A1 A3 A4 A5 A6 AA C8 C9 CA D2 D3 D4
D5
"""
    )
)


def pac(directory, name, files):
    idx = struct.pack("<HBI", len(files), 32, 7 + 40 * len(files))
    data = b""
    for file, b in files.items():
        idx += file.encode().ljust(32, b"\0") + struct.pack("<II", len(data), len(b))
        data += b
    (directory / (name + ".pac")).write_bytes(idx + data)


def script(rows):
    assert all(0 not in row for row in rows)
    return struct.pack("<I", len(rows)) + b"".join(
        bytes(((v >> 4) | ((v & 15) << 4)) ^ 10 for v in row) + b"\n" for row in rows
    )


def grd(color, w=800, h=600):
    planes = [
        b"".join(bytes((128 + min(127, w * h - i), c)) for i in range(0, w * h, 127))
        for c in color
    ]
    return struct.pack(
        "<8H4I", 0x101, w, h, 24, 0, w, 0, h, 0, *map(len, planes)
    ) + b"".join(planes)


def rect(*v):
    return "".join("%03x" % x for x in v).encode()


def prepare(directory):
    # Solid colour GRDs, a silent stream and a short uncompressed AVI.
    pics = {
        name: grd(rgb)
        for name, rgb in [
            ("back", (10, 20, 30)),
            ("alt", (70, 80, 90)),
            ("base", (12, 24, 36)),
            ("hi", (30, 50, 75)),
            ("sel", (14, 18, 24)),
            ("sys_textwindow", (15, 30, 60)),
        ]
    }
    for i, name in enumerate(["anim01", "anim02", "off", "tile", "hot"]):
        pics[name] = grd([50 * i, 200, 40], 64, 64)
    raw = bytes(44100 * 4)
    pac(directory, "mus", {"silent": b"D" + struct.pack("<II", 0, len(raw)) + raw})
    for name in [
        "sys_select",
        "sys_nameplate",
        "mapselect_charactor",
        "mapselect_plate",
    ]:
        pics[name] = pics["base"]
    pics["sys_windowbutton"] = grd((45, 80, 128), 436, 60)
    pics["sys_clickwait"] = grd((120, 155, 185), 384, 32)
    pac(directory, "grd", pics)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wav:
        wav.setnchannels(2)
        wav.setsampwidth(2)
        wav.setframerate(44100)
        wav.writeframes(bytes(4410 * 4))
    for stem in ["se", "vic", "sse"]:
        pac(directory, stem, {"silent": buf.getvalue()})

    subprocess.run(
        [
            "ffmpeg",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=orange:s=160x120:d=0.8:r=20",
            "-an",
            "-c:v",
            "rawvideo",
            "-pix_fmt",
            "bgr24",
            directory / "clip.avi",
        ],
        check=True,
    )


def play(player, directory, start, actions, extra=None, state="state"):
    pac(directory, "srp", {"start": script(start), **(extra or {})})
    events = []
    for i, action in enumerate(actions):
        # Headless frames can run ahead of the asynchronous save and media workers.
        event = dict(frame=3000 + i * 2400)
        if isinstance(action, str):
            event["pressed"] = [action]
        else:
            event.update(pressed=["mouse_left"], pointer=action)
        events.append(event)
    track = directory.parent / "input.json"
    track.write_text(json.dumps(events))
    result = subprocess.run(
        [
            player,
            "play",
            directory,
            "--headless",
            "--data-dir",
            directory.parent / state,
            "--frames",
            str(events[-1]["frame"] + 6000),
            "--input-track",
            track,
        ],
        check=True,
        stdout=subprocess.PIPE,
        text=True,
        timeout=120,
    )
    session = json.loads(result.stdout)["runtime"]["sessions"][0]["native"]
    assert session["halted"], session
    return session


def visited(state, rows, *, with_calls=False):
    # Use the player's persisted line bitmap, so an unvisited script row
    # cannot count as executed. A0 changes the current ID after its own fetch.
    data = next(state.rglob("savedata.000")).read_bytes()

    def read(script_id, pc):
        return data[4608 + script_id * 512 + pc // 8] & (1 << (pc % 8))

    reached = set()
    for pc, row in enumerate(rows):
        if read(int(pc != 0), pc):
            reached.add(row[0])
    assert 0xFF not in reached
    reached.discard(0x21)
    # The VM consumes the counted rows inside their parent instruction.
    if {0x2D, 0x2E} <= reached:
        assert rows[[r[0] for r in rows].index(0x2D) + 1][0] == 0x31
        assert rows[[r[0] for r in rows].index(0x2E) + 1][0] == 0x31
        reached.add(0x31)
    if 0xC9 in reached:
        assert sum(row[0] == 0xCA for row in rows) == 9
        reached.add(0xCA)
    if with_calls:
        # Both three-line scripts execute the return instruction at PC 2.
        assert read(2, 2) and read(3, 2)
        reached.add(0x20)
    return reached


def replay(player, directory):
    # D3/D5 and MAP failures branch into FF. The two normal calls make both
    # scenes available before the editor queues and replays them.
    rows = [
        b"\xa01",
        b"\x82\x01\x02$glo002 1",
        b"\xd3001002003",
        b"\x22\x02\x02\x01$glo000 2 FAIL",
        b"\xd5002003002001004",
        b"\x22\x02\x02\x01$glo000 1 FAIL",
        b"\x82\x01\x02$sys120 1",
        b"\x55002\x01\x01 back alt",
        b"\x96064",
        b"\x59\x0200c8" + rect(1180, 1200, 50, 70, 120, 80, 150),
        b"\x61002040040anim%02d",
        b"\x62096",
        b"\x63",
        b"\x64\x14\x14silent",
        b"\x980c8",
        b"\x66",
        b"\x5aclip.avi",
        b"\x27",
        b"\x2a\x01\x01,base,off,sel,hot \x01" + rect(150, 100, 214, 164) + b",tile,GO",
        b"\x21FAIL",
        b"\xff",
        b"\x21GO",
        b"\x22\x02\x02\x01$map000 0 FAIL",
        b"\x1f\x02\x01one",
        b"\x1f\x02\x01two",
        b"\xc9\x01009 base hi sel",
        b"\xca\x15\x15\x15 A one",
        b"\xca\x15\x15\x16 B two",
        b"\xca\x17QUIT",
    ]
    for i, k in enumerate([1, 2, 10, 11, 12]):
        rows.append(
            bytes([202, 24, k + 20]) + rect(20 + i * 100, 450, 100 + i * 100, 480)
        )
    rows.extend(
        [
            bytes([202, 25, 30, 25, 22]) + rect(500, 20, 20, 20, 30, 0, 0, 30),
            b"\x21QUIT",
            b"\xa3",
            b"\x20",
        ]
    )
    extra = {
        "one": script([b"\xa02", b"\x14one", b"\x20"]),
        "two": script([b"\xa03", b"\x14two", b"\x20"]),
        "var": b"[HSC]\r\none\r\ntwo\r\n",
    }

    select = [(175, 125), "enter", "enter", (540, 25)]
    edit = [(154, 134), (134, 460), (154, 150), (134, 460)]
    run = [(250, 460), "enter", "enter", "enter"]
    for actions in [select + edit + run, select + run]:
        session = play(player, directory, rows, actions, extra)
        assert (
            session["messages"] == 4
            and session["playlist"] == 2
            and session["playlist_entries"] == 2
        ), session
        record = next((directory.parent / "state").rglob("savedata.201")).read_bytes()
        assert (
            len(record) == 18000
            and record[1840:1844] == b"one\0"
            and record[1912:1916] == b"two\0"
        )
    return visited(directory.parent / "state", rows, with_calls=True)


def extended(player, directory):
    # All eight dialogue variants, menu records, planes, audio channels,
    # modal dialogs and a regular slot round trip. SYS survives slot load.
    s = [
        b"\xa01",
        b"\xa1Extended",
        b"\x1e\x01\x01go",
        b"\x21go",
        b"\x83",
        b"\x82\x01\x02$glo000 1",
        b"\x9d\x01\x02,$glo000,1 \x01\x02,$glo002,5",
        b"\xd210",
        b"\xd4\x01000000100100",
        b"\x8c\x01",
        b"\x8d\x01",
        b"\x8d\x02",
        b"\x8e\x01",
        b"\x8f\x01",
        b"\x90",
        b"\x91$glo003",
        b"\x8c\x01",
    ]

    def add(op, args=b""):
        s.append(bytes([op]) + args)

    for op in range(0x14, 0x1C):
        add(
            op,
            (b"silent," if op % 2 else b"")
            + (b"Name," if op >= 0x16 else b"")
            + b"Test",
        )
    add(0x9C)
    add(0x28)
    add(0x23, b"\x15\x01 \x01\x01OK,L1")
    s.append(b"\x21L1")
    for i in [0x24, 0x25, 0x26]:
        label = f"L{i}".encode()
        add(
            i,
            b"\x01\x01,base,hi 000000064064"
            + (b"000000" if i == 0x26 else b"")
            + label,
        )
        s.append(b"\x21" + label)
    add(0x29, b"\x01\x01\x01,a,b,c,d,e,f,g,h")
    add(0x2B, b"\x01\x01\x01a,b,c 000000100100,go")
    add(0x82, b"\x01\x02$glo000 1")
    add(0x2D, b"\x15,base")
    add(0x31, b"001\x15\x14\x14\x17,$glo000,Root,T")
    s.append(b"\x21T")
    add(0x2E, b"\x02\x15,base,alt")
    add(0x31, b"002\x15\x15040040,U")
    s.append(b"\x21U")
    for op in range(0x32, 0x3A):
        add(op, b"\x01" * (1 + op % 2) + (b"000000" if op >= 0x36 else b"") + b"back")
    for op in range(0x3A, 0x40):
        add(
            op,
            b"\x01" * ([1, 2, 1, 2, 3, 4][op - 0x3A])
            + b"0014"
            + (b"3e8" * 4 + b"064" * 4 if op >= 0x3E else b"000" * 4)
            + b"back",
        )
    for op in [0x46, 0x47]:
        add(op, b"\x01" * (2 + op % 2) + b"alt")
    for op in range(0x48, 0x4D):
        add(
            op,
            b"\x01" * ([2, 3, 2, 2, 4][op - 0x48])
            + (b"0014" if op == 0x4C else b"014")
            + b"3e8" * 4
            + (b"064" * 4 if op == 0x4C else b"")
            + b"alt",
        )
    add(0x50, b"\x01\x02alt")
    add(0x51, b"\x01\x02\x01back")
    add(0x55, b"001\x02tile")
    add(0x55, b"001\x01")
    add(0x5B, b"ffffff\x0200050001000a")
    add(0x5C, b"\x02")
    add(0x64, b"\x14\x14silent")
    add(0x65, b"\x15")
    for play_op, fade, wait, stop in [
        (0x69, 0x6A, 0x99, 0x6B),
        (0x73, 0x74, 0x9A, 0x76),
        (0x6E, None, 0x9B, 0x6F),
    ]:
        add(play_op, b"\x14silent")
        add(wait)
        if fade:
            add(fade, b"\x14\x15silent")
        add(stop)
    add(0x78)
    add(0x97, b"016")
    add(0xA6)
    add(0xAA, b"\x01\x1c")
    add(0xA4)
    add(0x22, b"\x01\x02\x01$sys005 1 RESTORED")
    add(0x82, b"\x01\x02$sys005 1")
    add(0xA5)
    add(0xFF)
    s.append(b"\x21RESTORED")
    add(
        0xC8, b"\x02\x01\x02\x05,base,hi,sel \x01000000040040,back \x02040000080040,END"
    )
    s.append(b"\x21END")
    add(0x14, b"Finished")
    add(0xA3)

    actions = ["enter"] * 16 + [
        "escape",
        "enter",
        "enter",
        "enter",
        "enter",
        "right",
        "enter",
        "enter",
        "right",
        "enter",
        "enter",
    ]
    session = play(player, directory, s, actions, state="extended")
    assert (
        session["messages"] == 9
        and session["voice_requests"] == 5
        and session["voice_error"] is None
    ), session
    assert (
        next((directory.parent / "extended").rglob("savedata.001")).stat().st_size
        == 3400
    )
    return visited(directory.parent / "extended", s)


def extras(player, directory):
    # Mode 2 calls a scene and returns to C8. Mode 3 stays on the music page.
    rows = [
        b"\xa01",
        b"\x1f\x02\x01one",
        b"\xc8\x02\x02\x02\x05,base,hi,sel \x01000000040040,one \x03000000000000,MUSIC",
        b"\x21MUSIC",
        b"\xc8\x02\x03\x02\x05,base,hi,sel \x01000000040040,silent \x03000000000000,EXIT",
        b"\x21EXIT",
        b"\x20",
    ]
    other = {"one": script([b"\xa02", b"\x14one", b"\x20"])}
    session = play(
        player,
        directory,
        rows,
        ["enter", "enter", "enter", "escape", "enter", "escape"],
        other,
        "extras",
    )
    assert session["messages"] == 2 and session["music"], session


def dialogue(player, directory):
    rows = [
        b"\xa01",
        b"\x17silent,Name,First",
        b"\x14Second",
        b"\x17silent,Name,Third",
        b"\x14Last",
        b"\x20",
    ]
    actions = [
        (650, 580),  # voice
        (724, 582),  # options
        (510, 410),  # cancel
        (750, 466),  # save
        (580, 60),  # next page
        (200, 60),  # previous page
        (442, 520),  # save to slot 1
        (514, 582),  # quick save
        "enter",
        (744, 564),  # history
        (145, 470),  # previous line
        (410, 480),  # replay first voice
        (598, 480),  # return
        (587, 582),  # quick load
        (240, 410),  # confirm
        (754, 486),  # load
        (442, 520),  # slot 1
        (748, 538),  # skip through second, stop on unread third
        (650, 580),  # third voice
        (743, 514),  # auto through last
    ]
    session = play(player, directory, rows, actions, state="dialogue")
    assert session["messages"] == 7 and session["voice_requests"] == 7, session
    for slot in ("001", "900"):
        path = next((directory.parent / "dialogue").rglob("savedata." + slot))
        assert path.stat().st_size == 3400


def window_modes(player, directory):
    # In full-page mode, clicking the ordinary save area should advance.
    # A quick load without a save should resume the same line after OK.
    rows = [
        b"\xa01",
        b"\x8d\x02",
        b"\x14One\\nTwo\\nThree\\nFour\\nFive",
        b"\x16Name,Another",
        b"\x90",
        b"\x8d\x01",
        b"\x14Window",
        b"\x20",
    ]
    actions = [(750, 466), "enter", (587, 582), (240, 410), (240, 410), "enter"]
    session = play(player, directory, rows, actions, state="modes")
    assert session["messages"] == 3, session


def main(player):
    with TemporaryDirectory() as tmp:
        directory = Path(tmp) / "game"
        directory.mkdir()
        prepare(directory)
        opcodes = replay(player, directory) | extended(player, directory)
        extras(player, directory)
        dialogue(player, directory)
        window_modes(player, directory)
        assert opcodes == DISPATCH, opcodes ^ DISPATCH
        print(f"Player fixtures completed with {len(opcodes)} distinct dispatch IDs")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
