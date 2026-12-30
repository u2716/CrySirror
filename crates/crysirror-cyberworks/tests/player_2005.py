# SPDX-License-Identifier: MPL-2.0
"""Exercise both M ABIs through play, using only self-authored 22-byte DATs."""

import json
import os
import re
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

from legacy_media import plain_wma
from legacy_player import directory, entry, run_game
from player import address, check_impulse, cmd, image, layer, observe, probe_wave


SHOW = layer(0, 1, 1, 0, 9999, 1)
HIDE = layer(0, 0, 9999)
# One ordinary picture, no composites, one (x, y, z, reserved) point.
OLD_F0 = struct.pack("<8i", 1, 7, 0, 1, 40, 50, 2, 0)


def volume(game, index, rows):
    table, data = bytearray(), bytearray()
    for number, kind, raw in rows:
        assert len(kind) == 2
        table.extend(entry(number, len(data), raw, kind + bytes(4)))
        data.extend(raw)
    (game / f"Arc{index:02}.dat").write_bytes(directory(table, 8))
    (game / f"Arc{index + 3:02}.dat").write_bytes(data)


def scene(game, commands, table=OLD_F0):
    volume(game, 1, [(0, b"a0", b"".join(commands)), (9, b"f0", table)])


def fixture(game):
    (game / "Bgm").mkdir(parents=True)
    (game / "Media").mkdir()
    plain_wma(game / "Bgm" / "001.wma", "wmav2", 2, True)
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
        "color=c=red:s=160x120:r=25:d=0.4", "-an", "-c:v", "mpeg1video",
        "-f", "mpeg", game / "Media" / "OP.MPG",
    ], check=True, timeout=30)
    volume(game, 2, [(7, b"b\0", image()[5:])])
    # Each type has its own ordinal space. A missing optional file must
    # neither shift the next cue nor prevent the movie from being resolved.
    volume(game, 3, [
        (354, b"h0", b"bgm\\Missing.WMA"),
        (376, b"i0", b"Media\\Op.mpg\0"),
        (355, b"h0", b"bgm\\001.WMA"),
    ])
    scene(game, [SHOW, cmd(71)])


def detect(player, game, profile="2005", *, canvas=None):
    plan = json.loads(subprocess.check_output([player, "play", game, "--detect-only"], timeout=30))
    project = plan["project"]
    config = project["clients"][0]["config"]
    assert config["profile"] == profile, config
    if canvas is None:
        canvas = [800, 600] if profile == "2005" else [1280, 720]
    assert project["canvas"] == config["canvas"] == canvas, project
    assert config["layers"] == [9], config
    return config


def completed(player, game, state_dir, selectors, visible, *, impulse=False):
    run = run_game(player, game, state_dir)
    assert run.returncode == 0, run.stderr[-1200:]
    state = observe(run.stdout)
    assert state["selectors"] == selectors and state["visible"] == visible, state
    if impulse:
        check_impulse(run.stdout)
    return state


def project_block(*, extra_length=0):
    # Values are sums of chunks up to 200. AL deliberately resets its
    # accumulator, and GV precedes NV in the file but not in the VM.
    fields = [
        b"W:\xc8\xc8\xc8\x28", b"H:\xc8\xc8\x50", b"GV:\x0d", b"NV:\xc8\x11",
        b"AL:\x4f\xfa\x14", b"AT:\xc8\x80", b"AR:\xc8\xc8\xc8\x0c", b"AB:\xc8\xc8\x38", b"F:\x13",
    ]
    params = b"#" + b"\xc9".join(fields) + b"\xc9\xfe\n"
    title = b"Test"
    block = struct.pack("<I", len(title)) + title
    block += struct.pack("<I", len(params) + extra_length) + params
    return directory(block, 8)


