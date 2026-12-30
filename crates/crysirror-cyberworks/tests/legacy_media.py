# SPDX-License-Identifier: MPL-2.0
"""Ordinary WMA and MPEG through the known M VM. No 2005 IDs are assumed."""

import json
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

from player import check_impulse, cmd, observe


def run(player, root, commands, *, movie=None):
    assets = root / "assets"
    (assets / "script").mkdir(parents=True, exist_ok=True)
    (assets / "script" / "0.dat").write_bytes(b"".join(commands))
    canvas = [320, 240]
    config = dict(scripts="script", audio="bgm", canvas=canvas, movies=[movie] if movie else [])
    client = dict(name="test", adapter="cyberworks", game="media-test", config=config)
    project = dict(schema=2, name="media-test", content_revision="1", canvas=canvas,
                   assets="assets", clients=[client])
    path = root / "project.json"
    path.write_text(json.dumps(project))
    result = subprocess.run([
        player, "trace", path, "--frames", "12000", "--data-dir", root / "state",
    ], text=True, capture_output=True, timeout=60)
    assert result.returncode == 0, result.stderr[-1200:]
    state = observe(result.stdout)
    assert state["steps"] == len(commands), state
    return result.stdout


def mpeg(player, root):
    assets = root / "assets"
    assets.mkdir(exist_ok=True)
    for codec in ["mpeg1video", "mpeg2video"]:
        path = assets / f"{codec}.mpg"
        subprocess.run([
            "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
            "color=c=red:s=160x120:r=25:d=0.4", "-an", "-c:v", codec, "-f", "mpeg", path,
        ], check=True, timeout=30)
        # Movie::update requires a published picture before ordinary completion.
        run(player, root, [cmd(72, 0, 0), cmd(71)], movie=path.name)
        print(f"{codec} completed")


def plain_wma(path, codec, channels, impulse):
    # No file extension hint is available for a numeric M VM audio member.
    pcm = bytearray(22050 * channels * 2)
    if impulse:
        struct.pack_into("<h", pcm, (8192 * channels + channels - 1) * 2, 24000)
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-f", "s16le", "-ar", "44100", "-ac",
        str(channels), "-i", "pipe:0", "-c:a", codec, "-b:a", "128k", "-f", "asf", path,
    ], input=pcm, check=True, timeout=30)


def wma(player, root):
    bgm = root / "assets" / "bgm"
    bgm.mkdir(parents=True, exist_ok=True)
    plain_wma(bgm / "1.dat", "wmav2", 1, False)
    silent = run(player, root, [cmd(46, 1), cmd(31, 1500), cmd(71)])
    stats = json.loads(silent)["runtime"]["channel_audio"]
    assert stats["peak"] == 0 and stats["rejected"] == 0, stats
    for number, codec, channels in [(2, "wmav1", 1), (3, "wmav2", 2)]:
        plain_wma(bgm / f"{number}.dat", codec, channels, True)
        # Hold the looping music channel beyond the half-second clip's EOF.
        output = run(player, root, [cmd(44, number), cmd(31, 1500), cmd(45), cmd(71)])
        check_impulse(output)
        print(f"{codec} {channels}ch impulse reached the offline mixer")


if __name__ == "__main__":
    with TemporaryDirectory() as path:
        mpeg(sys.argv[1], Path(path))
        wma(sys.argv[1], Path(path))
