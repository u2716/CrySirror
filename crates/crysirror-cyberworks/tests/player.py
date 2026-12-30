# SPDX-License-Identifier: MPL-2.0
"""Exercise the Cyberworks VM through desktop play using only synthetic DATs."""

from io import BytesIO
import json
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import wave
import zlib


# Count successful dispatches from completed sessions. Constructing a fixture
# or putting a command in a branch that never runs does not exercise it.
NATIVE = set(range(171)) - {12, 14, 15, 20, 38, 78, 88, 89, 113, 133, 140, 141, 142, 169}
commands = set()
selectors = set()


def observe(output):
    state = json.loads(output)["runtime"]["sessions"][0]["native"]
    assert state["halted"], state
    commands.update(state["commands"])
    selectors.update(state["selectors"])
    return state


def dispatch_summary():
    assert not commands - NATIVE, sorted(commands - NATIVE)
    assert selectors == set(range(11)), sorted(selectors)
    print(f"Completed scenarios exercised M# {len(commands)}/{len(NATIVE)}, M$ {len(selectors)}/11")
    assert commands == NATIVE, ("M# outside completed scenarios", sorted(NATIVE - commands))


def archive(root, index, volume, files, *, volume_id=0):
    table = bytearray()
    data = bytearray()
    for number, kind, raw in files:
        table.extend(struct.pack(
            "<IIIII2sIB", 23, number, len(raw), len(raw), len(data), kind, 0xffffffff, volume_id
        ))
        data.extend(raw)
    packed = b"".join(b"\xff" + table[i:i+8] for i in range(0, len(table), 8))

    def decimal(n):
        return bytes(int(c) ^ 127 for c in f"{n:08d}")

    (root / index).write_bytes(decimal(len(table)) + decimal(len(packed)) + packed)
    (root / volume).write_bytes(data)


def address(v):
    return struct.pack("<ci", b"A", v)


def cmd(op, *args):
    row = b"M#N" + struct.pack("<i", op)
    for arg in args:
        row += arg if isinstance(arg, bytes) else struct.pack("<ci", b"N", arg)
    return struct.pack("<I", len(row)) + row


def text(s):
    body = s.encode()
    return struct.pack("<IcI", 5 + len(body), b"S", len(body)) + body


def layer(slot, *args):
    return cmd(slot, *args).replace(b"M#N", b"M$N", 1)


def image(tone=False):
    def chunk(name, payload):
        return (struct.pack(">I", len(payload)) + name + payload
                + struct.pack(">I", zlib.crc32(name + payload)))
    w,h=(256,3) if tone else (64,32)
    header = struct.pack(">2I5B", w, h, 8, 2, 0, 0, 0)
    pixels = (b"\0" + b"\x60\x20\x40" * w) * h
    if tone:
        pixels = (b"\0" + b"\x10\x80\xc0" * w) * h
    return (b"c" + bytes(4) + b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def check_impulse(output):
    audio = json.loads(output)["runtime"]["channel_audio"]
    assert audio["peak"] > 0 and audio["rejected"] == 0, audio


def play(player, root, rows, *, inputs=(), extra=(), error=None, check_pcm=False):
    directory = root / "game"
    archive(directory, "Arc01.dat", "Arc04.dat", [
        (0, b"a0", b"".join(rows)), *extra,
    ])
    track = root / "track.json"
    track.write_text(json.dumps(inputs))
    run = subprocess.run(
        [player, "play", directory, "--headless", "--data-dir", root / "state",
         "--frames", "6000", "--input-track", track],
        capture_output=True, text=True, timeout=120,
    )
    if error:
        assert run.returncode != 0 and error in run.stderr, run.stderr[-1000:]
        return
    assert run.returncode == 0, run.stderr[-1000:]
    if check_pcm:
        check_impulse(run.stdout)
    return observe(run.stdout)


def capture(player, root, rows, pixel, *, extra=()):
    # No commercial assets. Only the save mount receives the screenshot.
    state = root / "state"
    before = set(state.rglob("cyberworks-*.png"))
    play(player, root, [*rows, cmd(148), cmd(71)], extra=extra)
    (output,) = set(state.rglob("cyberworks-*.png")) - before
    data = output.read_bytes()
    assert data.startswith(b"\x89PNG") and struct.unpack(">II", data[16:24]) == (1280, 720)
    # All PNG row predictors use zero neighbours at the top left.
    chunks = bytearray()
    n = 8
    while n < len(data):
        size, tag = struct.unpack_from(">I4s", data, n)
        if tag == b"IDAT":
            chunks.extend(data[n + 8:n + 8 + size])
        n += size + 12
    actual = list(zlib.decompress(chunks)[1:5])
    assert actual == pixel, (actual, pixel)


def movie_layer(player, root, points):
    # The third f0 bank selects a looping movie. A cue on another slot keeps
    # it alive, and a loaded game starts it again before the scene returns.
    clip = root / "clip.avi"
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
        "testsrc2=s=160x120:d=0.4:r=20", "-an", "-c:v", "wmv1", clip,
    ], check=True, timeout=30)
    data = bytearray(clip.read_bytes())
    at, key = 2048, 1
    while at < len(data):
        data[at] ^= key
        key = key % 127 + 1
        at += key
    directory = root / "game"
    archive(directory, "Arc07.dat", "Arc08.dat", [(90, b"y0", b""), (91, b"y0", bytes(data))])
    images = points[1:1 + points[0]]
    rest = points[1 + points[0]:]
    assert rest[:2] == [0, 0], points
    table = [len(images), *images, 0, 1, 1, *rest[2:]]
    extra = [(1, b"f0", struct.pack(f"<{len(table)}i", *table)), (2, b"l0", struct.pack("<i", 2))]
    index = len(images) + 1
    show = layer(0, 1, 0, index, 0, 9999, 1)
    enter = [dict(frame=3000, pressed=["enter"])]
    state = play(player, root, [show, cmd(167, 500), show, cmd(85), cmd(71)],
                 extra=extra, inputs=enter)
    assert state["visible"] == 1, state
    state = play(player, root, [cmd(86), *[cmd(169)] * 3, cmd(71)], extra=extra, inputs=enter)
    assert state["loads"] == 2 and state["visible"] == 1, state
    play(player, root, [show, layer(0, 0, 9999, 1), cmd(167, 100), cmd(71)], extra=extra)
    # The first member is empty.
    table[len(images) + 3] = 0
    broken = [(1, b"f0", struct.pack(f"<{len(table)}i", *table)), extra[1]]
    play(player, root, [show, cmd(71)], extra=broken, error="movie")
    for name in ("Arc07.dat", "Arc08.dat"):
        (directory / name).unlink()