def project_settings(player, root):
    game = root / "settings"
    game.mkdir()
    # The first b member is ID 7, not physical row zero or file ID zero.
    # c0 contributes a separate bank. No animation frame is requested.
    volume(game, 2, [(31, b"c0", struct.pack("<I", 1) + bytes(6)), (7, b"b\0", image()[5:])])
    table = struct.pack("<8i", 1, 0, 0, 1, 40, 50, 2, 0)
    scene(game, [cmd(77, 1), SHOW, cmd(71)], table)
    project = game / "Arc00.dat"
    project.write_bytes(project_block() + bytes(8))
    config = detect(player, game, canvas=[640, 480])
    assert config["variable_banks"] == [217, 13], config
    assert config["message_layout"] == [20, 328, 592, 128, 19], config
    assert config["media_ids"]["pictures"] == [7] and config["sprites"] == [31], config
    state = completed(player, game, root / "configured", [1], 1)
    assert 77 in state["commands"], state

    # Both the inner field and the outer packed extent must fit their block.
    # Invalid optional settings fall back without losing the 2005 layer ABI.
    scene(game, [SHOW, cmd(71)], table)
    for label, data in [
        ("overlong", project_block(extra_length=1) + bytes(8)),
        ("truncated", project_block()[:-1]),
    ]:
        project.write_bytes(data)
        config = detect(player, game)
        assert config["variable_banks"] is None and config["message_layout"] is None, config
        completed(player, game, root / label, [1], 1)
    print("Arc00 settings, invalid length fallback and mixed c0/b bank indexing passed")


def sprites(player, root):
    game = root / "sprites"
    game.mkdir()
    # Only the second f0 bank is present. Its c0 slot is independent of the
    # absolute member ID, and animation frame numbers index the b bank.
    anim = bytes([2, 0, 0, 0, 255, 0, 0, 255, 20, 0, 255, 1, 0, 255, 30, 0])
    volume(game, 2, [(31, b"c0", anim), (7, b"b\0", image()[5:]),
                     (15, b"b\0", image(True)[5:])])
    table = struct.pack("<8i", 0, 1, 0, 1, 20, 30, 1, 0)
    scene(game, [SHOW, cmd(31, 90), HIDE, cmd(71)], table)
    config = detect(player, game)
    assert config["sprites"] == [31] and config["media_ids"]["pictures"] == [7, 15]
    completed(player, game, root / "sprite-play", [0, 1], 0)
    # Exercise the 2005-only display list, both animated layer selectors
    # and both transition commands through the normal host.
    motion = struct.pack("<12i", 1, 0, 0, 2, 20, 30, 1, 0, 100, 120, 2, 0)
    scene(game, [
        cmd(12, 0, 10, 20, 1), cmd(14), cmd(25, 0), cmd(26), cmd(15, 0),
        cmd(20, 0, 20, 30, 2), cmd(14), cmd(31, 100), cmd(27, 0),
        SHOW, layer(0, 3, 1, 0, 1, 60), cmd(31, 100),
        cmd(112, 20, 30, 40, 50, 1500), cmd(113, 0, 0),
        layer(0, 2, 1, 1, 0, 60), cmd(31, 100), HIDE, cmd(71),
    ], motion)
    state = completed(player, game, root / "display-list", [0, 1, 2, 3], 0)
    assert {12, 14, 15, 20, 25, 26, 27, 112, 113} <= set(state["commands"]), state
    print("2005 display list, c0 loop, four layer selectors and both transitions passed")
    # Reject an invalid second frame before committing the first one.
    bad = anim[:11] + bytes([2]) + anim[12:]
    volume(game, 2, [(31, b"c0", bad), (7, b"b\0", image()[5:])])
    run = run_game(player, game, root / "sprite-missing")
    assert run.returncode and "invalid c0 image 2" in run.stderr, run.stderr[-1200:]


