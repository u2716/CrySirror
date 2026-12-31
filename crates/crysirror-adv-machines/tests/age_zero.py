# SPDX-License-Identifier: MPL-2.0
"""Retail SYS4415 regression. Only the input track and assertions live here."""
import argparse
import json
from pathlib import Path
import struct
import subprocess
import tempfile

from PIL import Image


def click(frame, x, y, button="mouse_left"):
    # Place the pointer before the click so the hover callback can run.
    for tick in range(frame - 10, frame + 17):
        event = {"frame": tick, "pointer": [x, y]}
        if frame <= tick < frame + 9:
            event["pressed"] = [button]
        yield event


def play(player, game, root, label, frames, track):
    inputs = root / (label + ".json")
    inputs.write_text(json.dumps(track))
    capture = root / (label + ".png")
    result = subprocess.run(
        [player, "play", game, "--headless", "--no-audio", "--frames", str(frames),
         "--input-track", inputs, "--data-dir", root / "qa", "--capture", capture],
        stdout=subprocess.PIPE, check=True, timeout=180)
    report = json.loads(result.stdout.splitlines()[-1])
    assert not report["window_created"] and not report["audio_emitted"]
    session = report["runtime"]["sessions"][0]
    assert session["engine"] == "arcgameengine"
    state = session["native"]
    print(label, state)
    with Image.open(capture) as image:
        assert image.size == (800, 600)
        return state, image.convert("RGB").tobytes()


def check_slot(root):
    folder = root / "qa/arcgameengine/local-installed/save"
    with (folder / "age-SAVE00.DAT").open("rb") as file:
        file.seek(0x124)
        magic = b"CrySirror-AGE-1\0"
        assert file.read(len(magic)) == magic
        size, = struct.unpack("<I", file.read(4))
        assert size <= 512 * 1024
        parent, terminal = json.loads(file.read(size))
        assert (parent["module"], parent["call"]) == (0, 7)
        assert (terminal["module"], terminal["boundary"]) == (40, 1)
        assert terminal["call"] is None and terminal["returns"] == [19]
    with Image.open(folder / "age-SAVE00.STH") as thumb:
        assert thumb.size == (160, 120)
        thumb.load()


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("player", type=Path)
    args.add_argument("game", type=Path)
    opt = args.parse_args()
    with (opt.game / "sys4ini.bin").open("rb") as file:
        assert file.read(7) == b"S4IC415"
    start = [{"frame": frame, "pressed": ["enter"]} for frame in (650, 1220)]
    story = [*start, *click(1820, 590, 95), {"frame": 3560, "pressed": ["enter"]}]
    save = [*story, *click(3830, 400, 300, "mouse_right"), *click(4030, 312, 388),
            *click(4270, 200, 48), *click(4470, 400, 300)]
    load = [*start, *click(1820, 590, 165), *click(2150, 200, 48), *click(2340, 400, 300)]
    with tempfile.TemporaryDirectory() as temp:
        base = (opt.player.resolve(), opt.game.resolve(), Path(temp))
        before, reference = play(*base, "story", 3810, story)
        assert (before["module"], before["pc"], before["lines"]) == (40, 3836, 2)
        assert before["waiting"]
        play(*base, "save", 4690, save)
        # A script may handle a failed save without exiting abnormally.
        check_slot(base[-1])
        restored, actual = play(*base, "load", 2890, load)
        assert (restored["module"], restored["pc"]) == (40, 3836)
        assert restored["waiting"]
        assert reference == actual, "second-line pixels changed after reload"
        direct, expected = play(*base, "direct", 4580,
                                [*story, {"frame": 3830, "pressed": ["enter"]}])
        advanced, actual = play(*base, "advance", 3660,
                                [*load, {"frame": 2910, "pressed": ["enter"]}])
        for result in (direct, advanced):
            assert (result["module"], result["pc"], result["waiting"]) == (40, 4469, True)
        assert expected != reference and expected == actual, "post-load frame mismatch"
        print("Slot 0 retained the dialogue, local call and both frames across a restart.")


if __name__ == "__main__":
    main()
