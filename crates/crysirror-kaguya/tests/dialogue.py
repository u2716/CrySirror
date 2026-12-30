"""Exercise the SCR 5.1 command bar with generated scripts, sprites and inputs."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path
from struct import pack

from player import link6, modern, op, scenario


def fixture(folder, affinity=1):
    modern(folder)
    body = b"".join(
        op(1, pack("<BBHii", 24, 0, key, 0, value))
        for key, value in [(40, affinity), (43, 67)]
    )
    body += op(6, pack("<iiB", 0, -1, 0))
    body += b"".join(op(7, pack("<I", i)) for i in [0, 1, 2]) + op(4)
    layer = b"[SAVE]" + bytes(4) + b"[LAYER]" + pack("<II", 1, 0)
    layer += pack("<BHiBhhBBB", 1, 14, 1, 3, 5, 6, 0, 255, 0)
    arc = b"LINK6\0\0\3scr" + link6("スタート.scr", scenario(body, True) + layer)
    (folder / "scr.arc").write_bytes(arc + bytes(4))

    # The hit area and three button states have different origins. The first
    # column is transparent, so a click there still advances dialogue.
    volume = b"LINK6\0\0\3vrm"
    for i, state in enumerate(["範囲", "オン", "ターゲット", "クリック"]):
        sprite = b"AP-2" + pack("<5i", 410 + i, 570, 20, 18, 24)
        sprite += (bytes(4) + bytes([255] * 4 * 19)) * 18
        volume += link6(f"コマンド{state}オート.alp", sprite)
    (folder / "vrm.arc").write_bytes(volume + bytes(4))


def click(frame, x, y=585):
    return {"frame": frame, "pointer": [x, y], "pressed": ["mouse_left"]}


def key(frame, name="enter"):
    return {"frame": frame, "pressed": [name]}


def run(binary):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        game = root / "game"
        game.mkdir()
        fixture(game)
        track = root / "input.json"
        data = root / "data"

        def play(events, frames=1300, *, audio=None):
            track.write_text(json.dumps(events))
            cmd = [
                binary,
                "play",
                game,
                "--headless",
                "--no-audio",
                "--data-dir",
                data,
                "--frames",
                str(frames),
                "--input-track",
                track,
            ]
            r = json.loads(subprocess.check_output(cmd, timeout=30))["runtime"]
            if audio is not None:
                assert r["channel_audio"]["active"] == audio, r["channel_audio"]
            vm = r["sessions"][0]["native"]
            layers = r["engine"]["layers"]["clients"].get("1", {})
            return vm, list(layers.values())

        vm, layers = play([{"frame": 500, "pointer": [419, 580]}])
        assert any(
            v["rect"][0] == 412
            and v["paint"].get("asset", "").endswith("ターゲットオート.alp")
            for v in layers
        )
        vm, layers = play([{**click(500, 419), "down": ["mouse_left"]}], 502)
        assert any(
            v["paint"].get("asset", "").endswith("クリックオート.alp") for v in layers
        )
        vm, _ = play(
            [
                {**click(500, 419), "down": ["mouse_left"]},
                {"frame": 505, "pointer": [540, 400], "down": []},
            ]
        )
        assert not vm["dialogue"]["auto"] and vm["text_offset"] == 0
        vm, _ = play([click(500, 410)])
        assert vm["text_offset"] == 1
        vm, _ = play([click(500, 419), click(580, 880)])
        assert vm["text_offset"] == 1 and not vm["dialogue"]["auto"], vm
        vm, _ = play([click(500, 510), click(506, 880)])
        assert not vm["dialogue"]["skip"] and vm["text_offset"] < 2, vm
        vm, layers = play([click(500, 700), click(520, 970)])
        assert vm["dialogue"]["hidden"] and len(layers) == 1, vm
        vm, layers = play([click(500, 700), click(520, 970), click(540, 500, 300)])
        assert vm["text_offset"] == 0 and layers[1]["opacity"] == 192, vm
        vm, layers = play([click(500, 790)])
        assert vm["dialogue"]["menu"] == "Points" and any(
            "67" in l["paint"].get("text", "") for l in layers
        )
        vm, _ = play([key(500), key(520, "up"), click(540, 790)])
        assert vm["dialogue"]["history"] is None and vm["text_offset"] == 1, vm
        vm, _ = play([click(500, 880), key(520)])
        assert vm["dialogue"]["menu"] == "TitleScreen", vm
        vm, _ = play([key(500), click(520, 880), key(540), key(560)])
        assert vm["text_offset"] == 0 and vm["dialogue"]["menu"] is None, vm
        vm, _ = play([key(500), click(520, 140)])
        assert vm["text_offset"] == 1
        vm, layers = play([click(500, 45)])
        assert vm["text_offset"] == 1 and layers[0]["rect"] == [15, 26, 1, 1], vm
        vm, _ = play([key(500), key(515), click(530, 320), key(550)])
        assert vm["text_offset"] == 2 and not vm["dialogue"]["busy"]
        vm, _ = play([click(500, 230), key(520)])
        assert vm["text_offset"] == 2, vm
        vm, _ = play(
            [click(500, 320), key(520), key(540, "escape"), key(560, "escape")]
        )
        assert vm["text_offset"] == 0 and vm["dialogue"]["menu"] is None, vm
        saved = next(data.rglob("00.slot"))
        saved.write_bytes(saved.read_bytes()[:26])
        vm, layers = play([click(500, 45)], 560)
        assert (
            "エラー" in (vm["dialogue"]["notice"] or "") and vm["text_offset"] == 0
        ), vm
        vm, _ = play([click(500, 45), key(950)])
        assert vm["text_offset"] == 1, vm
        fixture(game, affinity=0)
        vm, _ = play([click(500, 790), click(515, 610)])
        assert vm["dialogue"]["menu"] is None and vm["text_offset"] == 0, vm
        # A replay click should restart the finished channel without consuming the line.
        tone = (
            Path(__file__).resolve().parents[2]
            / "crysirror-audio/tests/fixtures/tone.ogg"
        ).read_bytes()
        (game / "voice01.arc").write_bytes(
            b"LINK6\0\0\7voice01" + link6("tone.ogg", tone) + bytes(4)
        )
        ref = bytes(x ^ 255 for x in "tone.voice01\0".encode("utf-16le"))
        text = b"[SCR-MESSAGE]ver4.0\x01\xff" + pack("<III", 0, 0, 1)
        text += pack("<Ii", 6 + len(ref), -2) + bytes([190, 255]) + ref
        text += pack("<IiBI", 1, -1, 1, 0)
        (game / "message.dat").write_bytes(text)
        play([], 510, audio=0)
        vm, _ = play([click(500, 610)], 510, audio=1)
        assert vm["dialogue"]["voiced"] and vm["text_offset"] == 0
        print("dialogue commands, masks, menus and staged slots ok")


if __name__ == "__main__":
    run(sys.argv[1])