def retained_bank_on_close(player, root):
    game = root / "lifecycle"
    game.mkdir()
    (game / "Arc00.dat").write_bytes(project_block() + bytes(8))
    # NV ends at 217. The next 13 variables are retained on a clean exit.
    local, retained = address(217), address(218)
    for label, host_close in [("quit", False), ("window", True)]:
        state_dir = root / label
        tail = cmd(50, 3, 3, 3) if host_close else cmd(71)
        scene(game, [cmd(43, -1), cmd(3, local, 12), cmd(3, retained, 23), tail])
        env = os.environ.copy()
        if host_close:
            env["CRYSIRROR_HEADLESS_CLOSE_FRAME"] = "1000"
        run = subprocess.run([player, "play", game, "--headless", "--frames", "5000",
                              "--data-dir", state_dir], env=env, capture_output=True, text=True,
                             timeout=120)
        assert run.returncode == 0, run.stderr[-1200:]
        assert observe(run.stdout)["halted"]
        assert len(list(state_dir.rglob("cyberworks-v1-system.json"))) == 1
        trap = cmd(2, 999)
        scene(game, [cmd(43, -1), cmd(8, retained, ord("="), 23, 1), cmd(9, 1), trap, cmd(10, 1),
                     cmd(8, local, ord("="), 0, 2), cmd(9, 2), trap, cmd(10, 2), cmd(71)])
        completed(player, game, state_dir, [], 0)
    print("2005 system variables survived game quit and host close without retaining NV")


def saves(player, root):
    # Resume in another process after the save instruction. Reaching the
    # call to the absent scene means that the load fell through instead.
    game = root / "slots"
    game.mkdir()
    track = root / "accept.json"
    track.write_text(json.dumps([dict(frame=1000, pressed=["enter"])]))
    value, result = address(1), address(2)
    trap = cmd(2, 999)
    checks = [cmd(8, value, ord("="), 42, 1), cmd(9, 1), trap, cmd(10, 1), cmd(71)]
    for name, save, load in [
        ("quick", cmd(85), cmd(86)),
        ("manual", cmd(63, result), cmd(64, result)),
    ]:
        state_dir = root / name
        def run(rows):
            scene(game, rows)
            proc = subprocess.run([
                player, "play", game, "--headless", "--data-dir", state_dir,
                "--input-track", track, "--frames", "6000",
            ], text=True, capture_output=True, timeout=120)
            assert proc.returncode == 0, (name, proc.stderr[-1200:])
            return observe(proc.stdout)
        run([cmd(43, -1), cmd(3, value, 42), save, *checks])
        files = list(state_dir.rglob("cyberworks-v1-*.sav"))
        assert len(files) == 1 and files[0].name == "cyberworks-v1-slot-00.sav", files
        raw = files[0].read_bytes()
        length = struct.unpack_from("<I", raw, 12)[0]
        assert re.fullmatch(rb"\d{4},\d\d/\d\d \d\d:\d\d", raw[16:16+length]), raw[:40]
        state = run([cmd(43, -1), load, trap, *checks])
        assert state["loads"] == 2, state
    print("2005 manual and quick saves restored variables and PC across processes")


def short_audio(player, root):
    game = root / "short-audio"
    game.mkdir()
    quiet, impulse = probe_wave(silent=True), probe_wave()
    # Both spellings occupy the same bank in directory order, independent
    # of the numeric file IDs. Only the requested member has a nonzero PCM.
    for label, rows, commands, voices, effects in [
        ("voice", [(91, b"k0", quiet), (93, b"j0", quiet), (90, b"j\0", impulse)],
         [cmd(43, 1)], [93, 90], [91]),
        # No two-character type can trigger bank detection here. The first
        # unavailable effect must keep its slot without blocking the second.
        ("effect", [(92, b"k\0", b"bad"), (90, b"j\0", quiet), (47, b"k\0", impulse)],
         [cmd(43, -1), cmd(46, 1)], [90], [92, 47]),
    ]:
        volume(game, 3, rows)
        scene(game, [*commands, cmd(31, 250), cmd(71)])
        config = detect(player, game)
        assert config["audio"] == "cyber-audio", config
        assert config["media_ids"]["voice"] == voices, config
        assert config["media_ids"]["effects"] == effects, config
        state = completed(player, game, root / label, [], 0, impulse=True)
        assert state["sounds"] == 1, state

    # The 2018 one-shot compatibility policy must not change the old ABI.
    scene(game, [cmd(43, -1), cmd(46, 0), cmd(71)])
    unavailable = run_game(player, game, root / "old-unavailable")
    assert unavailable.returncode and "Cyberworks audio member" in unavailable.stderr, unavailable.stderr[-1200:]

    # A printable second byte is part of the type, never padding.
    volume(game, 3, [(90, b"jX", impulse), (47, b"kX", impulse)])
    assert detect(player, game)["audio"] is None
    print("Short j/k voice and effect banks preserved ordinals and emitted PCM")


