"""Exercise both SCR formats through the player with generated, original data."""
import json
from pathlib import Path
from struct import pack
import subprocess
import sys
import tempfile


def op(code, body=b""):
    return pack("<HH", code, len(body) + 4) + body


def scenario(records, modern=False):
    header = b"[SCR-Ver5.1]" if modern else b"[SCR-FILE]DB"
    return header + pack("<I", len(records)) + records


def classic(folder):
    # Local call and return. A conditional jumps over an error record.
    body = (op(20, pack("<I", 36)) + op(11, pack("<IIII", 2, 401, 13, 32))
            + op(0) + op(53) + op(2, pack("<HHI", 0, 401, 13)) + op(21))
    data = scenario(body)
    name = bytes(x ^ 255 for x in b"start.scr\0")
    table = pack("<IH", 1, len(name)) + name
    arc = b"LIN2" + table + pack("<IIH", len(table) + 14, len(data), 0) + data
    (folder / "scr.arc").write_bytes(arc)
    (folder / "tblname.arc").write_bytes(pack("<I", 0))
    (folder / "tblstr.arc").write_bytes(pack("<I", 0))


def link6(name, data, flags=0):
    name = name.encode("utf-16le")
    return (pack("<IH7xH", 15 + len(name) + len(data), flags, len(name))
            + name + data)


def modern(folder):
    startup = "スタート.scr"
    files = ["", "数値設定.scr", "sample.scr", "初期設定.scr", startup, "face.sp01"]
    param = b"[SCR-PARAMS]v05.7" + bytes(2) + pack("<III", 1024, 600, len(files))
    for name in files:
        b = name.encode("utf-16le")
        param += pack("<H", len(b)) + b + bytes(1)
    (folder / "params.dat").write_bytes(param + pack("<IBII", 1, 2, 0, 5))
    # An unused LINK6 member must not block boot or other mounts.
    (folder / "vrm.arc").write_bytes(
        b"LINK6\0\0\3vrm" + link6("optional.bmp", b"unused", flags=4) + bytes(4))
    # Two original 1x1 frames. The placement includes the per-file origin.
    frames = b"AN00" + pack("<4IHH", 10, 20, 1, 1, 2, 1)
    frames += pack("<5H", 2, 0, 1, 1, 2)
    for color in [0xff0000ff, 0xff00ff00]:
        frames += pack("<5I", 0, 0, 1, 1, color)
    (folder / "sp01.arc").write_bytes(
        b"LINK6\0\0\4sp01" + link6("face.anm", frames) + bytes(4))
    text = b"[SCR-MESSAGE]ver4.0\x01\xff" + pack("<II", 0, 2)
    for label in (b"North", b"South"):
        text += pack("<H", len(label)) + bytes(x ^ 255 for x in label)
    text += pack("<I", 3)
    for msg in (b"A", b"B", b"Reached"):
        b = bytes(x ^ 255 for x in msg + b"\0")
        text += pack("<Ii", len(b) + 4, -len(b)) + b
    text += pack("<I", 3)
    for i in range(3):
        text += pack("<iBI", -1, 1, i)
    (folder / "message.dat").write_bytes(text)
    start = (op(1, pack("<BBHii", 24, 0, 3, 0, 2))
             + op(1, pack("<BBHii", 24, 0, 4, 0, -1))
             + op(12, pack("<Bii", 82, 3, 4)))
    game = (op(8, pack("<BBII", 3, 2, 0, 1))
            + op(15, pack("<BHi", 2, 0, 69))
            + op(6, pack("<iiB", 0, -1, 0))
            + op(5, pack("<BH", 128, 2)) + op(7, pack("<I", 2)) + op(4))
    arc = b"LINK6\0\0\3scr" + link6(startup, scenario(start, True))
    layer = b"[SAVE]" + bytes(4) + b"[LAYER]" + pack("<II", 1, 0)
    layer += pack("<BHiBhhBBB", 1, 14, 1, 3, 5, 6, 0, 255, 0)
    arc += link6(files[2], scenario(game, True) + layer) + bytes(4)
    (folder / "scr.arc").write_bytes(arc)


def run(binary):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for fixture in [classic, modern]:
            game = root / fixture.__name__
            game.mkdir()
            fixture(game)
            cmd = [binary, "play", game]
            plan = json.loads(subprocess.check_output([*cmd, "--detect-only"]))
            assert plan["engine"] == "KaGuYa"
            assert plan["project"]["canvas"] == ([640, 480] if fixture == classic else [1024, 600])
            play = [*cmd, "--headless", "--no-audio", "--data-dir", root / "state"]
            result = json.loads(subprocess.check_output([*play, "--frames", "2000"]))["runtime"]
            vm = result["sessions"][0]
            if fixture == classic:
                assert vm["native"]["focus"] == 13 and vm["yield"] == "Halted", vm
            else:
                assert vm["native"]["choices"] == 2, vm
                assert result["engine"]["layers"]["clients"]["1"]["2"]["paint"]["text"] == "North"
                track = root / "events.json"
                track.write_text(json.dumps([{"frame": 2000, "pressed": ["down"]},
                                             {"frame": 2010, "pressed": ["enter"]}]))
                result = json.loads(subprocess.check_output(
                    [*play, "--frames", "2200", "--input-track", track]))["runtime"]
                assert result["sessions"][0]["native"]["text_offset"] == 2, result["sessions"][0]
                layers = result["engine"]["layers"]["clients"]["1"]
                assert layers["3"]["paint"]["text"] == "Reached"
                assert layers["1"]["rect"] == [15, 26, 1, 1], layers["1"]
                assert layers["1"]["paint"]["asset"].endswith(("face/0.png", "face/1.png"))
                track.write_text(json.dumps([{"frame": 2000, "pressed": ["mouse_left"],
                                              "pointer": [512, 264]}]))
                result = json.loads(subprocess.check_output(
                    [*play, "--frames", "2200", "--input-track", track]))["runtime"]
                vm = result["sessions"][0]
                assert vm["yield"] == "Halted" and vm["native"]["choices"] == 0, vm
            print(fixture.__name__, "ok")


if __name__ == "__main__":
    run(sys.argv[1])
