# SPDX-License-Identifier: MPL-2.0
"""NekoSDK ADVScript2 flow 2, title controls, Load and Config through desktop play."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from PIL import Image

from neko_mask import node, words


def game_files(root):
    # No player DLLs, saves or original artwork. Atlas rows use primary colors
    # so the click target, disabled state and checkbox can be read back.
    for folder in ("cfg", "flow", "obj"):
        (root / folder).mkdir(parents=True, exist_ok=True)
    (root / "cfg/init.ini").write_bytes(
        b"WindowWidth 1280\nWindowHeight 720\nFirstFlow Flow\\return.txt\n")
    (root / "flow/return.txt").write_bytes(
        b"NEKOSDK_ADVSCRIPT2\0" + words(1) + node(1, 2))
    (root / "flow/not-the-entry.txt").write_bytes(
        b"NEKOSDK_ADVSCRIPT2\0" + words(1) + node(1, 999))
    art = {
        "c000_000": (1280, 1381), "d001_000": (800, 300), "d002_000": (1280, 296),
        "d004_000": (1620, 250), "d004_001": (160, 200), "d008_000": (128, 175),
        "b002_000": (1280, 200), "b001_000": (1280, 45), "d006_000": (500, 60),
        "d007_000": (400, 230), "k000_000": (500, 480), "b004_000": (400, 230),
        "k001_000": (324, 120), "d005_000": (1280, 500), "d008_001": (1280, 50),
        "e000_000": (1280, 720), "e000_001": (1280, 720), "e002_000": (1280, 720),
        "e003_000": (215, 196), "e001_000": (550, 440), "e005_000": (4176, 560),
        "e006_001": (34, 18), "e006_000": (180, 23), "e007_001": (12, 15),
        "e007_002": (9, 15), "e007_003": (7, 15), "e004_000": (163, 720),
        "e004_001": (1602, 240),
        "j002_000": (1280, 627), "j003_000": (900, 531), "j000_000": (1280, 92),
        "j001_000": (630, 300), "j001_001": (465, 90), "j005_006": (1552, 105),
    }
    for name, (w, h) in art.items():
        image = Image.new("RGB", (w, h), (21, 21, 21))
        if name == "e002_000":
            (root / "obj/e002_000.alp").write_bytes(bytes(w * h))
        if name == "e006_000":
            for i in range(10):
                image.paste((i * 25, 0, 0), (18 * i, 0, 18 * i + 18, h))
        if name in ("d004_000", "j005_006", "e001_000", "e005_000", "e004_001"):
            for row, color in enumerate(("red", "blue", "lime", "yellow", "magenta")):
                image.paste(color, (0, h * row // 5, w, h * (row + 1) // 5))
        image.save(root / "obj" / (name + ".bmp"))


def play(player, root, game, name, events, checks):
    run = root / name
    run.mkdir()
    track = run / "mouse.json"
    png = run / "result.png"
    track.write_text(json.dumps([
        dict(frame=i, pressed=["mouse_left"], pointer=[x, y]) for i, x, y in events]))
    result = subprocess.run(
        [player, "play", game, "--headless", "--no-audio", "--input-track", track,
         "--frames", str(events[-1][0] + 55), "--data-dir", run / "data", "--capture", png],
        env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "2"},
        capture_output=True, timeout=45)
    (run / "play.log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-900:]
    report = json.loads(result.stdout.splitlines()[-1])
    assert not report["window_created"] and not report["audio_emitted"]
    assert report["runtime"]["sessions"][0]["engine"] == "nekosdk"
    with Image.open(png) as frame:
        assert frame.size == (1280, 720)
        for xy, rgb in checks:
            actual = frame.getpixel(xy)[:3]
            assert actual == rgb, (name, xy, rgb, actual)
    print("NekoSDK title", name, "passed")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("player", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=True)
    player = args.player.resolve()
    with tempfile.TemporaryDirectory(dir=root) as temp:
        game = Path(temp)
        game_files(game)
        disabled = [(120, 766, 459)]
        title = [((766, 459), (255, 0, 255)), ((360, 459), (255, 0, 0))]
        play(player, root, game, "disabled", disabled, title)
        load = [(120, 560, 459), (280, 220, 165)]
        play(player, root, game, "empty", load,
             [((220, 165), (255, 0, 255)), ((443, 650), (0, 255, 0)),
              ((1140, 55), (255, 0, 255)), ((93, 114), (25, 0, 0))])
        second = load + [(320, 495, 646)]
        play(player, root, game, "second", second,
             [((495, 646), (255, 255, 0)), ((93, 114), (225, 0, 0))])
        history = second + [(360, 990, 645)]
        play(player, root, game, "history", history,
             [((990, 645), (255, 255, 0)), ((93, 114), (25, 0, 0))])
        play(player, root, game, "pop", history + [(400, 1140, 632)], title)
        toggle = disabled + [(145, 565, 573), (275, 98, 349)]
        play(player, root, game, "toggle", toggle,
             [((98, 349), (0, 0, 255)), ((98, 398), (0, 255, 0))])
        undo = toggle + [(285, 1020, 158)]
        play(player, root, game, "undo", undo, [((98, 349), (0, 255, 0))])
        play(player, root, game, "back", undo + [(300, 1020, 239)], title)


if __name__ == "__main__":
    main()