def configured_project(player, root):
    # M#77 has a distinct local namespace per invocation. M#137 looks up
    # the second row, second column. The caller must recover 4, not 88.
    folder = root / "assets" / "scenes"
    folder.mkdir(parents=True)
    canvas = [1280, 720]
    conf = dict(scripts="scenes", canvas=canvas, variable_banks=[3, 2],
                grids=[[[1, 2], [3, 4]]])
    project = dict(schema=2, name="cyberworks-test", content_revision="fixture-1",
                   canvas=canvas, background=[0, 0, 0, 255], assets="assets", clients=[
                       dict(name="game", adapter="cyberworks", game="cyberworks-test", config=conf)
                   ])
    file = root / "project.json"
    file.write_text(json.dumps(project))
    a = address(6)
    (folder / "0.dat").write_bytes(b"".join([
        cmd(77, 1), cmd(137, 0, 1, 1, a), cmd(2, 1),
        cmd(8, a, ord("="), 4, 1), cmd(9, 1), cmd(169), cmd(10, 1), cmd(71),
    ]))
    (folder / "1.dat").write_bytes(cmd(77, 1) + cmd(3, a, 88) + cmd(54))
    run = subprocess.run([
        player, "trace", file, "--frames", "100000", "--data-dir", root / "project-state",
    ], text=True, capture_output=True, timeout=30)
    assert run.returncode == 0, run.stderr[-1000:]
    state = observe(run.stdout)
    assert state["halted"] and state["steps"] == 9 and state["loads"] == 3, state

    # The explicit project can also use ordinary, loose WAV and PNG files.
    media = root / "assets" / "media"
    media.mkdir()
    (media / "15.dat").write_bytes(probe_wave())
    (media / "8.png").write_bytes(image(True)[5:])
    conf.update(audio="media", pictures="media")
    file.write_text(json.dumps(project))
    (folder / "0.dat").write_bytes(cmd(46, 15) + cmd(164, 8) + cmd(31, 250) + cmd(71))
    run = subprocess.run([
        player, "trace", file, "--frames", "6000", "--data-dir", root / "media-state",
    ], text=True, capture_output=True, timeout=30)
    assert run.returncode == 0, run.stderr[-1000:]
    state = observe(run.stdout)
    assert state["halted"] and state["sounds"] == 1 and state["steps"] == 4, state
    check_impulse(run.stdout)


def probe_wave(*, silent=False):
    buf = BytesIO()
    with wave.open(buf, "wb") as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(22050)
        # A single impulse proves PCM reached the offline mixer.
        wav.writeframes(struct.pack("<h", 0 if silent else 16384) + bytes(4408))
    return buf.getvalue()


