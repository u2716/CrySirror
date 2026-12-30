# SPDX-License-Identifier: MPL-2.0
"""Opt-in desktop replay for two externally supplied, unmodified Yuuki!Novel projects."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def replay(binary, directory, version):
    if version == 7:
        nodes, choices, menu_tick, choice_tick, choice_y, save_tick = 37, 3, 227, 230, 345, 375
        skip = [{"frame": 215, "down": ["ctrl"]}, {"frame": 225, "down": []}]
    else:
        nodes, choices, menu_tick, choice_tick, choice_y, save_tick = 204, 6, 184, 205, 174, 575
        skip = []
    start = [{"frame": 110, "pressed": ["mouse_left"], "pointer": [320, 282]}, *skip]
    with tempfile.TemporaryDirectory(prefix="yuuki-replay-") as tmp:
        root = Path(tmp)
        command = [str(binary), "play", str(directory)]
        plan = json.loads(subprocess.check_output(command + ["--detect-only"], timeout=30))
        assert plan["engine"] == "Yuuki!Novel"

        def run(label, events, frames, snapshot=()):
            track = root / f"{label}.json"
            track.write_text(json.dumps(events), encoding="utf-8")
            output = root / f"{label}.png"
            env = {**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1",
                   "CRYSIRROR_HEADLESS_CAPTURE_AT": ",".join(map(str, snapshot))}
            result = subprocess.check_output(
                command + ["--headless", "--no-audio", "--frames", str(frames),
                           "--capture", str(output), "--input-track", str(track),
                           "--data-dir", str(root / "data")], env=env, timeout=90)
            report = json.loads(result.splitlines()[-1])
            assert not report["window_created"] and not report["audio_emitted"]
            runtime = report["runtime"]
            state = runtime["sessions"][0]["native"]
            assert (state["version"], state["nodes"]) == (version, nodes), state
            assert output.read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
            return state, runtime["channel_audio"]

        menu, _ = run("menu", start, menu_tick + 1, [105])
        assert (menu["mode"], menu["choices"]) == ("Choice", choices), menu
        assert (root / "menu-000105.png").read_bytes() != (root / "menu.png").read_bytes()
        story, audio = run("story", [
            *start, {"frame": choice_tick, "pressed": ["mouse_left"], "pointer": [320, choice_y]},
            {"frame": save_tick, "pressed": ["f5"]},
        ], save_tick + 15)
        assert story["node"] == ("サンプルスタート" if version == 7 else "p1-0"), story
        assert story["bookmark"] and story["mode"] == "Click" and story["text_runs"] > 0
        assert audio["peak"] > 0 and audio["rejected"] == 0, audio
        after, _ = run("load", [{"frame": 110, "pressed": ["f9"]},
                                {"frame": 140, "pressed": ["enter"]}], 280, [128])
        saved = (root / "story.png").read_bytes()
        assert saved == (root / "load-000128.png").read_bytes()
        assert after["node"] == story["node"] and after["pc"] > story["pc"], after
        assert saved != (root / "load.png").read_bytes()
        print(f"v{version} {nodes} nodes, {choices} choices, {story['node']} "
              f"PC {story['pc']} -> {after['pc']}, bookmark image matched, "
              f"{audio['rendered_frames']} mixed frames")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("player", "sample", "spartoi"):
        parser.add_argument(option, type=Path)
    args = parser.parse_args()
    replay(args.player.resolve(), args.sample.resolve(), 7)
    replay(args.player.resolve(), args.spartoi.resolve(), 8)
