# SPDX-License-Identifier: MPL-2.0
"""Synthetic DAT layouts exercised by the known M VM. No 2005 ABI is assumed."""

from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

from player import archive, check_impulse, cmd, image, observe, probe_wave


def directory(table, digits):
    packed = b"".join(b"\xff" + table[i:i + 8] for i in range(0, len(table), 8))

    def decimal(n):
        assert 0 < n < 10**digits
        return bytes(int(c) ^ 127 for c in f"{n:0{digits}d}")

    return decimal(len(table)) + decimal(len(packed)) + packed


def entry(number, offset, raw, kind):
    return struct.pack("<IIIII", 16 + len(kind), number, len(raw), len(raw), offset) + kind


def run_game(exe, game, state):
    return subprocess.run([
        exe, "play", game, "--headless", "--data-dir", state, "--frames", "6000",
    ], text=True, capture_output=True, timeout=120)


def exercise(exe, root):
    game = root / "game"
    game.mkdir()
    main = cmd(2, 1) + cmd(71)
    called = cmd(46, 15) + cmd(31, 250) + cmd(54)
    (game / "Arc04.dat").write_bytes(main + called)
    sound = probe_wave()
    (game / "Arc06.dat").write_bytes(b"prefix" + sound)

    # A typed a0 scene calls a second scene, which plays a plain impulse WAV
    # and returns. Both directory grammars must yield the same VM and PCM.
    short = entry(0, 0, main, b"a0") + entry(1, len(main), called, b"a0" + bytes(4))
    single = entry(15, 6, sound, b"w")
    csv_script = (f"000000,{len(main)},{len(main)},0,a0\r\n"
                  f"000001,{len(called)},{len(called)},{len(main)},a0\r\n").encode()
    csv_sound = f"000015,{len(sound)},{len(sound)},6,w\r\n".encode()
    for label, scripts, audio in (
        ("short", directory(short, 8), directory(single, 4)),
        ("csv", directory(csv_script, 4), directory(csv_sound, 4)),
    ):
        (game / "Arc01.dat").write_bytes(scripts)
        (game / "Arc03.dat").write_bytes(audio)
        run = run_game(exe, game, root / label)
        assert run.returncode == 0, run.stderr[-1000:]
        state = observe(run.stdout)
        assert state["steps"] == 5 and state["loads"] == 3 and state["sounds"] == 1, state
        assert set(state["commands"]) == {2, 31, 46, 54, 71}, state
        check_impulse(run.stdout)
        print(f"{label} directories: scenario call, PCM impulse, return and halt passed")


def old_layout(exe, root):
    # Pairing alone gives no role. Exercise three role permutations with the
    # same ID in all three volumes and require both the tone table and PCM.
    pairs = [(0, 2), (1, 3), (4, 5)]
    game = root / "paired"
    game.mkdir()

    def put(pair, toc, body):
        index, volume = pairs[pair]
        (game / f"Arc{index:02}.dat").write_bytes(toc)
        (game / f"Arc{volume:02}.dat").write_bytes(body)

    def script(pair, data, kind="a0"):
        csv = f"000000,{len(data)},{len(data)},0,{kind}\r\n".encode()
        put(pair, directory(csv, 4), data)

    wave = probe_wave()
    tone = image(tone=True)
    body = cmd(164, 0) + cmd(46, 0) + cmd(31, 250) + cmd(71)
    for i, (scenes, sound, picture) in enumerate([(0, 1, 2), (1, 2, 0), (2, 0, 1)]):
        script(scenes, body)
        put(sound, directory(entry(0, 0, wave, b"w"), 4), wave)
        put(picture, directory(entry(0, 0, tone, b"b0"), 8), tone)
        run = run_game(exe, game, root / f"paired-{i}")
        assert run.returncode == 0, run.stderr[-1000:]
        state = observe(run.stdout)
        assert state["sounds"] == 1 and set(state["commands"]) == {164, 46, 31, 71}, state
        check_impulse(run.stdout)

    # Even a valid WAV cannot be mounted as a sound if its directory does
    # not declare the role. Likewise the type must agree with the payload.
    script(2, cmd(46, 0) + cmd(31, 250) + cmd(71))
    for label, table, payload in (
        ("unknown", entry(0, 0, wave, b"z"), wave),
        ("mislabeled", entry(0, 0, tone, b"w"), tone),
        ("mixed", entry(0, 0, wave, b"w") + entry(1, len(wave), tone, b"b"), wave + tone),
    ):
        put(0, directory(table, 4), payload)
        run = run_game(exe, game, root / label)
        assert run.returncode and "audio volume unavailable" in run.stderr, run.stderr[-1000:]

    # Single-character types carry no evidence of the a0 script ABI.
    script(2, cmd(71), kind="a")
    run = run_game(exe, game, root / "unknown-script")
    assert run.returncode and "no supported game engine" in run.stderr, run.stderr[-1000:]
    # Never break ties between distinct compatible volumes by filename order.
    script(2, cmd(46, 0) + cmd(71))
    for pair in [0, 1]:
        put(pair, directory(entry(0, 0, wave, b"w"), 4), wave)
    run = run_game(exe, game, root / "two-audio")
    assert run.returncode and "ambiguous cyber-audio volumes" in run.stderr, run.stderr[-1000:]
    script(0, cmd(71))
    run = run_game(exe, game, root / "two-scripts")
    assert run.returncode and "ambiguous Cyberworks scenario volumes" in run.stderr, run.stderr[-1000:]
    print("Old volume pairs: three role permutations and six rejection cases passed")