def exercise(player, root):
    game = root / "game"
    fixture(game)
    config = detect(player, game)
    assert config["music_paths"] == ["bgm/Missing.WMA", "Bgm/001.wma"], config
    assert config["movies"] == ["Media/OP.MPG"], config
    completed(player, game, root / "show", [1], 1)
    # M#72 mode zero must publish a picture and finish without skip input.
    scene(game, [SHOW, cmd(44, 1), cmd(31, 1500), cmd(45), cmd(72, 0, 0), HIDE, cmd(71)])
    state = completed(player, game, root / "media", [0, 1], 0, impulse=True)
    assert state["commands"] == [31, 44, 45, 71, 72] and state["sounds"] == 1, state
    print("2005 layer show/hide, external WMA impulse and MPEG playback passed")

    # A call-only bootstrap need not contain a distinctive operand itself.
    volume(game, 1, [(0, b"a0", cmd(2, 13) + cmd(71)), (9, b"f0", OLD_F0),
                     (13, b"a0", cmd(43, -1) + cmd(54))])
    detect(player, game)
    completed(player, game, root / "bootstrap", [], 0)
    # Neither the directory format nor h0/i0 paths identify a script ABI.
    # Shared commands alone must not opt into the short layer grammar.
    scene(game, [cmd(71)])
    detect(player, game, "2018")
    completed(player, game, root / "shared", [], 0)
    modern = struct.pack("<13i", 1, 7, 0, 0, 1, 40, 50, 2, 0, 0, 0, 0, 0)
    scene(game, [layer(0, 1, 0, 1, 0, 9999, 1), layer(0, 0, 9999, 1), cmd(71)], modern)
    detect(player, game, "2018")
    completed(player, game, root / "modern", [0, 1], 0)
    print("Shared and 2018-specific scenarios stayed on the 2018 ABI")

    # An unsafe optional path must not be exposed by detection. Actually
    # request the cue as well, with no packed sound bank to fall back to.
    for kind, path, op, error in [
        (b"h0", b"..\\001.wma", cmd(44, 0), "missing h0 music cue 0"),
        (b"i0", b"C:\\Op.mpg", cmd(72, 0, 0), "no path for movie 0"),
    ]:
        volume(game, 3, [(354, kind, path)])
        scene(game, [SHOW, op, cmd(71)])
        config = detect(player, game)
        assert (config["music_paths"], config["movies"]) == (([""], []) if kind == b"h0" else ([], [""])), config
        run = run_game(player, game, root / kind.decode())
        assert run.returncode and error in run.stderr, run.stderr[-1200:]
    volume(game, 3, [
        (351, b"h0", b"..\\bad.wma"), (352, b"i0", b"C:\\bad.mpg"),
        (353, b"i0", b"Media\\OP.mpg"), (354, b"h0", b"bgm\\001.WMA"),
    ])
    scene(game, [SHOW, cmd(44, 1), cmd(31, 1500), cmd(45), cmd(72, 1, 0), HIDE, cmd(71)])
    config = detect(player, game)
    assert config["music_paths"] == ["", "Bgm/001.wma"], config
    assert config["movies"] == ["", "Media/OP.MPG"], config
    completed(player, game, root / "mixed-paths", [0, 1], 0, impulse=True)
    print("Traversal and drive-qualified paths rejected at the player entry point")


if __name__ == "__main__":
    with TemporaryDirectory() as path:
        project_settings(sys.argv[1], Path(path))
        sprites(sys.argv[1], Path(path))
        retained_bank_on_close(sys.argv[1], Path(path))
        saves(sys.argv[1], Path(path))
        short_audio(sys.argv[1], Path(path))
        exercise(sys.argv[1], Path(path))