def media_volumes(player, root):
    directory = root / "game"
    # A present but malformed optional volume must not block unrelated commands.
    archive(directory, "Arc03.dat", "Arc06.dat", [(15, b"w0", b"bad")])
    archive(directory, "Arc02.dat", "Arc05.dat", [(8, b"b0", b"bad")])
    play(player, root, [cmd(71)])
    play(player, root, [cmd(46, 15)], error="sound 15: Arc03.dat (Arc06.dat): short Cyberworks w0")
    play(player, root, [cmd(164, 8)], error="opening picture member 8: I/O: Cyberworks image member requires an unavailable format profile")
    # Tone tables and transition masks are addressed directly, even without f0 or x0.
    archive(directory, "Arc02.dat", "Arc05.dat", [(7, b"b0", image()), (8, b"b0", image(True))])
    play(player, root, [cmd(164, 8), cmd(32, 3, 7), cmd(112, 7), cmd(71)])
    # Mixed banks use ordinals even when the mask and tone table have
    # non-contiguous IDs. The c0 row is not part of the picture index.
    archive(directory, "Arc02.dat", "Arc05.dat", [
        (31, b"c0", struct.pack("<I", 1) + bytes(6)),
        (97, b"b0", image()), (54, b"b0", image(True)),
    ])
    play(player, root, [cmd(164, 1), cmd(32, 3, 0), cmd(112, 0), cmd(71)])
    archive(directory, "Arc02.dat", "Arc05.dat", [(7, b"b0", image()), (8, b"b0", image(True))])
    (directory / "Arc06.dat").unlink()
    play(player, root, [cmd(46, 15)], error="sound 15: missing Arc06.dat")
    sound = [cmd(46, 15), cmd(31, 250), cmd(71)]
    impulse = [(15, b"w0", bytes(5) + probe_wave())]
    silence = [(15, b"w0", bytes(5) + probe_wave(silent=True))]
    archive(directory, "Arc03.dat", "Arc06.dat", impulse)
    play(player, root, sound, check_pcm=True)
    # A known but unavailable one-shot must not stop another valid cue.
    # Do not swallow an unmapped ID, a broken supported file or a voice.
    archive(directory, "Arc03.dat", "Arc06.dat", [
        (991, b"k0", b"unsupported"), (77, b"k0", probe_wave()), (61, b"j0", b"unsupported"),
    ])
    state = play(player, root, [cmd(46, 0), cmd(46, 0), cmd(46, 1), cmd(31, 250), cmd(71)], check_pcm=True)
    assert state["skipped_effects"] == [991] and state["sounds"] == 1, state
    play(player, root, [cmd(46, 2), cmd(71)], error="missing effects cue 2")
    play(player, root, [cmd(43, 0, 1), cmd(71)], error="Cyberworks audio member")
    archive(directory, "Arc03.dat", "Arc06.dat", [(107, b"k0", b"RIFF\x4c\0\0\0WAVEbad")])
    play(player, root, [cmd(46, 0), cmd(31, 100), cmd(71)], error="probe audio stream")
    # The first part is a valid WAV too. Only the indexed second part has a pulse.
    archive(directory, "Arc03.dat", "Arc06.dat", silence)
    archive(directory, "Arc03.dat", "Arc06a.DAT", impulse, volume_id=1)
    play(player, root, sound, check_pcm=True)
    (directory / "Arc06a.DAT").unlink()
    play(player, root, sound, error="Arc03.dat (Arc06.dat): Cyberworks data file id")
    archive(directory, "Arc03.dat", "Arc06.dat", silence)


def split_scenario(player, root):
    # Both earlier parts have valid records. Only part B terminates normally.
    game = root / "split"
    game.mkdir()
    archive(game, "Arc01.dat", "Arc04B.dat", [(0, b"a0", cmd(71))], volume_id=2)
    for part in ["Arc04.dat", "Arc04a.dat"]:
        (game / part).write_bytes(cmd(169))
    run = subprocess.run([
        player, "play", game, "--headless", "--data-dir", root / "split-state",
        "--frames", "60",
    ], text=True, capture_output=True, timeout=30)
    assert run.returncode == 0, run.stderr[-1000:]
    assert observe(run.stdout)["commands"] == [71]


def plain_records(player, root):
    def record(raw):
        return struct.pack("<IcI", 5 + len(raw), b"S", len(raw)) + raw

    (root / "game").mkdir(parents=True)
    title = "見本".encode("cp932")
    body = "表あ".encode("cp932") + b"\0"
    play(player, root, [cmd(60, record(title)[4:]), record(body), cmd(85), cmd(71)])
    (slot,) = (root / "state").rglob("cyberworks-v1-*.sav")
    data = slot.read_bytes()
    size, = struct.unpack_from("<I", data, 12)
    assert data[16:16+size].decode() == "見本"
    game = json.loads(data[16+size:])
    assert game["message"]["text"] == "表あ"
    assert bytes(game["caption"]) == title
    play(player, root, [cmd(31, 1), record(b"\x82"), cmd(71)], error="unsupported S encoding")


def callback_records(player, root):
    # Different IDs in physical order. Substitution uses the live A bank.
    game = root / "game"
    game.mkdir(parents=True)
    commands = [cmd(3, address(3), 17), cmd(155, 14), cmd(155, 9999), cmd(71)]
    extra = [(8, b"v0", struct.pack("<5i", 2, 1, -7, 2, 3)),
             (4, b"v0", struct.pack("<3i", 1, 0, 99))]
    state = play(player, root, commands, extra=extra)
    assert state["commands"] == [3, 71, 155], state
    plan = json.loads(subprocess.check_output([player, "play", game, "--detect-only"]))
    config = plan["project"]["clients"][0]["config"]
    assert config["callback_args"] == [[1, -7], [2, 3], [0, 99]], config
    play(player, root, [cmd(71)], extra=[(1, b"v0", struct.pack("<I", 1))],
         error="invalid v0 callback table")


