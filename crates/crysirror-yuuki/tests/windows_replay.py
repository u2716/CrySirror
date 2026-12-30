# SPDX-License-Identifier: MPL-2.0
"""Exercise the same synthetic revision 9 chart loose and inside a data-only PE."""
import argparse
from io import BytesIO
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

from PIL import Image


def field(s):
    data = s.encode("cp932")
    return struct.pack("<I", len(data)) + data


def chart():
    data = bytearray(2488)
    data[:20] = b"\x13YuukiNovel WorkFile"
    data[33] = 9
    data[45:49] = b"\x03one"
    data[2376] = 20
    data[2385:2388] = bytes([255]) * 3
    data[2397:2400] = bytes([255, 255, 20])
    data[2483] = 2
    data += struct.pack("<iii", 0, 0, 2)
    for key, name, vertical, horizontal, box in [
        ("本文", "Text", "BOTTOM", "RIGHT", (370, 392, 630, 470)),
        ("選択", "Menu", "TOP", "LEFT", (8, 12, 185, 100)),
    ]:
        data += field(key) + field(f"Art\\{name}.png") + field(vertical) + field(horizontal)
        data += struct.pack("<4i", *box)
    data += struct.pack("<i", 3)
    for key, body, mode in [
        ("one", ".WindowSet 本文\r\n.LinkWindowSet 選択\r\n.CharClear\r\nTest;", 0),
        ("bad", "wrong@", 2),
        ("two", ".WindowHide\r\n.LinkWindowDefault\r\nDone@", 2),
    ]:
        data += field(key) + bytes(8) + field(body) + bytes([mode])
        for i in range(8):
            enabled = mode == 0 and i < 2
            data += bytes([enabled]) + field(("First", "Second")[i] if enabled else "")
            data += field(("bad", "two")[i] if enabled else "") + bytes(9)
    return data


def package(files):
    pe = bytearray(1024)
    pe[:2] = b"MZ"
    struct.pack_into("<I", pe, 60, 128)
    struct.pack_into("<4sHH12xH2xH", pe, 128, b"PE\0\0", 332, 1, 224, 267)
    struct.pack_into("<8s8xII", pe, 376, b".text", 512, 512)
    pe += b"\x0cPackageFile2" + struct.pack("<h", len(files))
    payload = bytearray()
    for path, content in files.items():
        pe += struct.pack("<256pii", path.replace("/", "\\").encode("cp932"), len(payload), len(content))
        payload += content
    return pe + payload


def replay(player, packed):
    files = {"autorun.yne": chart()}
    for name, size, color in [("text", (280, 100), "red"), ("menu", (200, 110), "blue")]:
        buf = BytesIO()
        Image.new("RGB", size, color).save(buf, "PNG")
        files[f"art/{name}.PNG"] = buf.getvalue()
    with tempfile.TemporaryDirectory(prefix="yuuki-panel-") as tmp:
        root = Path(tmp)
        game = root / "game"
        game.mkdir()
        if packed:
            (game / "book.exe").write_bytes(package(files))
        else:
            for path, data in files.items():
                (game / path).parent.mkdir(exist_ok=True)
                (game / path).write_bytes(data)

        def run(label, events):
            track = root / "input.json"
            track.write_text(json.dumps(events))
            out = root / f"{label}.png"
            result = subprocess.check_output(
                [player, "play", game, "--headless", "--no-audio", "--frames", "70",
                 "--input-track", track, "--capture", out, "--data-dir", root / "data"],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "2",
                     "CRYSIRROR_HEADLESS_CAPTURE_AT": "40"}, timeout=45)
            report = json.loads(result.splitlines()[-1])
            assert not report["window_created"] and not report["audio_emitted"]
            return report["runtime"]["sessions"][0]["native"], Image.open(out).convert("RGB")

        state, before = run("save", [{"frame": 16, "pressed": ["enter"]},
                                     {"frame": 35, "pressed": ["f5"]}])
        assert state["bookmark"] and state["choices"] == 2 and state["text_runs"] == 1, state
        assert before.getpixel((639, 479)) == (255, 0, 0)
        assert before.getpixel((0, 0)) == (0, 0, 255)
        assert before.crop((370, 392, 430, 430)).getchannel("G").getextrema()[1] > 0
        state, after = run("load", [{"frame": 16, "pressed": ["f9"]},
                                    {"frame": 45, "pressed": ["mouse_left"], "pointer": [65, 49]}])
        assert state["node"] == "two" and state["mode"] == "Click", state
        assert after.getpixel((0, 0)) == after.getpixel((639, 479)) == (0, 0, 0)
        assert after.crop((26, 26, 90, 65)).getbbox()
        assert Image.open(root / "load-000040.png").convert("RGB").tobytes() == before.tobytes()
        print("PackageFile2" if packed else "WorkFile", "matched panels, text, bookmark, second-row click and hide")
        return before.tobytes(), after.tobytes()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    binary = parser.parse_args().player.resolve()
    assert replay(binary, False) == replay(binary, True)
