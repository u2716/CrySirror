# SPDX-License-Identifier: MPL-2.0
"""Run original-layout synthetic Alpha 1 and WorkFile 1–6 charts via desktop play."""
import argparse
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import wave

from PIL import Image


def field(text):
    content = text.encode("cp932")
    return struct.pack("<i", len(content)) + content


def project(root, revision):
    if revision:
        data = bytearray(struct.pack("<33piii", b"YuukiNovel WorkFile", revision, 5, 7))
        data += struct.pack("<256p256p256p256p256pi256pB", b"start", b"", b"", b"", b"", 0, b"", 0)
    else:
        data = bytearray(struct.pack("<ii", 5, 7))
    if revision >= 2:
        data += struct.pack("<256p256p256p4iBB3iB4i", b"Early", b"", b"", 0, 5, 1, 300,
                            0, 0, 0, 21, 0, 1, 0xffffff, 0, 255, 0xffff00)
    if revision >= 4:
        data += struct.pack("<33p33pii6x", b"NONE", b"NONE", 1, 300)
    if revision >= 6:
        data += b"\x02"
    if revision >= 5:
        data += struct.pack("<i", 101)
    if revision >= 3:
        data += struct.pack("<i", 1) + field("鍵") + struct.pack("<iii", 0, -5, 5)
        if revision >= 5:
            data += b"\x01"

    # Exercise the old effect remap (5 -> NONE), the eight-link table and
    # a conditional choice that is disabled until the counter is incremented.
    intro = ".GraphFill 19 37 57"
    if revision < 2:
        intro += " 100 NONE 1"
    if revision >= 3:
        intro += "\r\n.CounterPlus 鍵 1"
    intro += "\r\n.SoundPlay Bell.wav\r\n選択;"
    data += struct.pack("<i", 3)
    for name, body in [("start", intro), ("bad", "No@"),
                       ("end", ".GraphFill 47 79 95 100 NONE 1\r\nDone@")]:
        data += field(name) + bytes(8) + field(body)
        data += bytes([0 if name == "start" else 2])
        for slot in range(8):
            active = name == "start" and slot in (0, 7)
            gated = active and slot == 7 and revision >= 3
            data += bytes([active]) + field(("Next" if slot else "Back") if active else "")
            data += field(("end" if slot else "bad") if active else "")
            data += bytes([gated]) + field("鍵" if gated else "") + struct.pack("<i", 1)
    (root / ("Old.YNE" if revision else "Old.YNW")).write_bytes(data)
    with wave.open(str(root / "bell.WAV"), "wb") as wav:
        wav.setparams((1, 2, 22050, 0, "NONE", "NONE"))
        wav.writeframes(struct.pack("<4h", 10000, -10000, 5000, -5000) + bytes(4096))


def replay(player, revision):
    with tempfile.TemporaryDirectory(prefix="yuuki-early-") as tmp:
        root = Path(tmp)
        game = root / "game"
        game.mkdir()
        project(game, revision)

        def run(label, inputs):
            track = root / "track.json"
            track.write_text(json.dumps(inputs))
            output = root / f"{label}.png"
            result = subprocess.check_output(
                [player, "play", game, "--headless", "--no-audio", "--frames", "72",
                 "--input-track", track, "--capture", output, "--data-dir", root / "data"],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "2",
                     "CRYSIRROR_HEADLESS_CAPTURE_AT": "36"}, timeout=60)
            report = json.loads(result.splitlines()[-1])
            assert not report["window_created"] and not report["audio_emitted"]
            runtime = report["runtime"]
            state = runtime["sessions"][0]["native"]
            assert state["version"] == (revision or "alpha1") and state["nodes"] == 3, state
            return state, runtime["channel_audio"], Image.open(output).convert("RGB")

        state, audio, menu = run("save", [{"frame": 16, "pressed": ["enter"]},
                                          {"frame": 43, "pressed": ["f5"]}])
        assert state["bookmark"] and state["choices"] == 2 and state["text_runs"] == 1, state
        assert audio["peak"] > 0 and audio["rejected"] == 0, audio
        assert menu.getpixel((8, 8)) == (19, 37, 57)
        state, _, story = run("load", [{"frame": 16, "pressed": ["f9"]},
                                       {"frame": 44, "pressed": ["mouse_left"], "pointer": [320, 326]}])
        assert state["node"] == "end" and state["mode"] == "Click" and state["text_runs"] == 1, state
        assert story.getpixel((8, 8)) == (47, 79, 95)
        assert story.crop((26, 26, 100, 65)).getchannel("R").getextrema()[1] > 160
        assert Image.open(root / "load-000036.png").convert("RGB").tobytes() == menu.tobytes()
        print(revision or "alpha1", "menu + mixed effect + bookmark + click ->", state["node"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    binary = parser.parse_args().player.resolve()
    for version in range(7):
        replay(binary, version)