def page_waits(player, root):
    # Two consecutive pages must not consume the same input edge. A long
    # idle period must leave the first page visible until acknowledged.
    for old in (False, True):
        game = root / ("old-pages" if old else "pages")
        game.mkdir()
        prefix = [cmd(43, -1)] if old else []
        def line(label):
            if old:
                return struct.pack("<I", len(label) + 1) + b"S" + label
            return text(label.decode())
        rows = prefix + [cmd(13), line(b"one"), cmd(70), line(b"two"), cmd(70), cmd(71)]
        archive(game, "Arc01.dat", "Arc04.dat", [(0, b"a0", b"".join(rows))])
        track = root / "pages.json"
        keys = [dict(frame=1000, pressed=["enter"]), dict(frame=3000, pressed=["mouse_left"])]
        for edges in range(3):
            track.write_text(json.dumps(keys[:edges]))
            result = subprocess.check_output([
                player, "play", game, "--headless", "--frames", "5000",
                "--input-track", track, "--data-dir", root / f"pages-{old}-{edges}",
            ], timeout=120)
            state = json.loads(result)["runtime"]["sessions"][0]["native"]
            assert state["pc"] == len(prefix) + [3, 5, 6][edges], state
            assert state["page_wait"] == (edges < 2) and state["halted"] == (edges == 2), state


