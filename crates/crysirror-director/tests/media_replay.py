# SPDX-License-Identifier: MPL-2.0
"""Exercise a self-authored MV93 projector with a sound cue and a linked video."""
import argparse
from pathlib import Path
from struct import pack, pack_into
import subprocess
import tempfile

from PIL import Image
from replay import replay


def movie(link=None, projector=True):
    settings = bytearray(80)
    for at, value in [(8, 120), (10, 160), (12, 1), (14, 2), (36, 0x45D), (54, 24)]:
        pack_into(">H", settings, at, value)
    # One persistent frame, sound 1 and a 96x64 digital video in channel 1.
    score = bytearray(20)
    pack_into(">II", score, 0, 50, 20)
    pack_into(">HHHH", score, 12, 4, 20, 50, 256)
    score.extend(pack(">HHHHHH", 30, 2, 6, 1, 18, 40))
    # Movie registration is centered, digital video uses the top left.
    y, x = (60, 80) if link else (28, 32)
    score.extend(pack(">BB4xHHHHH2x", 0, 16, 2, y, x, 64, 96))
    # Classic Sound Manager format 2. A short unpitched impulse, no music.
    snd = pack(">HHHHHI", 2, 0, 1, 0x8051, 0, 14)
    snd += pack(">IIIIIBB", 0, 800, 8000 << 16, 0, 0, 0, 60)
    snd += bytes([180, 76]) + bytes([128]) * 798
    name = link or b"test.mp4"
    info = pack(">I16xH5I", 20, 4, 0, 0, 0, 0, len(name) + 1)
    info += bytes([len(name)]) + name
    chunks = [
        (b"VWCF", settings),
        (b"VWSC", score),
        (b"CAS*", pack(">II", 3, 4)),
        (b"CASt", pack(">HIBB", 2, 0, 6, 0)),
        (b"CASt", pack(">HIBB", 2, len(info), 9 if link else 10, 0) + info),
        (b"snd ", snd),
        (b"KEY*", pack(">HHIIII4s", 12, 12, 1, 1, 5, 3, b"snd ")),
    ]
    # Absolute mmap offsets. No executable machine code.
    base = 96 if projector else 0
    header = bytearray(96)
    header[:2] = b"MZ"
    header[32:40] = b"PJ93" + pack("<I", base)
    n = len(chunks)
    data = bytearray(76 + 20 * n)
    data[:4] = b"RIFX"
    data[8:16] = b"MV93imap"
    pack_into(">I4xI", data, 16, 24, base + 44)
    pack_into(">4sIHHII", data, 44, b"mmap", 24 + n * 20, 24, 20, n, n)
    for i, (tag, content) in enumerate(chunks):
        pack_into(">4sII", data, 76 + i * 20, tag, len(content), base + len(data))
        data.extend(tag + pack(">I", len(content)) + content)
        if len(content) % 2:
            data.append(0)
    pack_into(">I", data, 4, len(data) - 8)
    return header + data + pack("<I", 32) if projector else data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        path = root / "projector.exe"
        path.write_bytes(movie())
        subprocess.run([
            "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
            "color=c=red:s=96x64:r=30:d=0.8", "-f", "lavfi", "-i",
            "color=c=blue:s=96x64:r=30:d=3", "-filter_complex",
            "concat=n=2:v=1:a=0", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            str(root / "test.mp4"),
        ], check=True)
        for frames, expected in [(30, 0), (120, 2)]:
            state = replay(args.player, path, root, [], frames)
            assert state["sprites"] == 1
            with Image.open(root / "projector.exe.png") as image:
                rgb = image.convert("RGB")
                assert rgb.size == (160, 120)
                assert rgb.getpixel((10, 10)) == (255, 255, 255)
                pixel = rgb.getpixel((80, 60))
                print(frames, pixel)
                assert pixel[expected] > 200 and pixel[2 - expected] < 40, pixel

        # Two links. Each timeline independently uses Score sound channel 1.
        # Nested movies are ordinary DIRs with zero-based mmap addresses.
        (root / "leaf.dir").write_bytes(movie(projector=False))
        (root / "middle.dir").write_bytes(movie(b"leaf.dir", projector=False))
        path.write_bytes(movie(b"middle.dir"))
        for frames, expected in [(45, 0), (120, 2)]:
            state = replay(args.player, path, root, [], frames)
            assert state["child"]["name"] == "middle.dir", state
            assert state["child"]["child"]["name"] == "leaf.dir", state
            with Image.open(root / "projector.exe.png") as image:
                rgb = image.convert("RGB")
                # The middle viewport includes (60,60), the leaf video does not.
                assert rgb.getpixel((60, 60)) == (255, 255, 255)
                pixel = rgb.getpixel((80, 60))
                print("nested", frames, pixel)
                assert pixel[expected] > 200 and pixel[2 - expected] < 40, pixel


if __name__ == "__main__":
    main()
