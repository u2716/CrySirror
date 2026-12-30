# SPDX-License-Identifier: MPL-2.0
"""Opt-in replay of unmodified Director test movies through the desktop host."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from PIL import Image


def replay(player, movie, root, events, frames):
    track = root / "input.json"
    track.write_text(json.dumps(events), encoding="utf8")
    capture = root / (movie.name + ".png")
    raw = subprocess.check_output([
        player, "play", movie, "--headless", "--no-audio", "--frames", str(frames),
        "--input-track", track, "--capture", capture, "--data-dir", root / "data",
    ], env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, timeout=90)
    report = json.loads(raw.splitlines()[-1])
    assert not report["window_created"] and not report["audio_emitted"]
    state = report["runtime"]["sessions"][0]["native"]
    assert capture.read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
    print(movie.parent.name, movie.name, state["frame"], state["handlers"], flush=True)
    return state


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("movies", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        state = replay(args.player, args.movies / "D4-win/clickon.dir", root, [
            {"frame": 18, "pressed": ["mouse_left"], "pointer": [100, 36]},
            {"frame": 28, "pressed": ["mouse_left"], "pointer": [450, 67]},
        ], 35)
        with Image.open(root / "clickon.dir.png") as image:
            assert image.size == (688, 500)
            rgb = image.convert("RGB")
            assert rgb.getpixel((100, 36)) == rgb.getpixel((450, 67)) == (0, 0, 0)
            assert rgb.getpixel((250, 36)) == (255, 255, 255)
        assert state["sprites"] == 2 and state["click_on"] == 2
        assert "sprite 1" in state["put"] and "sprite 2" in state["put"]
        assert state["put"].index("sprite 1") < state["put"].index("sprite 2")
        state = replay(args.player, args.movies / "D4-mac/oval-sizes.dir", root, [], 35)
        assert state["sprites"] == 24 and state["paused"] and state["frame"] == 1
        with Image.open(root / "oval-sizes.dir.png") as image:
            assert image.size == (512, 342)
            rgb = image.convert("RGB")
            assert rgb.getpixel((154, 38)) == (0, 0, 0)
            assert rgb.getpixel((112, 7)) == (255, 255, 255)
        state = replay(args.player, args.movies / "D4-mac/marker-jumps.dir", root, [], 200)
        assert state["frames"] == 20 and state["sprites"] == 1
        assert state["paused"] and state["put"][-1] == "end"
        (log,) = (root / "data").rglob("director-*-events.txt")
        steps = [line for line in log.read_bytes().split(b"\r") if line.startswith(b"step ")]
        assert [int(line.split()[1]) for line in steps] == list(range(1, 36))
        assert steps[0] == b"step 1 arrived at 10" and steps[-1] == b"step 35 arrived at 1"
        with Image.open(root / "marker-jumps.dir.png") as image:
            # Frame 1 places the registration point at (40, 70).
            rgb = image.convert("RGB")
            assert rgb.getpixel((40, 70)) == (0, 0, 0)
            assert rgb.getpixel((160, 70)) == (255, 255, 255)


        state = replay(args.player, args.movies / "D5-win/clickon.dir", root, [
            {"frame": 18, "pressed": ["mouse_left"], "pointer": [100, 50]},
            {"frame": 28, "pressed": ["mouse_left"], "pointer": [225, 175]},
        ], 35)
        assert state["click_on"] == 2
        assert state["put"].index("sprite 1") < state["put"].index("sprite 2")
        with Image.open(root / "clickon.dir.png") as image:
            rgb = image.convert("RGB")
            assert rgb.size == (512, 384)
            assert rgb.getpixel((100, 50)) == (0, 0, 0)
            assert rgb.getpixel((225, 175)) == (204, 153, 102)
        state = replay(args.player, args.movies / "D4-win/editable-d4.dir", root, [], 35)
        assert "editable 111" in state["put"]
        with Image.open(root / "editable-d4.dir.png") as image:
            assert image.convert("L").crop((20, 20, 120, 45)).getextrema()[0] < 100
        for version in ["D5-mac", "D6-mac"]:
            state = replay(args.player, args.movies / version / "oval-sizes.dir", root, [], 660)
            assert state["sprites"] == 24 and state["paused"]
        state = replay(args.player, args.movies / "D5-mac/marker-jumps.dir", root, [], 200)
        assert state["paused"] and state["put"][-1] == "end"
        for version in ["D4-mac", "D5-mac", "D6-mac"]:
            state = replay(args.player, args.movies / version / "shape-borders.dir", root, [], 45)
            assert state["sprites"] == 24
            ref = args.movies / "reference" / version / "shape-borders.dir-1.png"
            with Image.open(root / "shape-borders.dir.png") as capture, Image.open(ref) as original:
                rgb, expected = capture.convert("RGB"), original.convert("RGB")
                assert rgb.size == expected.size
                # Horizontal stripes and a one-pixel border share stage coordinates.
                for xy in [(14, 209), (14, 210), (53, 214), (54, 214)]:
                    assert rgb.getpixel(xy) == expected.getpixel(xy), (version, xy)
        for version in ["D4-mac", "D5-mac"]:
            state = replay(args.player, args.movies / version / "release-over-sprite.dir", root, [
                {"frame": 18, "pressed": ["mouse_left"], "pointer": [60, 70]},
                {"frame": 26, "pressed": ["mouse_left"], "pointer": [180, 70]},
            ], 35)
            assert state["put"] == ["sprite 1 mouseDown 1", "sprite 1 mouseUp 1",
                                    "cast 2 mouseDown 2", "cast 2 mouseUp 2"], state
        state = replay(args.player, args.movies / "D4-mac/play-return.dir", root, [], 95)
        assert "1:6 2:5 3:6 " in state["put"]
        state = replay(args.player, args.movies / "D4-mac/start-movie.dir", root, [], 175)
        assert state["frame"] == 2 and state["handlers"] >= 3, state
        for version in ["D4-mac", "D5-mac"]:
            path = Path(version) / "sprite-hit.dir"
            state = replay(args.player, args.movies / path, root, [], 60)
            ref = args.movies / "reference" / path.with_suffix(".dir.txt")
            assert ref.read_text().strip() == "\n".join(f'-- "{s}"' for s in state["put"]), path
        state = replay(args.player, args.movies / "D4-mac/picture-with-bitmaps.dir", root, [], 25)
        assert state["sprites"] == 2
        with Image.open(root / "picture-with-bitmaps.dir.png") as image:
            rgb = image.convert("RGB")
            for xy, color in [((50, 50), (255, 0, 0)), ((200, 30), (0, 0, 0)),
                              ((320, 25), (0, 0, 255)), ((158, 158), (0, 0, 0)),
                              ((270, 158), (255, 255, 255))]:
                assert rgb.getpixel(xy) == color, (xy, rgb.getpixel(xy))
        tempo = args.movies / "D4-mac/tempo.dir"
        state = replay(args.player, tempo, root, [], 2750)
        assert state["frame"] == 47, state
        state = replay(args.player, tempo, root,
                       [{"frame": 2750, "pressed": ["mouse_left"], "pointer": [8, 8]}], 2800)
        assert state["frame"] == 48, state
        palette = args.movies / "D5-win/palette_duplication_test_d5.dir"
        state = replay(args.player, palette, root, [
            {"frame": 60, "pressed": ["mouse_left"], "pointer": [220, 338]},
            {"frame": 80, "pressed": ["mouse_left"], "pointer": [220, 311]},
        ], 150)
        assert state["frame"] == 3 and state["click_on"] == 2, state
        (saved,) = (root / "data").rglob("director-*-movie.dir")
        assert saved.read_bytes().startswith(b"XFIR")
        assert saved.stat().st_size > palette.stat().st_size
        loaded = replay(args.player, saved, root, [], 90)
        assert loaded["frame"] == 3 and loaded["sprites"] == state["sprites"]
        profiles = ["D6-win", "D6-mac", "D7-mac", "D8-mac", "D8.5-mac",
                    "D8-win", "D8.5-win", "D10-win"]
        for version in profiles:
            for name in ["frame-events", "begin-end-sprite", "handler-scope", "put-variable", "do-case", "loose-scripts", "text-order", "field-box", "sprite-hit"]:
                if version in profiles[-3:] and name != "frame-events":
                    continue
                path = Path(version) / (name + ".dir")
                run = root / version / name
                run.mkdir(parents=True)
                state = replay(args.player, args.movies / path, run, [], 720 if name == "loose-scripts" else 240 if name in {"text-order","field-box","sprite-hit"} else 95)
                (log,) = (run / "data").rglob("director-*-events.txt")
                text = log.read_text(encoding="mac_roman")
                reference = args.movies / "reference" / path.with_suffix(".dir.txt")
                assert reference.read_text().strip() == f'-- "{text}"', path
                if name == "frame-events":
                    assert state["handlers"] == 87


if __name__ == "__main__":
    main()