def exercise(player, root):
    page_waits(player, root)
    split_scenario(player, root)
    plain_records(player, root / "plain")
    callback_records(player, root / "callbacks")
    configured_project(player, root)
    directory = root / "game"
    directory.mkdir()
    media_volumes(player, root)

    a = address(1)
    trap = cmd(169)
    play(player, root, [cmd(31, 250), cmd(101), cmd(102), cmd(58), cmd(109, 401),
                        cmd(50, 7, 6, 6, 6), trap, cmd(116), cmd(109,15), cmd(71)])
    state = play(player, root, [
        cmd(52), text("Click"), cmd(50, 4, 3, 3, 3), trap,
        cmd(51), cmd(50, 6, 3, 3, 3), cmd(71),
    ], inputs=[dict(frame=n, pressed=["enter"]) for n in (1200,2600)])
    assert state["steps"] == 6, state
    play(player, root, [cmd(31,address(1))], error="expected N operand")
    # True arm after a scene call. The other arm and all non-left branches trap.
    state = play(player, root, [
        cmd(39, 0x996633), cmd(3, a, 10), cmd(2, 1),
        cmd(8, a, ord("="), 15, 1), cmd(46, 15), cmd(9, 1), trap, cmd(10, 1),
        cmd(50, 10, 9, 9, 9), trap, cmd(71),
    ], inputs=[dict(frame=3000, pressed=["enter"])],
        extra=[(1, b"a0", cmd(4, a, a, 5) + cmd(54))])
    assert state["scene"] == state["stack"] == 0, state
    assert state["loads"] == 3 and state["sounds"] == 1 and state["steps"] == 10, state

    state = play(player, root, [
        cmd(167, 100), cmd(100, 2, 3, 200), trap, cmd(11, 2, 1),
    ], extra=[(2, b"a0", trap + cmd(71))])
    assert state["scene"] == 2 and state["loads"] == 2, state
    # Native 76 unwinds two levels, 62 just one. No fall-through into traps.
    state = play(player, root, [
        cmd(0, 0), cmd(2, 1), cmd(2, 3), cmd(71)
    ], extra=[
        (1, b"a0", cmd(2, 2) + trap),
        (2, b"a0", cmd(76)),
        (3, b"a0", cmd(62)),
    ])
    assert state["stack"] == state["scene"] == 0, state
    assert state["loads"] == 6, state
    # Include no-corpus operations. A failed comparison enters the trap.
    state = play(player, root, [
        cmd(3, a, 2), cmd(124, 4, a, 24), cmd(125, 4, 2, address(2)),
        cmd(145, a, 0, address(2), 3, a), cmd(8, a, ord("="), 16, 1),
        cmd(146, address(2), 1, 4), cmd(9, 1), trap, cmd(10, 1),
        cmd(143, a), cmd(143, 12), cmd(71),
    ])
    assert state["steps"] == 10, state
    state = play(player, root, [
        cmd(43, 15, 1), cmd(158), cmd(109, 15), cmd(97),
        cmd(46, 15), cmd(98), cmd(114, 15), cmd(150, 15),
        cmd(114, -1), cmd(150, -1), cmd(44, 15), cmd(44, 15),
        cmd(73), cmd(44, 15), cmd(45), cmd(131, 15, -1),
        cmd(131, 15, 0), cmd(132, 200), cmd(138, 15),
        cmd(167, 200), cmd(132, 0), cmd(71),
    ])
    assert state["sounds"] == 10, state
    state = play(player, root, [
        cmd(16, 2), cmd(66), cmd(67), cmd(110, 3, 150, 0xff0000),
        cmd(111, 5, 500, 1090), cmd(71),
    ])
    assert state["steps"] == 6, state
    points = [1, 7, 0, 0, 2, 40, 50, 2, 0, 120, 150, 2, 0, 0, 0, 0, 0]
    f0 = struct.pack("<17i", *points)
    archive(directory, "Arc02.dat", "Arc05.dat", [
        (7, b"b0", image()), (8, b"b0", image(True)), (9, b"b0", image(True))
    ])
    resources = [(1, b"f0", f0), (2, b"l0", struct.pack("<i", 2))]
    state = play(player, root, [
        cmd(39,0), layer(0,1,0,1,0,2,1), cmd(47,9999), cmd(168),
        cmd(48,2), cmd(47,0), cmd(49), cmd(164,8), cmd(164,8), cmd(164,9),
        cmd(164,-1), cmd(32,3,7), cmd(112,7), layer(0,0,3,1), cmd(35,101), cmd(71)
    ], extra=resources)
    assert state["visible"] == 0 and state["steps"] == 16, state
    play(player, root, [cmd(164,7)], extra=resources, error="unsupported tone table dimensions")
    play(player, root, [cmd(71)], extra=[(2,b"l0",bytes(5))], error="invalid l0 length")
    state = play(player, root, [
        cmd(39, 0), cmd(3, a, 1), layer(0, 1, 0, a, 0, 9999, 1),
        cmd(115, 0, 3), cmd(8, address(3), ord("="), 1, 1),
        cmd(166, 0, 0), cmd(9, 1), trap, cmd(10, 1),
        layer(0, 4, 1, 0, 1, 100), cmd(167, 300), layer(0, 0, 9999, 1),
        cmd(115, 0, 3), cmd(8, address(3), ord("="), 9999, 2),
        layer(0, 1, 0, 1, 0, 9999, 1), cmd(9, 2), trap, cmd(10, 2),
        cmd(35, 9999), cmd(71)
    ], extra=[(1, b"f0", f0)])
    assert state["visible"] == 0, state
    state = play(player, root, [
        layer(0, 4, 1, 0, 1, 1000), cmd(156), cmd(156), cmd(71),
    ], extra=resources)
    assert state["visible"] == 1 and state["steps"] == 4, state
    r0 = struct.pack("<I", 0)
    for start, speed in [(0, 400), (0, 250), (255, -200)]:
        r0 += struct.pack("<I5d", 1, 0., start, speed, 0., 0.)
    r0 += struct.pack("<5d", .2, 1., 1., 1., 1.)
    state = play(player, root, [
        cmd(39, 0), layer(0, 9, 1, 0, 0, 0), cmd(115, 0, 3),
        cmd(8, address(3), ord("="), 1, 1), cmd(9, 1), trap, cmd(10, 1),
        layer(0, 10, 1, 0, 0, 0), cmd(71)
    ], extra=[(1, b"f0", f0), (2, b"r0", r0)])
    assert state["visible"] == 0, state
    state = play(player, root, [
        cmd(39, 0), layer(0, 2, 1, 0, 1, 40),
        layer(0, 7, 0, 0, 1), layer(0, 7, 1),
        layer(0, 5, 3, 3, 20), cmd(167, 140), cmd(151),
        cmd(167, 50), cmd(152), cmd(167, 40), layer(0, 5, 115),
        layer(0, 3, 1, 1, 0, 50), layer(0, 8, 1, 0, 1, 50),
        layer(0, 6, 1, 1, 0, 1200), layer(0, 6, 1, 0, 1, 0),
        layer(0, 2, 1, 1, 0, 40), cmd(71),
    ], extra=[(1, b"f0", f0)])
    assert state["visible"] == 0, state
    state = play(player, root, [
        cmd(124, 2, 1, 106), cmd(147, 4, 2), cmd(147, 2, -1),
        cmd(125, 4, 1, a), cmd(8, a, ord("="), 106, 1),
        cmd(9, 1), trap, cmd(10, 1), cmd(125, 2, 1, a),
        cmd(8, a, ord("="), 0, 1), cmd(9, 1), trap, cmd(10, 1), cmd(71),
    ])
    assert state["steps"] == 10, state
    state = play(player, root, [
        cmd(101), cmd(162), cmd(5, a, 6, 8), cmd(6, a, a, 12), cmd(7, a, a, -3),
        cmd(8, a, ord("="), 8, 1), cmd(3, address(2), 1), cmd(10, 1),
        cmd(163), cmd(102), cmd(107), cmd(108), cmd(1, 14), trap,
        cmd(8, address(2), ord("="), 1, 1), cmd(0, 1), cmd(9, 1), trap, cmd(10, 1)
    ], extra=[(1, b"a0", cmd(71))])
    assert state["scene"] == 1, state
    # m0 occupies its own ten-millisecond clock. Its terminal row keeps the
    # first layer visible at position 1 after the motion finishes.
    timeline = [500, 50]
    for i in range(1, 51):
        timeline.extend([i*10, 1, 0, 1, i*5, 8+i, 17, 0, 0, 1])
    timeline.extend([1, 0, 1, 1, 0, 0])
    m0 = struct.pack(f"<{len(timeline)}i", *timeline)
    state = play(player, root, [
        cmd(39, 0), cmd(79, 0, 1), cmd(115, 0, 3),
        cmd(8, address(3), ord("="), 1, 1), cmd(9, 1), trap, cmd(10, 1), cmd(71),
    ], extra=[(1, b"f0", f0), (2, b"m0", m0)])
    assert state["visible"] == 1, state

    state = play(player, root, [
        cmd(122, 3), cmd(50, 2, 2, 2, 2), trap, cmd(122, 2), cmd(123),
        cmd(50, 6, 2, 2, 2), cmd(71),
    ], inputs=[dict(frame=1000, pressed=["enter"]), dict(frame=3000, pressed=["enter"])])
    assert state["steps"] == 6, state
    # The choice value is stored separately from the row index.
    inputs = [dict(frame=1000, pressed=["down"]), dict(frame=1400, pressed=["enter"])]
    for opening, tag, finish in [
        (cmd(17), 18, cmd(19, a, 0)),
        (cmd(40, 9999, 9999, 9999), 41, cmd(42, a, 1)),
        (cmd(134, 9999, 9999, 9999), 135, cmd(136, a, 3)),
    ]:
        state = play(player, root, [
            opening, cmd(tag, 53), text("First"), cmd(tag, 87), text("Second"),
            finish, cmd(8, a, ord("="), 87, 1), cmd(9, 1), trap, cmd(10, 1), cmd(71),
        ], inputs=inputs)
        assert state["steps"] == 9, state
    for opening, tag, finish in [
        (cmd(21), 22, cmd(23, 1)),
        (cmd(91, 250, 250, 9999), 92, cmd(93, 0)),
    ]:
        state = play(player, root, [
            opening, cmd(tag, 6), text("First"), cmd(tag, 7), text("Second"),
            finish, trap, cmd(71),
        ], inputs=inputs)
        assert state["steps"] == 7, state
    for key in ["mouse_right", "escape"]:
        state = play(player, root, [
            cmd(40, 9999, 9999, 9999), cmd(41, 1), text("One"), cmd(90, 77),
            cmd(42, a, 0), cmd(8, a, ord("="), 77, 1), cmd(9, 1), trap,
            cmd(10, 1), cmd(71),
        ], inputs=[dict(frame=1200, pressed=[key])])
        assert state["steps"] == 8, state
    state = play(player, root, [
        cmd(91, 9999, 9999, 9999), cmd(92, 5), text("Trap"), cmd(94, 6),
        cmd(93, 0), trap, cmd(71),
    ], inputs=[dict(frame=1200, pressed=["mouse_right"])])
    assert state["steps"] == 6, state
    for restart in [cmd(74), cmd(65)]:
        state = play(player, root, [
            cmd(8, address(-1), ord("="), 0, 1),
            cmd(3, address(-1), 1), cmd(3, a, 42), restart, trap, cmd(10, 1),
            cmd(8, a, ord("="), 0, 2), cmd(75), cmd(9, 2), trap, cmd(10, 2), cmd(71),
        ], inputs=[dict(frame=1000, pressed=["enter"]), dict(frame=2000, pressed=["enter"])])
        assert state["loads"] == 2, state
    play(player, root, [cmd(77, 1)], error="requires project variable_banks")
    play(player, root, [cmd(17), cmd(18, 0), cmd(19, a, 1)], error="incomplete menu")
    state = play(player, root, [
        cmd(13, 2), text("Hello"), cmd(70), cmd(30), text("Hi"),
        cmd(29, 2), cmd(68, 0), cmd(69, 0), cmd(80, 9999), cmd(83),
        cmd(84), cmd(81, a), cmd(82), cmd(84), cmd(24), cmd(61), cmd(71),
    ], inputs=[dict(frame=1000, pressed=["enter"])])
    assert state["steps"] == 17, state
    state = play(player, root, [
        cmd(127, 100, 100, 9999, 0), cmd(128, 8, a), text("A"), cmd(128, 9, 0), text("B"),
        cmd(129, a), cmd(8, a, ord("="), 9, 1), cmd(9, 1), trap, cmd(10, 1), cmd(71),
    ], inputs=inputs)
    assert state["steps"] == 9, state
    # Native e0 button #2 is exclusively enabled for the second visit.
    def button(layer_id, value, call):
        return [layer_id, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, value, call, 0, 0, 0, -1, 0, -1]

    panel = [-1, 0, 0, 0, 2, *button(0, 27, 5), *button(1, 35, -1),
             0, 0, 0, 0, 0, 40, -1, -1, -1]
    points[5] = 140
    second = struct.pack("<17i", *points)
    files = [(1, b"f0", f0), (2, b"f0", second),
             (3, b"e0", struct.pack(f"<{len(panel)}i", *panel)),
             (5, b"a0", cmd(3, address(3), 88) + cmd(54))]
    state = play(player, root, [
        cmd(28, 0, a, 9999), cmd(8, a, ord("="), 27, 1), cmd(9, 1), trap, cmd(10, 1),
        cmd(8, address(3), ord("="), 88, 2), cmd(9, 2), trap, cmd(10, 2),
        cmd(37, 0, 1), cmd(96, 0, 9999), cmd(37, 0, 2), cmd(36, 0, 1, 9999),
        cmd(8, a, ord("="), 35, 3), cmd(9, 3), trap, cmd(10, 3),
        cmd(28, 0, a, 9999), cmd(8, a, ord("="), 40, 4), cmd(9, 4), trap, cmd(10, 4), cmd(71),
    ], extra=files, inputs=[
        dict(frame=1000, pointer=[50, 60], pressed=["mouse_left"]),
        dict(frame=3000, pressed=["enter"]), dict(frame=4500, pressed=["escape"]),
    ])
    assert state["loads"] == 3 and state["stack"] == 0, state
    state = play(player, root, [
        cmd(43, 15, 1), text("Page one"), cmd(24), text("Page two"), cmd(55),
        cmd(53), cmd(99), cmd(53), cmd(56), cmd(99), cmd(95), cmd(57), cmd(71),
    ])
    assert state["sounds"] == 2, state
    state = play(player, root, [
        layer(0, 1, 0, 1, 0, 9999, 1), cmd(25, 0), cmd(115, 0, 1),
        cmd(8, a, ord("="), 9999, 0), cmd(9, 0), trap, cmd(10, 0),
        cmd(26), cmd(115, 0, 1), cmd(8, a, ord("="), 1, 0), cmd(9, 0), trap,
        cmd(10, 0), cmd(27, 0), cmd(26), cmd(149, a), cmd(165, 1, 4), cmd(71),
    ], extra=[(1, b"f0", f0)])
    assert state["visible"] == 0, state
    play(player, root, [cmd(149, 1, 1)], error="expected 1 arguments")
    play(player, root, [cmd(165, a, a)], error="expected N operand")
    state = play(player, root, [
        cmd(101), cmd(107), cmd(126), cmd(130), cmd(50, 6, 5, 5, 5), trap,
        cmd(130), cmd(50, 8, 5, 5, 5), cmd(71)
    ], inputs=[dict(frame=2500, pressed=["enter"])])
    assert state["steps"] == 8, state
    state = play(player, root, [
        cmd(153), cmd(46, 701), layer(0, 1, 0, 1, 0, 9999, 1), cmd(66),
        cmd(50, 0, 0, 0, 0), cmd(154), cmd(115, 0, 1),
        cmd(8, a, ord("="), 1, 1), cmd(9, 1), trap, cmd(10, 1), cmd(71),
    ], inputs=[dict(frame=1100, pressed=["enter"])], extra=[(1, b"f0", f0)])
    assert state["sounds"] == 0 and state["visible"] == 1, state
    assert not {46, 50, 66}.intersection(state["commands"]), state
    assert not state["selectors"], state
    state = play(player, root, [
        cmd(117), cmd(46, 701), cmd(116), cmd(46, 15), cmd(118), cmd(117),
        cmd(46, 15), cmd(119), text("Unread"), cmd(46, 15), cmd(71),
    ], inputs=[dict(frame=n, pressed=["enter"]) for n in (1000, 2000, 3000)])
    assert state["sounds"] == 3, state
    # Fifteen native UI IDs, two thumbnail banks, then matching scenarios,
    # script-controlled visibility variables, and three layout/sound settings.
    x0 = [19, *([7]*19), 2, 1, 2, 2, 5, 6, 3, 0, 0, 0]
    state = play(player, root, [
        cmd(3, address(5), 1), cmd(3, address(6), 1), cmd(160), cmd(161, a),
        cmd(8, a, ord("="), 1, 1), cmd(9, 1), trap, cmd(10, 1),
        cmd(161, a), cmd(8, a, ord("="), 9999, 2), cmd(9, 2), trap, cmd(10, 2),
        cmd(161, a), cmd(8, a, ord("="), 0, 3), cmd(9, 3), trap, cmd(10, 3), cmd(71),
    ], inputs=[dict(frame=n, pointer=pos, pressed=["mouse_left"]) for n, pos in [
        (1000, [100, 200]), (2000, [600, 200]), (3000, [200, 680]),
    ]], extra=[(1, b"a0", cmd(54)), (2, b"a0", cmd(54)),
               (3, b"x0", struct.pack(f"<{len(x0)}i", *x0))])
    assert state["loads"] == 5, state
    state = play(player, root, [
        cmd(46, 15), cmd(157), cmd(46, 15), cmd(157), cmd(71),
    ], inputs=[
        dict(frame=500, pressed=["left"]), dict(frame=1500, pressed=["escape"]),
        dict(frame=2500, pressed=["mouse_right"]),
    ])
    assert state["sounds"] == 2 and abs(state["gains"][0] - 0.95) < 0.001, state
    state = play(player, root, [
        cmd(43, 15, 1), text("Earlier"), cmd(24), text("Now"), cmd(159), cmd(71),
    ], inputs=[
        dict(frame=500, pressed=["wheel_up"]), dict(frame=1000, pressed=["enter"]),
        dict(frame=2000, pressed=["mouse_right"]),
    ])
    assert state["sounds"] == 2, state
    # First-command capture must also work during startup.
    capture(player, root, [cmd(39, 0x0066cc)], [0xcc, 0x66, 0, 255])
    # Place the image at the top left. Verify that the host reuses the
    # image after each mask or tone table is retired.
    points[5:7] = [0, 0]
    corner = [(1, b"f0", struct.pack("<17i", *points)), (2, b"l0", struct.pack("<i", 2))]
    picture = [96, 32, 64, 255]
    background = [51, 102, 153, 255]
    for rows, pixel in [
        ([], picture), ([cmd(47,9999)], background),
        ([cmd(47,9999), cmd(49)], picture), ([cmd(164,8)], [16, 128, 192, 255]),
        ([cmd(164,8), cmd(164,-1)], picture),
        ([layer(0,4,1,0,1,100), cmd(156)], background),
    ]:
        capture(player, root, [cmd(39, 0x996633), layer(0,1,0,1,0,9999,1), *rows],
                pixel, extra=corner)
    assert not list(directory.rglob("*.png"))
    # A single unprotected opening movie, with no audio or borrowed media.
    (directory / "media").mkdir()
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
        "color=c=red:s=160x120:d=0.8:r=20", "-an", "-c:v", "wmv2",
        directory / "media" / "op.wmv",
    ], check=True, timeout=30)
    state = play(player, root, [cmd(72, 0, 0), cmd(71)])
    assert state["steps"] == 2, state
    play(player, root, [cmd(72, 1, 1)], error="no path for movie 1")
    play(player, root, [trap], error="record 0, M# 169")
    play(player, root, [cmd(1, 2)], error="branch target 2 outside scenario")

    # Plain expression records take S before the numeric marker. On this
    # VM A10 refers to decimal address 8 and comparisons bind before +.
    play(player, root, [
        cmd(3, address(8), 7), cmd(139, text("if(A10==7)")[4:], 2),
        cmd(59, text("not a page")[4:]), cmd(9, 2), trap, cmd(10, 2),
        cmd(139, text("if((1+2)==4)")[4:], 3), trap, cmd(9, 3),
        cmd(120), cmd(121), cmd(10, 3), text("Show all"), cmd(87), cmd(33), cmd(71),
    ])
    play(player, root, [cmd(139, text("if(3/0)")[4:], 1), cmd(10, 1)],
         error="invalid expression division")
    play(player, root, [cmd(144, 10, a)], error="invalid M#144 slot")
    play(player, root, [cmd(59)], error="expected one S operand")
    # The only external URL is fixed by the 2018 build. Dismiss the
    # confirmation without opening the browser or making a network request.
    play(player, root, [cmd(170), cmd(71)], inputs=[dict(frame=900, pressed=["escape"])])
    capture(player, root, [
        cmd(39, 0x996633), layer(0, 4, 1, 0, 1, 240), cmd(103), cmd(167, 320),
        cmd(104), cmd(156), cmd(105, 2, 9999), cmd(106, 2),
    ], background, extra=corner)

    # Keep the same saved PC in both fresh processes. Falling through after
    # the load enters a trap. The restored scene must still own its image.
    enter = [dict(frame=1000, pressed=["enter"])]
    play(player, root, [cmd(86), cmd(71)])
    for save, load in [(cmd(85),cmd(86)), (cmd(63,address(2)),cmd(64,address(2)))]:
        prefix = [cmd(3,a,42), cmd(60,text("Chapter A")[4:]), cmd(144,2,a),
                  layer(0,1,0,1,0,9999,1), save]
        checks = [cmd(8,a,ord("="),42,1), cmd(9,1),trap,cmd(10,1),cmd(71)]
        state = play(player,root,prefix+checks,extra=corner,inputs=enter)
        assert state["visible"] == 1, state
        state = play(player,root,[load]+[trap]*(len(prefix)-1)+checks,
                     extra=corner,inputs=enter)
        assert state["loads"] == 2 and state["visible"] == 1, state
    paths = list((root / "state").rglob("cyberworks-v1-*.sav"))
    assert len(paths)==2, paths
    for path in paths:
        raw = path.read_bytes()
        assert raw[:4]==b"CWS1" and raw[16:25]==b"Chapter A"
        assert json.loads(raw[25:])["substitutions"][2]==42
    movie_layer(player, root, points)
    # Global data outlives a process. The ordinary game bank must not leak.
    play(player,root,[cmd(3,address(-5),78),cmd(3,a,88),cmd(34),cmd(71)])
    play(player,root,[cmd(8,address(-5),ord("="),78,1),cmd(9,1),trap,cmd(10,1),
                      cmd(8,a,ord("="),0,2),cmd(9,2),trap,cmd(10,2),cmd(71)])


if __name__ == "__main__":
    with TemporaryDirectory() as path:
        exercise(sys.argv[1], Path(path))
        dispatch_summary()