def aliases(exe, root):
    """Additional volume names, still requiring typed script and actual PCM / PNG."""
    body = cmd(164, 0) + cmd(46, 0) + cmd(31, 250) + cmd(71)
    wave = [(0, b"w0", bytes(5) + probe_wave())]
    picture = [(0, b"b0", image(tone=True))]
    families = [
        ("named", ("dScH.DAT", "dSc.dat"), ("dPih.dat", "dPi.dat"), ("dSo.dat", "dSoh.dat")),
        ("number", ("data.01", "data.04"), ("data.02", "data.05"), ("data.03", "data.06")),
        ("number7", ("DATA.07", "data.08"), ("data.02", "data.05"), ("data.03", "data.06")),
        ("arc7", ("Arc07.dat", "Arc08.dat"), ("Arc02.dat", "Arc05.dat"), ("Arc03.dat", "Arc06.dat")),
        ("arc9", ("Arc09.dat", "Arc10.dat"), ("Arc02.dat", "Arc05.dat"), ("Arc03.dat", "Arc06.dat")),
    ]
    for label, scripts, pictures, audio in families:
        game = root / label
        game.mkdir()
        archive(game, *scripts, [(0, b"a0", body)])
        archive(game, *pictures, picture)
        archive(game, *audio, wave)
        run = run_game(exe, game, root / (label + "-state"))
        assert run.returncode == 0, (label, run.stderr[-1000:])
        state = observe(run.stdout)
        assert state["sounds"] == 1 and set(state["commands"]) == {164, 46, 31, 71}, state
        check_impulse(run.stdout)

    # dSc / dPi can carry an additional A part. The main files are traps
    # so that an implementation that silently ignores the split cannot pass.
    game = root / "named"
    archive(game, "dScH.DAT", "dScA.dat", [(0, b"a0", body)], volume_id=1)
    archive(game, "dPih.dat", "dPia.dat", picture, volume_id=1)
    (game / "dSc.dat").write_bytes(cmd(169))
    (game / "dPi.dat").write_bytes(b"not a picture")
    run = run_game(exe, game, root / "split-named-state")
    assert run.returncode == 0, run.stderr[-1000:]
    assert set(observe(run.stdout)["commands"]) == {164, 46, 31, 71}
    check_impulse(run.stdout)

    # A compatible audio pair present under a different convention must not
    # supply the missing dSoh payload. Reversing index and data is also invalid.
    (game / "dSoh.dat").unlink()
    archive(game, "data.03", "data.06", wave)
    run = run_game(exe, game, root / "wrong-family")
    assert run.returncode and "audio volume unavailable" in run.stderr, run.stderr[-1000:]
    archive(game, "dSoh.dat", "dSo.dat", wave)
    run = run_game(exe, game, root / "wrong-order")
    assert run.returncode and "audio volume unavailable" in run.stderr, run.stderr[-1000:]

    for label, index, filename, kind in [
        ("untyped", "dSch.dat", "dSc.dat", b"z0"),
        ("picture-only", "Arc02.dat", "Arc05.dat", b"a0"),
        ("sound-only", "Arc03.dat", "Arc06.dat", b"a0"),
    ]:
        game = root / label
        game.mkdir()
        archive(game, index, filename, [(0, kind, cmd(71))])
        run = run_game(exe, game, root / (label + "-state"))
        assert run.returncode and "no supported game engine" in run.stderr, run.stderr[-1000:]
    print("Volume aliases: six playback cases and five invalid layouts passed")


def conflicting_layouts(exe, root):
    # Both bodies satisfy the same a0 directory entry but contain different
    # commands. Choosing by detection order would silently change execution.
    game = root / "overlap"
    game.mkdir()
    archive(game, "Arc01.dat", "Arc03.dat", [(0, b"a0", cmd(71) + cmd(71))])
    (game / "Arc04.dat").write_bytes(cmd(51) + cmd(71))
    run = run_game(exe, game, root / "overlap-state")
    assert run.returncode and "ambiguous Cyberworks scenario volumes" in run.stderr, run.stderr[-1000:]

    # A valid startup scene does not authorize calling another DAT member
    # merely because that member also happens to parse as a return command.
    game = root / "undeclared"
    game.mkdir()
    archive(game, "dSch.dat", "dSc.dat", [
        (0, b"a0", cmd(2, 1) + cmd(71)), (1, b"z0", cmd(54)),
    ])
    run = run_game(exe, game, root / "undeclared-state")
    err = run.stderr.lower()
    assert run.returncode and ("scene 1" in err or "scenario 1" in err), run.stderr[-1000:]

    # A real impulse WAV with an unrelated type must not be selected just
    # because its archive has the ordinary Arc03 / Arc06 filenames.
    game = root / "untyped-audio"
    game.mkdir()
    archive(game, "Arc01.dat", "Arc04.dat", [(0, b"a0", cmd(46, 1) + cmd(31, 250) + cmd(71))])
    archive(game, "Arc03.dat", "Arc06.dat", [(1, b"z0", probe_wave())])
    run = run_game(exe, game, root / "untyped-audio-state")
    assert run.returncode and "Cyberworks audio volume unavailable" in run.stderr, run.stderr[-1000:]
    print("Conflicting scripts, undeclared scene and unknown ordinary audio type rejected")


if __name__ == "__main__":
    with TemporaryDirectory() as path:
        exercise(sys.argv[1], Path(path))
        old_layout(sys.argv[1], Path(path))
        aliases(sys.argv[1], Path(path))
        conflicting_layouts(sys.argv[1], Path(path))
