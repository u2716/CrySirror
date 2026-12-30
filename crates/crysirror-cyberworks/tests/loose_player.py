# SPDX-License-Identifier: MPL-2.0
"""Self-authored standalone 2005 and 2018 M records. No installed game is required."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from player import cmd, layer, observe, text


def fixtures():
    for start in ("0.a0", "000000.A0"):
        yield start, {
            start: text("Opening") + cmd(2, 13) + cmd(11, 4, 1),
            "000013.a0": cmd(31, 20) + cmd(54),
            # Jump to record one. Starting at zero would loop.
            "4.A0": cmd(1, 0) + cmd(71),
            # Text alone cannot identify a game but may accompany a valid
            # startup scene. Non-numeric names are not scene numbers.
            "2.a0": text("Unused text"),
            "title.a0": b"not a scenario",
            "0.a": b"not an a0",
        }, None
    # Legacy voice -1 is silent. The other two scenes only need shared
    # commands. No second ABI inference should take place on a scene switch.
    yield "old-call", {
        "0.a0": cmd(43, -1) + cmd(2, 13) + cmd(11, 4, 1),
        "13.a0": cmd(31, 20) + cmd(54),
        "4.a0": cmd(1, 0) + cmd(71),
    }, None
    yield "old-bootstrap", {
        "0.a0": cmd(2, 13) + cmd(11, 4, 1),
        "13.a0": cmd(43, -1) + cmd(31, 20) + cmd(54),
        "4.a0": cmd(1, 0) + cmd(71),
    }, None
    unknown = "no supported game engine"
    for label, files, reason in [
        ("mixed-abi", {"0.a0": cmd(43, -1) + cmd(71), "1.a0": cmd(43, 0, 1)},
         "unsupported 2005 Cyberworks scene 1"),
        ("empty", {"0.a0": b""}, unknown),
        ("not-typed", {"0.a": cmd(71)}, unknown),
        ("no-entry", {"1.a0": cmd(71)}, unknown),
        ("text", {"0.a0": text("Only text")}, unknown),
        ("duplicate", {"0.a0": cmd(71), "00.a0": cmd(71)}, "ambiguous Cyberworks scene 0"),
        ("wrong-tail", {"0.a0": cmd(71) + cmd(169)}, "unsupported Cyberworks M# 169"),
        ("wrong-args", {"0.a0": cmd(71, 0)}, "invalid operands for Cyberworks M# 71"),
        ("wrong-layer", {"0.a0": cmd(71) + layer(0, 11)}, "invalid Cyberworks M$ selector"),
        ("bad-secondary", {"0.a0": cmd(71), "007.a0": text("x")[:-1]}, "Cyberworks scene 7"),
        ("no-fallback", {"0.a0": cmd(2, 3) + cmd(71), "cyber-scripts/3.dat": cmd(54)},
         "missing Cyberworks scenario 3"),
    ]:
        yield label, files, reason


def exercise(player, root):
    for label, files, reason in fixtures():
        game = root / label / "game"
        for name, data in files.items():
            f = game / name
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_bytes(data)
        run = subprocess.run(
            [player, "play", game, "--headless", "--frames", "6000",
             "--data-dir", root / label / "state"],
            capture_output=True, text=True, timeout=120,
        )
        if reason:
            assert run.returncode and reason in run.stderr, (label, run.stderr[-1000:])
            continue
        assert run.returncode == 0, (label, run.stderr[-1000:])
        state = observe(run.stdout)
        assert (state["loads"], state["steps"], state["scene"]) == (4, 6, 4), state
        expected = {2, 11, 31, 54, 71}
        if label in ("old-call", "old-bootstrap"):
            expected.add(43)
        assert set(state["commands"]) == expected, state


if __name__ == "__main__":
    with TemporaryDirectory() as path:
        exercise(sys.argv[1], Path(path))
