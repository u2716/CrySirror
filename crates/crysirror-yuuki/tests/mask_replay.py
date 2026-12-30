# SPDX-License-Identifier: MPL-2.0
"""Compare the desktop player's mask pixels with Yuuki!Novel's integer tables."""
import argparse
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

from PIL import Image

OLD = (81, 161, 241)
NEW = (239, 33, 97)
STRIPS = [(i, i, i) for i in (0, 255, 96, 128, 159, 160)] + [(0, 128, 255), (255, 128, 0)]


def project(root, version, load):
    def field(data):
        return struct.pack("<I", len(data)) + data

    folder = root / "TrAnS" / "Mix"
    folder.mkdir(parents=True)
    # One strip per LUT boundary, including two non-grey RGB probes.
    row = b''.join(bytes(rgb) * 80 for rgb in STRIPS)
    rule = Image.frombytes("RGB", (640, 480), row * 480)
    rule.save(folder / ("Rule File.PNG" if load else "Rule File.BMP"))
    if load:
        Image.new("RGB", (640, 480), NEW).save(root / "new.bmp")
        change = '.GraphLoad new.bmp "@mix\\Rule File" 37 320'
    else:
        change = '.GraphFill 239 33 97 100 "@mix\\Rule File.jpg" 64'
    script = f".GraphFill 81 161 241 100 NONE 1\r\n.Wait 96\r\n{change}\r\n.Wait 1600\r\n@"
    header = bytearray(2487 + (version >= 8))
    header[:20] = b"\x13YuukiNovel WorkFile"
    header[33] = version
    header[45:49] = b"\x03one"
    struct.pack_into("<I", header, 2366, 320)
    header[2376] = 20
    header[2385:2388] = bytes([255]) * 3
    node = field(b"one") + bytes(8) + field(script.encode("cp932")) + b"\x02" + bytes(18 * 8)
    (root / "story.yne").write_bytes(header + bytes(8 if version == 9 else 0) + struct.pack("<ii", 0, 1) + node)


def expected(version, percent, rgb, feather):
    if percent < 0:
        return OLD
    if percent >= 100:
        return NEW
    phase = percent * (256 + feather) // 100
    result = []
    for old, new, byte in zip(OLD, NEW, rgb if version == 7 else [rgb[2]] * 3):
        w = min(255, max(0, (byte + feather - phase) * 256 // feather))
        if version == 7:
            result.append(old * w // 256 + new * (256 - w) // 256)
        else:
            result.append((old * w + new * (256 - w)) // 256)
    return tuple(result)


def replay(player, version, load):
    with tempfile.TemporaryDirectory(prefix="yuuki-mask-") as tmp:
        root = Path(tmp)
        project(root / "game", version, load)
        track = root / "input.json"
        track.write_text(json.dumps([{"frame": 16, "pressed": ["enter"]}]))
        frames = [20, 22, 23, 24, 28, 33, 38, 42, 43, 46]
        env = {**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1",
               "CRYSIRROR_HEADLESS_CAPTURE_AT": ",".join(map(str, frames))}
        result = subprocess.check_output(
            [player, "play", root / "game", "--headless", "--no-audio", "--frames", "50",
             "--capture", root / "shot.png", "--input-track", track, "--data-dir", root / "data"],
            env=env, timeout=45)
        report = json.loads(result.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        op = "GraphLoad" if load else "GraphFill"
        feather = 37 if load else 64
        for frame in frames:
            with Image.open(root / f"shot-{frame:06d}.png") as image:
                tick = frame - 23
                for row in (240, 241):
                    pixels = [image.getpixel((40 + 80 * i, row))[:3] for i in range(len(STRIPS))]
                    # v8 writes only one field per update until the final copy.
                    previous = version >= 8 and 0 <= tick < 20 and tick % 2 != row % 2
                    reference = [expected(version, (tick - previous) * 5, rgb, feather) for rgb in STRIPS]
                    assert pixels == reference, (version, op, frame, row, pixels, reference)
        print(f"v{version} {op} matched {len(frames) * len(STRIPS) * 2} pixel probes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    args = parser.parse_args()
    for revision in (7, 8, 9):
        for graph_load in (False, True):
            replay(args.player.resolve(), revision, graph_load)
