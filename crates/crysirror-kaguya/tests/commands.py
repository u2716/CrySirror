"""End-to-end tests of Adv05 and SCR 5.1 records on authored inputs."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path
from struct import pack

from player import link6, modern, op, scenario


def record(code, fmt="", *values):
    return op(code, pack("<" + fmt, *values))


def archive(files):
    names = [bytes(v ^ 255 for v in name.encode() + b"\0") for name in files]
    table = pack("<I", len(names))
    pos = 8 + sum(12 + len(n) for n in names)
    for n, data in zip(names, files.values()):
        table += pack("<H", len(n)) + n
        table += pack("<IIH", pos, len(data), 0)
        pos += len(data)
    return b"LIN2" + table + b"".join(files.values())


def classic(game, commands):
    names = [
        b"a.cgd",
        b"a.scr",
        b"test.dat",
        b"picture.bgd",
        b"sound.wav",
        b"call.scr",
        b"tail.scr",
    ]
    (game / "tblname.arc").write_bytes(
        pack("<I", len(names)) + b"".join(pack("<H", len(n)) + n for n in names)
    )
    (game / "tblstr.arc").write_bytes(pack("<II", 0, 2) + b"A\0")
    (game / "scr.arc").write_bytes(
        archive(
            {
                "start.scr": scenario(commands),
                "call.scr": scenario(op(19)),
                "tail.scr": scenario(op(53)),
            }
        )
    )
    bmp = (
        b"BM"
        + pack("<I4xIIiiHHII16x", 102, 54, 40, 4, 4, 1, 24, 0, 48)
        + b"\0\x80\xff" * 16
    )
    (game / "bgd.arc").write_bytes(archive({"picture.bgd": bmp}))
    wav = (
        b"RIFF"
        + pack("<I", 836)
        + b"WAVEfmt "
        + pack("<IHHIIHH", 16, 1, 1, 8000, 8000, 1, 8)
    )
    wav += b"data" + pack("<I", 800) + bytes([128]) * 800
    (game / "wav.arc").write_bytes(archive({"sound.wav": wav}))


def verify(body, slot, expected):
    body += record(11, "IIii", 2, slot, expected, len(body) + 24) + op(0)


def play(binary, game, frames=1200, events=None):
    cmd = [
        binary,
        "play",
        game,
        "--no-audio",
        "--headless",
        "--frames",
        str(frames),
        "--data-dir",
        game.parent / "state",
    ]
    if events:
        path = game.parent / "input.json"
        path.write_text(json.dumps(events))
        cmd.extend(["--input-track", path])
    result = json.loads(subprocess.check_output(cmd, timeout=25))["runtime"]
    vm = result["sessions"][0]
    assert vm["yield"] == "Halted", vm
    return vm["native"], result["engine"]["layers"].get("clients", {}).get("1", {})


def storage(binary, folder):
    body = bytearray(record(2, "HHi", 0, 21, 107))
    for i in [0, 1]:
        body += record(55, "BBHI", 7, 52, i, 20)
        verify(body, 20, 0)
        body += record(55, "BBHI", 7, 33, i, 0)
    body += record(56, "BBHH", 2, 1, 22, 2)
    verify(body, 22, 1)
    body += record(56, "BBHH", 3, 1, 22, 2)
    verify(body, 22, 1)
    classic(folder, body + op(53))
    play(binary, folder)
    body = bytearray()
    for i in [0, 1]:
        body += record(55, "BBHI", 7, 52, i, 20)
        verify(body, 20, 1)
    body += record(56, "BBHH", 2, 1, 22, 2)
    verify(body, 22, 0)
    body += record(56, "BBHH", 0, 1, 22, 2)
    verify(body, 22, 1)
    body += record(56, "BBHH", 1, 0, 23, 21)
    verify(body, 23, 107)
    body += record(56, "BBHH", 4, 1, 22, 2)
    verify(body, 21, 0)
    body += record(56, "BBHH", 5, 0, 0, 0)
    verify(body, 21, 107)
    body += record(2, "HHi", 1, 401, 21)
    classic(folder, body + op(53))
    assert (
        play(binary, folder, events=[{"frame": 100, "pressed": ["escape"]}])[0]["focus"]
        == 107
    )


def effects(binary, folder):
    body = bytearray()
    for plane in [0, 1]:
        body += record(8, "HHHH", plane, 4, 4, 0) + record(31, "HH", plane, 1)
    body += record(5, "HHhh", 1, 3, 0, 0) + record(7, "HHHH", 1, 20, 21, 3)
    verify(body, 20, 4)
    body += record(32, "BBHH4h", 0, 1, 0, 3, 0, 0, 0, 0)
    body += record(32, "BBHH4h", 2, 2, 1, 0, 1, 1, 3, 3)
    body += record(30, "HH4H", 1, 1, 2, 2, 1, 1)
    body += record(33, "HHii", 0, 1, 2, 2)
    body += record(29, "HH4H", 0, 65535, 0, 0, 0, 0)
    body += record(35, "BBH4h", 1, 3, 3, 0, 0, 2, 2)
    body += record(36, "BBHH", 0, 0, 1, 128)
    body += record(45, "H", 0) + record(46, "H", 1)
    body += record(50, "HHH", 0, 128, 1)
    body += record(2, "HHi", 0, 22, 128)
    body += record(48, "HH", 22, 0) + record(49, "HH", 22, 0)
    for mode in range(12):
        body += record(34, "BBHHH", mode, 2, 1, 3, 128)
    body += record(51, "HHHH", 2, 127, 1, 3) + op(47)
    body += record(6, "HH", 1, 3) + record(9, "I", 0) + op(53)
    classic(folder, body)
    vm, layers = play(binary, folder, 8000)
    assert len(layers) >= 2, (vm, layers)


def flow(binary, folder):
    body = bytearray()
    body += record(1, "BBHi", 0, 129, 0, 2) + record(1, "BBHi", 128, 0, 0, 21)
    body += record(3, "HHi", 4, 21, 6) + record(4, "HH", 5, 22)
    verify(body, 21, 12)
    verify(body, 22, 5)
    for code, x, y in [(12, 3, 1), (13, 3, 2), (14, 2, 3), (15, 2, 2), (16, 2, 2)]:
        body += record(code, "IIII", 3, x, y, len(body) + 24) + op(0)
    body += record(10, "I", len(body) + 12) + op(0)
    body += record(18, "HH", 1, 5) + op(22) + op(23)
    body += record(24, "HH", 2, 4) + record(25)
    body += (
        record(26, "HHH", 2, 0, 4)
        + record(28, "HHH", 0, 0, 401)
        + record(27, "HH", 0, 0)
    )
    body += record(37, "I", 0) + record(39, "H", 24) + record(40, "H", 24)
    body += (
        record(38, "IHHHH", 0, 3, 4, 0, 0)
        + record(38, "III", 1, 0, 0)
        + record(38, "III", 2, 0, 0)
    )
    for code in (41, 42, 44):
        body += record(code, "IHH", 1 if code != 44 else 65537, len(body) + 12, 0)
    body += record(43, "IHHHHI", 1, 0, 0, 0, 0, len(body) + 20)
    body += record(52, "I", 1) + op(54) + record(58, "H", 27)
    verify(body, 27, 18467)
    for cursor in (-2, 1, -1):
        body += record(59, "Hh", 0, cursor)
    body += record(57, "I", 0) + record(2, "HHi", 0, 401, 89) + record(17, "HH", 1, 6)
    classic(folder, body)
    events = [
        {"frame": 250, "text": "A"},
        {"frame": 253, "pressed": ["down"]},
        {"frame": 260, "text": "B"},
        {"frame": 263, "pressed": ["enter"]},
    ]
    vm, _ = play(binary, folder, events=events)
    assert vm["focus"] == 89 and vm["script"] == "tail.scr", vm


def interactions(binary, folder):
    modern(folder)
    start = "スタート.scr"
    body = bytearray(record(2, "H", 100) + record(3, "H", 101))
    body += record(13, "BBHii", 0, 0, 102, 1, 1)
    body += record(14, "BHI", 2, 102, 16 + len(body) + 15) + op(0)
    body += record(11, "I", 16 + len(body) + 12) + op(0)
    body += record(9, "bi", -1, -1) + record(10, "i", -1)
    body += record(1, "BBHii", 24, 0, 41, 0, 2)
    for cmd in (0, 2, 11, 14, 19, 20):
        body += record(20, "BH", 1, cmd)
    for key, value in [(41, 0), (56, 1), (57, 1)]:
        body += record(13, "BBHii", 2, 0, 102, key, value)
        body += record(14, "BHI", 2, 102, 16 + len(body) + 15) + op(0)
    body += op(4)
    arc = b"LINK6\0\0\3scr" + link6(start, scenario(body, True)) + bytes(4)
    (folder / "scr.arc").write_bytes(arc)
    events = [{"frame": 100 + 30 * i, "pressed": ["enter"]} for i in range(7)]
    play(binary, folder, events=events)


def animation(binary, folder):
    modern(folder)
    body = bytearray()
    for axis in (0, 1, -1):
        body += record(6, "iiBBBhH", 0, axis, 8, 1, 3, 25, 30)
        body += record(5, "BHH", 16, 259, 1) + record(5, "BH", 48, 259)
    body += op(4)
    layer = b"[SAVE]" + bytes(4) + b"[LAYER]" + pack("<II", 1, 0)
    layer += pack("<BHiBhhBBB", 1, 14, 1, 3, 0, 0, 0, 255, 0)
    arc = (
        b"LINK6\0\0\3scr"
        + link6("スタート.scr", scenario(body, True) + layer)
        + bytes(4)
    )
    (folder / "scr.arc").write_bytes(arc)
    _, layers = play(binary, folder)
    assert layers["1"]["rect"] == [35, 50, 1, 1], layers


def objects(binary, folder):
    body = bytearray()
    for i in range(12):
        body += record(60, "BBH", 0, i, 100 + i)
    body += record(60, "BBH", 11, 0, 0)
    verify(body, 100, -1)
    for n in (7, 9, 3, 255):
        body += record(60, "BBH", n, 0, 0)
    body += record(60, "BBH", 0, 17, 401)
    classic(folder, body + op(53))
    assert play(binary, folder)[0]["focus"] == 0


def calls(binary, folder):
    modern(folder)
    start = "スタート.scr"
    body = bytearray(record(16, "BI", 4, 1) + record(26, "BI", 4, 2))
    body += record(18, "I", 16 + len(body) + 12) + op(4) + op(28)
    body += record(21, "B4s", 4, b"test") + record(25, "I", 100)
    body += record(22, "H", 3) + op(23) + op(24) + record(27, "B", 0)
    for cmd in [1, 3, 4, 5, 6, 7, 9, 10, 12, 13, 15, 16, 17, 18, 21, 22]:
        body += record(20, "BH", 1, cmd)
    body += op(19)
    arc = b"LINK6\0\0\3scr" + link6(start, scenario(body, True))
    arc += link6("数値設定.scr", scenario(op(17), True))
    arc += link6("sample.scr", scenario(op(4), True)) + bytes(4)
    (folder / "scr.arc").write_bytes(arc)
    assert play(binary, folder)[0]["depth"] == 1


def movie(binary, folder):
    modern(folder)

    # Self-contained, uncompressed 2x2 AVI, two solid frames, no audio.
    def chunk(tag, data):
        return tag + pack("<I", len(data)) + data

    header = pack("<14I", 100000, 160, 0, 16, 2, 0, 1, 16, 2, 2, 0, 0, 0, 0)
    video = pack(
        "<4s4sIHH8I4h", b"vids", b"DIB ", 0, 0, 0, 0, 1, 10, 0, 2, 16, 0, 0, 0, 0, 2, 2
    )
    bitmap = pack("<IiiHHII16x", 40, 2, 2, 1, 24, 0, 16)
    stream = chunk(b"LIST", b"strl" + chunk(b"strh", video) + chunk(b"strf", bitmap))
    hdrl = chunk(b"LIST", b"hdrl" + chunk(b"avih", header) + stream)
    frames = chunk(
        b"LIST", b"movi" + chunk(b"00db", bytes(16)) + chunk(b"00db", bytes([255]) * 16)
    )
    index = chunk(
        b"idx1", b"".join(pack("<4sIII", b"00db", 16, offset, 16) for offset in (4, 28))
    )
    (folder / "clip.avi").write_bytes(chunk(b"RIFF", b"AVI " + hdrl + frames + index))
    params = folder / "params.dat"
    params.write_bytes(
        params.read_bytes().replace(
            pack("<H", 18) + "face.sp01".encode("utf-16le"),
            pack("<H", 16) + "clip.avi".encode("utf-16le"),
        )
    )
    body = record(1, "BBHii", 24, 0, 13, 0, 5) + record(20, "BH", 1, 8) + op(4)
    arc = b"LINK6\0\0\3scr" + link6("スタート.scr", scenario(body, True)) + bytes(4)
    (folder / "scr.arc").write_bytes(arc)
    play(binary, folder, 3000)


def voices(binary, folder):
    modern(folder)
    # A local test tone, routed through a synthetic two-line group.
    tone = (
        Path(__file__).resolve().parents[2] / "crysirror-audio/tests/fixtures/tone.ogg"
    ).read_bytes()
    (folder / "voice01.arc").write_bytes(
        b"LINK6\0\0\7voice01" + link6("tone.ogg", tone) + bytes(4)
    )
    ref = bytes(x ^ 255 for x in "tone.voice01\0".encode("utf-16le"))
    text = b"[SCR-MESSAGE]ver4.0\x01\xff" + pack("<III", 0, 0, 1)
    text += pack("<Ii", 6 + len(ref), -2) + bytes([~ord("a") & 255, 255]) + ref
    text += pack("<IiBII", 1, -1, 2, 0, 0)
    (folder / "message.dat").write_bytes(text)
    params = folder / "params.dat"
    params.write_bytes(
        params.read_bytes().replace(
            pack("<H", 18) + "face.sp01".encode("utf-16le"),
            pack("<H", 24) + "tone.voice01".encode("utf-16le"),
        )
    )
    body = record(27, "Bii", 2, 5, 5) + record(5, "BH", 128, 1) + record(27, "B", 0)
    body += record(7, "I", 0) + op(4)
    (folder / "scr.arc").write_bytes(
        b"LINK6\0\0\3scr" + link6("スタート.scr", scenario(body, True)) + bytes(4)
    )
    vm, layers = play(binary, folder, events=[{"frame": 250, "pressed": ["enter"]}])
    assert vm["text_offset"] == 0 and layers["2"]["paint"]["text"] == "aa"


def run(binary):
    with tempfile.TemporaryDirectory() as tmp:
        for test in (
            storage,
            objects,
            calls,
            effects,
            flow,
            interactions,
            animation,
            movie,
            voices,
        ):
            game = Path(tmp) / test.__name__
            game.mkdir()
            test(binary, game)
            print(test.__name__, "ok", flush=True)


if __name__ == "__main__":
    run(sys.argv[1])
