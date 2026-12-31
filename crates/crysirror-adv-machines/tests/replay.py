# SPDX-License-Identifier: MPL-2.0
"""Build original test scenes directly in the three binary formats and play them."""
import argparse
import io
import json
import os
import shutil
from pathlib import Path
import struct
import subprocess
import tempfile
import wave

from PIL import Image


def words(*values):
    return struct.pack(f"<{len(values)}I", *values)


def pajamas(folder):
    table = b"PJADV_TF0001" + words(3) + b"River\0Bridge\0I crossed the bridge.\0"
    # First option loops. The second leads to the only spoken line.
    script = b"PJADV_SF0001" + bytes(20) + words(
        0x80010102, 1, 0x01010101, 0x01010203, 16, 40, 0x01010203, 22, 72,
        0x01010301, 0x80000307, 2, 0, 29, 0, 0x30000, 0)
    files = b"PJADV_FL0001" + words(2) + b"sky.epa".ljust(32, b"\0") + b"line.wav".ljust(32, b"\0")
    sky = b"EP\0\0" + words(1, 2, 1) + bytes([6, 10, 50, 20, 60, 30, 70])
    buf = io.BytesIO()
    with wave.open(buf, "wb") as stream:
        stream.setparams((1, 2, 22050, 0, "NONE", "PCM"))
        stream.writeframes(b"\0\0"*2205)
    parts = {"SCENARIO.DAT": script, "textdata.dat": table, "filename.dat": files,
             "SKY.EPA": sky, "line.wav": buf.getvalue()}
    index = payload = b""
    entries = [*parts.items(), ("SKY.EPA", sky)]
    for _, item in entries:
        index += words(len(payload), len(item))
        payload += item
    (folder / "archive.dat").write_bytes(b"GAMEDAT PAC2" + words(len(entries)) +
        b"".join(name.encode().ljust(32, b"\0") for name, _ in entries) + index + payload)


def nekosdk(folder, scroll=False, streak=None):
    def node(key, nxt, speaker, text, opcode=5, args=()):
        data = words(key, 0, 0, opcode) + words(*args).ljust(128, bytes(1)) + words(nxt) + bytes(64)
        for value in ["", speaker, text] + [""]*30:
            raw = value.encode("cp932") + b"\0"
            data += words(len(raw)) + raw
        return data
    (folder / "script").mkdir(exist_ok=True)
    if streak is not None:
        # A pixel alternates on each axis. Horizontal smearing must leave
        # the green channel intact, vertical smearing the red channel.
        image = Image.new("RGB", (800, 600))
        if 6 <= streak <= 11 or streak in (38,39,40,54,55):
            image.putdata([(255*(x%2),255*(y%2),96) for y in range(600) for x in range(800)])
        else:
            image.paste((224, 64, 96), (0,0,800,600))
        image.save(folder / "grid.bmp")
        mask_name = ""
        if streak == 2:
            mask_name = "split.bmp"
            mask = Image.new("RGB", (800,600))
            mask.paste((255,255,255),(400,0,800,600))
            mask.save(folder / mask_name)
        nodes = [node(1,2,"grid.bmp","",10), node(2,3,"","",6),
                 node(3,4,"","",12,(32,64,96)), node(4,5,mask_name,"",9,(streak,2400)),
                 node(5,0,"","Stop.")]
        (folder / "script/test.bin").write_bytes(b"NEKOSDK_ADVSCRIPT2\0" + words(len(nodes)) + b"".join(nodes))
        return
    if scroll:
        Image.new("RGB", (1280, 720), (120,120,120)).save(folder / "base.bmp")
        Image.new("RGB", (640, 90), (128,128,128)).save(folder / "light.bmp")
        Image.new("RGB", (90, 360), (128,128,128)).save(folder / "shade.bmp")
        # Move the background by its native slot. x=100 is now exposed.
        move = (0,110,0,100) + (0,)*12 + (1,)
        nodes = [node(1, 6, "base.bmp", "", 10),
                 node(6, 2, "", "", 18, move),
                 node(2, 3, "light.bmp", "", 90, (120,0,0,1000,1)),
                 node(3, 4, "shade.bmp", "", 91, (121,120,0,1000,2)),
                 node(4, 5, "", "", 9), node(5, 0, "", "Stop.")]
        (folder / "script/test.bin").write_bytes(b"NEKOSDK_ADVSCRIPT2\0" + words(len(nodes)) + b"".join(nodes))
        return
    (folder / "script/test.bin").write_bytes(b"NEKOSDK_ADVSCRIPT2\0" + words(3) +
        node(90, 14, "", "Rain at noon.") + node(91, 0, "", "unreachable", 999) +
        node(14, 0, "Nao", "The sky is clear."))


def age(folder, legacy=False, movie=None, flags=4, composite=False, mask=False, reveal=False, movies=False, filters=False, routing=False, fades=False, drawings=False, echo=None, gesture=False, acif=False, sys3=b"288"):
    def script(code, message, calls=()):
        raw = (message.encode("cp932") + b"\0")
        literal = bytes(v ^ 255 for v in raw).ljust((len(raw)+3)//4*4, b"\0")
        n = len(code) + 8 + len(literal)//4 + 1
        if drawings and calls:
            code[code.index(0x389) + 10] = len(code) + 9
        return (b"SYS3"+sys3+b" " if legacy else b"SYS4485 " if echo is not None else b"SYS4482 ") + words(2, 0, 1, 0, 0, 0, 28, 0, n, len(calls), n, 0, n+len(calls)) + words(
            *code, 0x6e, 0, 0, 2, len(code)+9, 0x72, 0, 0, 2) + literal + words(*calls)
    cue = io.BytesIO()
    with wave.open(cue, "wb") as stream:
        stream.setparams((1, 2, 22050, 0, "NONE", "PCM"))
        stream.writeframes(b"\0\0"*2205)
    resource = cue.getvalue()
    setup = [0xb4, 0, 2, 0, 1, 0xb5, 0, 1, 0xb6, 0, 1]
    if acif:
        # Keep three alpha bands while repainting their original green RGB.
        # The job that blits the repainted slot must still see the ACIF plane.
        assert legacy
        def section(data):
            return words(len(data), 0, len(data)) + data
        info = bytes(20) + words(150, 80, 32 << 16) + bytes(24)
        mask_row = bytes(50) + bytes([128]) * 50 + bytes([255]) * 50
        resource = (b"ACGF" + words(2, 0) + section(info)
                    + section(bytes([0, 255, 0, 0]) * (150 * 80))
                    + b"ACIF" + words(2, 0, 0, 150, 80) + section(mask_row * 80))
        setup = [0x0a, 0, 2, 0, 3,
                 0x20, 0, 3, 0, 0, 0, 0, 0, 150, 0, 80, 0, 0x0000ff,
                 0x20, 0, 1, 0, 0, 0, 0, 0, 800, 0, 600, 0, 0xff0000,
                 0x11, 0, 3, 0, 1, 0, 0, 0, 0, 0, 150, 0, 80, 0, 0, 0, 0, 0, 1,
                 0x21, 0, 1, 0, 0]
    elif legacy:
        # Mirror a narrow stripe onto the right, then crossfade into slot zero.
        setup.extend([0x20, 0, 1, 0, 0, 0, 0, 0, 800, 0, 600, 0, 0x204060])
        setup.extend([0x20, 0, 1, 0, 0, 0, 0, 0, 50, 0, 600, 0, 0xA03010])
        setup.extend([0x17, 0, 1, 0, 1, 0x23, 0, 1, 0, 0, 0x22, 0, 0, 0, 0])
        setup.extend([0x25, 0, 0, 0, 1, 0, 2])
    else:
        setup.extend([0x25a, 0, 0x204060, 0x2bd, 0, 1])
        # Draw three separate retained quads. Their arrays are reused
        # immediately, testing that creation snapshots vertex attributes.
        for slot, rgb in [(4, 0x00ff00), (5, 0x0000ff)]:
            setup.extend([0x1f8, 0, slot, 0, 4, 0, 4, 0, 0])
            setup.extend([0x20b, 0, slot, 0, 0, 0, 0, 0, 4, 0, 4, 0, 255, 0, rgb])
        for i in range(4):
            setup.extend([0x55, 3, 20+i, 0, 255])
            setup.extend([0x55, 3, 30+i, 0, 0xffffff])
        for j in range(3):
            handle = 2050+j
            for i, (x, y) in enumerate([(0, 0), (1, 0), (1, 1), (0, 1)]):
                for dest, v in [(0, 80+80*j+x*60), (4, 50+y*60)]:
                    bits, = struct.unpack("<I", struct.pack("<f", v))
                    setup.extend([0x2d5, 4, dest+i, 1, bits])
            setup.extend([0x320, 0, handle, 4, 0, 4, 4, 4, 8, 3, 20, 3, 30, 4, 12, 4, 16, 0, 4, 0, 1])
            if not j:
                setup.extend([0x322, 0, handle, 0, 0, 0, 255, 0, 0xff0000])
            for stage in range(j):
                setup.extend([0x321, 0, handle, 0, stage, 0, 4+stage])
        # Capture just the middle quad, then sample the frozen pixels
        # through another handle. The neighbours must remain transparent.
        setup.extend([0x1f8, 0, 6, 0, 320, 0, 140, 0, 0,
                      0x20d, 0, 6, 0x20e, 0x222, 0, 2051, 0, 1,
                      0x20d, 0, 0xffffffff,
                      0x1fb, 0, 2054, 0, 6, 0, 0, 0, 0, 0, 320, 0, 140, 0, 320, 0, 0])
    if composite:
        # Render a live red quad to slot 7. After the clock finishes its
        # source becomes yellow for one presentation. Freeze, then restore
        # the original red. Screen positions must differ on both pages.
        setup.extend([0x1f8, 0, 7, 0, 320, 0, 140, 0, 1,
                      0x1fb, 0, 2055, 0, 7, 0, 0, 0, 0, 0, 320, 0, 140, 0, 320, 0, 160,
                      0x250, 0, 2055, 0, 7, 0, 2050, 0, 1, 0, 20, 0, 0, 0, 0, 0, 180, 0, 0, 0, 80,
                      0x21c, 0x322, 0, 2050, 0, 0, 0, 255, 0, 0xffff00, 0x20c, 0x224,
                      0x322, 0, 2050, 0, 0, 0, 255, 0, 0xff0000])
    if movie is not None:
        setup = [0x1f8, 0, 42, 0, 320, 0, 240, 0, 0,
                 0x1fb, 0, 7, 0, 42, 0, 0, 0, 0, 0, 320, 0, 240, 0, 100, 0, 90,
                 0x20f, 0, 3, 0, 42, 0, flags, 0x1fa, 0, 42, 0x1f7, 0, 7, 0, 1]
    if mask:
        # Show the masked copy at a separate position. Red should be
        # revealed through white, then hidden by the terminal fill.
        setup = [0x1f8, 0, 41, 0, 320, 0, 240, 0, 0,
                 0x20b, 0, 41, 0, 0, 0, 0, 0, 320, 0, 240, 0, 255, 0, 0xff0000,
                 0x1f8, 0, 42, 0, 320, 0, 240, 0, 0,
                 0x1fb, 0, 6, 0, 41, 0, 0, 0, 0, 0, 320, 0, 240, 0, 0, 0, 0,
                 0x1fb, 0, 7, 0, 42, 0, 0, 0, 0, 0, 320, 0, 240, 0, 400, 0, 0,
                 0x24d, 0, 7, 0, 42, 0, 6, 0, 1, 0, 0, 0, 0, 0, 320,
                 0, 240, 0, 0, 0, 3, 0, 0, 0, 800, 0x21c, 0x224, 0x1f7, 0, 6, 0, 1]
    if reveal:
        setup = [0x1f8, 0, 9, 0, 800, 0, 600, 0, 0,
                 0x20b, 0, 9, 0, 0, 0, 0, 0, 800, 0, 600, 0, 255, 0, 0x00ff00,
                 0x1fb, 0, 9, 0, 9, 0, 0, 0, 0, 0, 800, 0, 600, 0, 0, 0, 0,
                 0x1f8, 0, 2, 0, 800, 0, 600, 0, 0,
                 0x20b, 0, 2, 0, 0, 0, 0, 0, 800, 0, 600, 0, 255, 0, 0xff0000,
                 0x20c, 0x26, 0, 2, 0, 50, 0, 20, 0, 0]
    if filters:
        setup = []
        def cmd(op, *values):
            setup.append(op)
            for value in values:
                setup.extend((0, value))
        for slot in [8, 9, 10, 11]:
            cmd(0x1f8, slot, 800, 600, 0)
        cmd(0x20b, 8, 0, 0, 800, 600, 255, 0xff0000)
        cmd(0x20b, 9, 0, 0, 800, 600, 255, 0x00ff00)
        # Mixed scale through scratch 32. Grey must survive the later
        # mosaic and blur and appear on the right side of the screen.
        cmd(0x32, 8, 10, 0, 0, 800, 300, 0, 0, 400, 600)
        cmd(0x33, 10, 11, 0, 0, 400, 600)
        cmd(0x35, 11, 10, 0, 0, 400, 600, 0, 0, 400, 600, 7)
        cmd(0x37, 10, 9, 0, 0, 400, 600, 400, 0, 400, 600, 10)
        cmd(0x36, 8, 9, 20)
        cmd(0x1fb, 9, 9, 0, 0, 800, 600, 0, 0)
    if movies:
        setup = []
        for slot, x in [(41, 0), (42, 400)]:
            setup.extend([0x1f8, 0, slot, 0, 320, 0, 240, 0, 0,
                          0x20b, 0, slot, 0, 0, 0, 0, 0, 320, 0, 240, 0, 255, 0, 0xff0000,
                          0x1fb, 0, slot, 0, slot, 0, 0, 0, 0, 0, 320, 0, 240, 0, x, 0, 0])
        def check(op, slot, expected):
            # Fail on a wrong script result, even when the rendered page is correct.
            setup.extend([op, 3, 80, 0, slot, 0x5a, 3, 81, 3, 80, 0, expected & 0xffffffff,
                          0xa0, 3, 81, 0, 0xffffffff, 0, 0xfffffff0])
        check(0x23a, 42, 0)
        check(0x23f, 42, -1)
        check(0x23e, 42, -1)
        setup.extend([0x236, 0, 3, 0, 41, 0, 1, 0, 0,
                      0x241, 0, 3, 0, 42, 0, 6, 0, 400, 0, 1200])
        check(0x23a, 42, 1)
        check(0x23f, 42, 2000)
        check(0x23e, 42, 1200)
        setup.extend([0x246, 0, 42, 0, 200, 0x21c])
        check(0x23a, 42, 0)
        check(0x23a, 41, 1)
        setup.extend([0x245, 0, 41, 0, 1300])
        check(0x23e, 41, 1300)
        setup.extend([0x238, 0, 350, 0x21c])
        check(0x23a, 41, 1)
        setup.extend([0x1fa, 0, 41])
        check(0x23a, 41, 0)
        check(0x23f, 41, -1)
        check(0x23e, 41, -1)
    if fades:
        cue = io.BytesIO()
        with wave.open(cue, "wb") as stream:
            stream.setparams((1, 2, 48000, 0, "NONE", "PCM"))
            stream.writeframes(struct.pack("<h", 8000) * 4800)
        resource = cue.getvalue()
        # B4 load, BA repeat on extended SFX 30. Use real input waits so
        # the first fade completes, then cancel and query before fading in.
        setup = [0xb4,0,2,0,30,0xba,0,30,0x72,0,0,
                 0x360,0,0,0,30,0,480,0x72,0,0,
                 0x35b,0,0,0,30,0x1be,3,88,0,30,
                 0xa0,3,88,0,0xffffffff,0,0xfffffff0,0x72,0,0,
                 0x35f,0,0,0,30,0,480]
    if routing:
        # One PCM file with four constant test intervals. Only intervals
        # two (intro) and four (loop) should be audible in the offline mix.
        cue = io.BytesIO()
        with wave.open(cue, "wb") as stream:
            stream.setparams((1, 2, 48000, 0, "NONE", "PCM"))
            stream.writeframes(b"".join(struct.pack("<h", v) * 4800
                                        for v in (0, 9000, 0, -9000)))
        resource = cue.getvalue()
        # Initial VM preparation runs before the first input packet.
        # Wait for an explicit advance on a frame with two live contacts.
        setup = [0x72, 0, 0, 0x2fc, 3, 90, 3, 91, 3, 92, 3, 93, 3, 94,
                 0x2fd, 3, 80, 3, 10, 3, 20, 3, 30, 3, 40, 0, 2]
        def expect(index, value):
            # Take the invalid jump on any mismatching register.
            setup.extend([0x5a, 3, 81, 3, index, 0, value, 0xa0, 3, 81, 0, 0xffffffff, 0, 0xfffffff0])
        for item in [(90,1), (91,300), (92,250), (93,18), (94,9),
                     (80,2), (10,300), (11,100), (21,55), (41,4)]:
            expect(*item)
        setup.extend([0x308, 0, 1, 0x2fc, 3, 90, 3, 91, 3, 92, 3, 93, 3, 94])
        expect(90,0)
        expect(91,300)
        setup.extend([0x308,0,0,0x353,0,960,0,620,0x35c,0,100,0,100,
                      0x35d,0,300,0,100,0,0xffffffff,0xb7,0,2])
    if gesture:
        # On input resume, poll Enter and the gesture separately. Only
        # the action-6 callback reaches the text. Fallthrough halts.
        setup = [0x30a,0,6,0,5,0xfb,0,6,0,17,0x72,0,0,0xff,0x100,0x100,1]
    if echo is not None:
        cue = io.BytesIO()
        with wave.open(cue, "wb") as stream:
            stream.setparams((1, 2, 48000, 0, "NONE", "PCM"))
            stream.writeframes(struct.pack("<h", 9000) * 1000 + bytes(22000))
        resource = cue.getvalue()
        # Configure 100% wet, no feedback, 100 ms. Check the kind before
        # creating the source. Only the armed load should use the delay.
        setup = [0x35a,0,0,0,1,0,100,0,0,0,100,
                 0x363,0,0,0,1,0,int(echo),0x364,0,0,0,1,3,88,
                 0x5a,3,81,3,88,0,1,0xa0,3,81,0,0xffffffff,0,0xfffffff0,
                 0xb4,0,2,0,1,0xb5,0,1]
    if drawings:
        # Freeze a red drawing in a target. Its clone follows a changed
        # brush and moves after the first effect frame. The source is erased.
        setup = [0x384,0,1,0,255,0,0xff0000,
                 0x390,0,7,0,1,0,60,0,60,0,40,0,20,0,0,
                 0x1f8,0,6,0,160,0,120,0,0,
                 0x20d,0,6,0x20e,0x222,0,7,0,1,
                 0x20d,0,0xffffffff,
                 0x1fb,0,9,0,6,0,0,0,0,0,160,0,120,0,320,0,0,
                 0x21d,0,7,0,8,0x1f7,0,7,0,1,
                 0x384,0,1,0,255,0,0x00ff00,
                 0x39b,0,8,0,0,0,100,0,140,0,0,0x21c,
                 0x384,0,3,0,255,0,0xff00ff,
                 0x387,0,0,5,0,0,26,0,400,0,5,0,0,0,1,0,6,
                 0x388,0,0,0,2,0,2,
                 0x389,0,1,0,0,0,440,0,90,2,0,0,0,
                 0x38f,0,10,0,3,0,1,0,80,0,160,0,2]
    first = script([*setup, 0x70, 0, 0, 0, 650, 0, 160, 0, 65, 0, 110, 3, 0, 1, 0x71, 0, 0],
                   "Back from the harbor.", [len(setup)+11])
    second = script([], "A ship arrives.")
    directory = words(1) + b"DATA1.ALF".ljust(256, b"\0") + words(3 if movie is None else 4)
    directory += b"start.bin".ljust(64, b"\0") + words(0, 0, 0, len(first))
    directory += b"port.bin".ljust(64, b"\0") + words(0, 1, len(first), len(second))
    directory += (b"mask.agf" if acif else b"bell.wav").ljust(64, b"\0") + words(0, 2, len(first)+len(second), len(resource))
    if movie is not None:
        directory += b"test.mpg".ljust(64, b"\0") + words(0, 3, len(first)+len(second)+len(resource), len(movie))
        resource += movie
    if routing:
        directory += words(12, 0, 1, 2)
    packed = b"".join(b"\xff" + directory[i:i+8] for i in range(0, len(directory), 8))
    ini, header = ("sys3ini.bin", b"S3IC"+sys3+b" ") if legacy else ("sys4ini.bin", b"S4IC485 " if echo is not None else b"S4IC482 ")
    (folder / ini).write_bytes(header.ljust(0x108, b"\0") + words(800, 600)
        + bytes(0x1c) + words(len(directory), len(directory), len(packed)) + packed)
    (folder / "Data1.alf").write_bytes(first + second + resource)


def age_composite(folder):
    age(folder, composite=True)


def age3(folder):
    age(folder, legacy=True)


def test_pj_playlist(player, output):
    """Exercise the nonmodal graphic layer via the real desktop media service."""
    root = output.resolve() / "pj-playlist"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    clips = bytearray(32 + 104 * 3)
    clips[:13] = b"PJADVLISTFILE"
    clips[20:24] = words(3)
    for i, color in enumerate(["blue", "red", "yellow"]):
        name = f"{i}.mpg"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        f"color={color}:s=320x240:r=25:d=3", "-c:v", "mpeg1video",
                        "-f", "mpeg", "-y", game / name], check=True, timeout=30)
        row = 32 + 104 * i
        clips[row:row+len(name)] = name.encode()
        clips[row+64:row+68] = words(0xffffffff)
    (game / "clips.lst").write_bytes(clips)
    (game / "screen.def").write_text("layer=v_none\nsrclist=clips.lst\nxpos=14\nypos=16\n")
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"screen".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0The end.\0")
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + words(
        0x04000004, 6, 1, 0, 0x01000502, 1000,
        0x04060304, 6, 1, 0, 0x01000502, 1000,
        0x04060103, 6, 0, 0x80000406, 0, 16, 20, 0x30000, 0))
    for frame, expected in [(35, (0,0,1)), (95, (1,0,0)), (155, (1,1,0))]:
        capture = root / f"{frame}.png"
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                     "--data-dir", qa, "--frames", str(frame), "--capture", capture],
                                    env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                    capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-900:]
        report = json.loads(result.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        state = report["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as im:
            rgb = im.getpixel((100,100))[:3]
        assert all(abs(v - 255 * ref) < 28 for v,ref in zip(rgb,expected)), (frame,rgb,state)
        assert state["lines"] == int(frame == 155), state
    print("PJADV movie layer, indexed jump, advance and concurrent dialogue passed.")


def test_movie(player, output):
    """Use a generated color field. This exercises the real movie decoder."""
    path = output.resolve() / "pj-movie"
    game = path / "game"
    game.mkdir(parents=True, exist_ok=True)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                    "color=blue:s=320x240:r=25:d=1", "-c:v", "mpeg1video",
                    "-f", "mpeg", "-y", game / "test.mpg"], check=True, timeout=30)
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + words(
        0x05030002, 1, 0x05030101, 0x80000406, 0, 16, 20, 0x30000, 0))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0The end.\0")
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"test.mpg".ljust(32, b"\0"))
    for frame in [24, 160]:
        capture = path / f"{frame}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", path / "qa", "--frames", str(frame), "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "3"},
                                capture_output=True, timeout=45)
        (path / f"{frame}.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-900:]
        report = json.loads(result.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        state = report["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as image:
            r, g, b = image.convert("RGB").getpixel((400, 300))
        if frame == 24:
            assert b > 220 and r < 20 and g < 20 and state["lines"] == 0
        else:
            assert b < 20 and state["waiting"] and state["lines"] == 1
    print("PJADV movie pixels and return to dialogue passed.")
    path = output.resolve() / "age-movie"
    game = path / "game"
    game.mkdir(parents=True, exist_ok=True)
    clip = (output.resolve() / "pj-movie/game/test.mpg").read_bytes()
    click = path / "enter.json"
    click.write_text(json.dumps([dict(frame=22, pressed=["enter"])]))
    for flags, frame in [(1, 35), (4, 35), (5, 35), (0, 155)]:
        age(game, movie=clip, flags=flags)
        capture = path / f"flags-{flags}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", path / "qa", "--frames", str(frame),
                                 "--input-track", click, "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-900:]
        report = json.loads(result.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        state = report["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as im:
            rgb = im.convert("RGB")
            r,g,b = rgb.getpixel((180,150))
            assert rgb.getpixel((60,60))[2] < 20
            if flags in (1,5):
                assert b > 220 and r < 20 and g < 20 and state["lines"] == 0, (flags,state,r,g,b)
            else:
                assert b < 20 and state["waiting"] and state["lines"] == 1, (flags,state,r,g,b)
    print("AGE packed movie surface, service skip, protected first playback and EOF passed.")


    # Only white has a full green component. Swap halves at the midpoint
    # of a 2 s clip retimed to 800 ms. Neither a still nor 1x playback works.
    source = ("color=blue:s=320x240:r=25:d=2,"
              "drawbox=x=160:w=160:h=240:color=white:t=fill:enable='lt(t,1)',"
              "drawbox=x=0:w=160:h=240:color=white:t=fill:enable='gte(t,1)'")
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source,
                    "-c:v", "mpeg1video", "-f", "mpeg", "-y", path / "mask.mpg"],
                   check=True, timeout=30)
    age(game, movie=(path / "mask.mpg").read_bytes(), mask=True)
    for frame in (15, 40, 105):
        capture = path / f"mask-{frame}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", path / "qa", "--frames", str(frame),
                                 "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-600:]
        state = json.loads(result.stdout.splitlines()[-1])["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as im:
            rgb = im.convert("RGB")
            red = [rgb.getpixel((x, 80))[0] for x in (60, 460, 660)]
            assert red[0] < 20, (frame, state, red)
            if frame < 105:
                bright, dark = (2, 1) if frame == 15 else (1, 2)
                assert not state["lines"] and red[bright] > 220 and red[dark] < 20, (frame, state, red)
            else:
                assert state["waiting"] and state["lines"] == 1 and max(red) < 20, (frame, state, red)
    print("AGE movie mask green channel, source isolation, terminal fill and wait passed.")
    age(game, movie=(path / "mask.mpg").read_bytes(), movies=True)
    for frame in (16, 40, 65, 129):
        capture = path / f"surfaces-{frame}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", path / "qa", "--frames", str(frame),
                                 "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"5"},
                                capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-500:]
        state = json.loads(result.stdout.splitlines()[-1])["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as im:
            a, b = [im.getpixel((x, 70))[:3] for x in (80, 480)]
            if frame == 16:
                assert a[2] > 220 and a[0] < 30 and b == (255, 0, 0), (frame, state, a, b)
            elif frame == 40:
                assert a[0] < 30 and min(b) > 220 and not state["lines"], (frame, state, a, b)
            elif frame == 65:
                assert min(a) > 220 and min(b) > 220 and not state["lines"], (frame, state, a, b)
            else:
                assert max(a) < 20 and min(b) > 220 and state["lines"] == 1, (frame, state, a, b)
    print("AGE concurrent movie, delay, duration, seek, service, hold and release passed.")


def test_mark_blits(player, output):
    root = output.resolve() / "pj-blit"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"wait".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0Test.\0")
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) +
        words(0x80020302, 1, 0x80000307, 0, 16, 20, 1, 0, 0))
    (game / "graphic.def").write_text("[wait]\nxpos=110\nypos=130\nanime=tile.anm\n")
    palette = [(172, 19, 27), (15, 181, 56), (22, 51, 227)]
    tile = Image.new("RGB", (48, 48), palette[0])
    for i in [1, 2]:
        tile.paste(palette[i], (0, 16*i, 16, 16*i+16))
    tile.save(game / "atlas.png")
    code = words(24, 3, 0,0,48,16,0,0, 41, 3, 16,0,16,16,0,16,9,
                 42, 3, 32,0,16,16,0,32,9, 5, 20000, 0)
    (game / "tile.anm").write_bytes(b"ANM1" + words(1,48,48+len(code)) +
        b"\x03atlas.png".ljust(32,b"\0") + code)
    capture = root / "mark.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
            "--frames", "100", "--capture", capture, "--data-dir", qa],
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
    (root / "mark.log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-500:]
    with Image.open(capture) as image:
        pixels = [image.convert("RGB").getpixel((118 + 16*i, 138)) for i in range(3)]
        assert pixels == palette, pixels
    print("PJADV retained mark blits through the image service passed.")


def test_picture_children(player, output):
    root = output.resolve() / "pj-children"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"base".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(0))
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) +
        words(0x04000004, 1, 1, 0, 0x01000502, 20000))
    (game / "graphic.def").write_text(
        "[base]\ntype=normal\nsrc=base.png\nxpos=100\nypos=100\nanime=base.anm\n"
        "[leaf]\ntype=normal\nsrc=green.png\nxpos=200\nypos=100\nalpha=0\nanime=leaf.anm\n")
    base = (183, 43, 26)
    leaf = (23, 185, 55)
    Image.new("RGB", (36, 36), base).save(game / "base.png")
    Image.new("RGB", (36, 36), leaf).save(game / "green.png")
    fade = words(12, 255, 170, 0)
    (game / "leaf.anm").write_bytes(b"ANM1" + words(0, 16, 16 + len(fade)) + fade)
    for op, end, expected in [(15, 0, [base, leaf]), (28, 22, [base, (0, 0, 0)]),
                              (15, 19, [(0, 0, 0)] * 2)]:
        code = words(op, 1, 0, 5, 170, end, 0)
        (game / "base.anm").write_bytes(b"ANM1" + words(1, 48, 48 + len(code)) +
            b"\x11leaf".ljust(32, b"\0") + code)
        capture = root / f"{op}-{end}.png"
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "100", "--capture", capture, "--data-dir", qa],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
        (root / f"{op}-{end}.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0 and b"static graphic only" not in result.stderr, result.stderr[-500:]
        with Image.open(capture) as image:
            pixels = [image.convert("RGB").getpixel((x, 112)) for x in (114, 214)]
            assert pixels == expected, (op, end, pixels)
    print("PJADV graphic attachment, independent fade, child and owner release passed.")


def test_speaker(player, output):
    root = output.resolve() / "speaker"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(2) +
        b"label".ljust(32, b"\0") + b"avatar".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0Test.\0")
    colors = [(250, 54, 76), (34, 190, 88)]
    tiles = Image.new("RGB", (64, 32))
    directory = bytearray(b"PJGraphicDef" + words(2))
    for i, name in enumerate([b"label", b"avatar"]):
        tiles.paste(colors[i], (32*i, 0, 32*(i+1), 32))
        record = bytearray(5752)
        struct.pack_into("<32s32s", record, 68, name, b"sheet.png")
        struct.pack_into("<ff", record, 5620, 100+200*i, 120)
        struct.pack_into("<4i", record, 5704, 32*i, 0, 32, 32)
        directory.extend(record)
    tiles.save(game / "sheet.png")
    (game / "graphic.bin").write_bytes(directory)
    with tempfile.TemporaryDirectory(dir=root) as qa:
        for phase, op in [("both", []), ("removed", [0x06010202, 16])]:
            (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) +
                words(0x06010001, 0x06010106, 16, 1, 0, 2, 0, *op, 0x80000307, 0, 16, 20, 1, 0, 0))
            capture = root / f"{phase}.png"
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "100", "--capture", capture, "--data-dir", qa],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
            (root / f"{phase}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-500:]
            assert json.loads(result.stdout.splitlines()[-1])["runtime"]["sessions"][0]["native"]["waiting"]
            with Image.open(capture) as image:
                pixels = [image.convert("RGB").getpixel((x, 128)) for x in (110, 310)]
                assert pixels == (colors if not op else [(0, 0, 0)] * 2), (phase, pixels)
    print("PJADV speaker registration, name and portrait atlas, and removal passed.")


def test_capture(player, output):
    root = output.resolve() / "group-capture"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"tiles.tga".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(0))
    tiles = Image.new("RGBA", (800, 600), (190, 51, 23, 255))
    tiles.paste((12, 36, 127, 255), (400, 0, 800, 600))
    tiles.save(game / "tiles.tga")
    code = words(0x01030903, 80, 60, 0x04000004, 901, 1, 0,
                 0x04040207, 2, 901, 0, 0, 200, 600,
                 0x04040905, 2, 901, 400, 0, 0x04040404, 2, 0, 0, 0x04040a03, 2, 901,
                 0x04000b03, 0, 6, 0x04040004, 7, 80, 60, 0x04040c02, 7,
                 0x04041003, 7, 12, 0x01000502, 10000)
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + code)
    with tempfile.TemporaryDirectory(dir=root) as qa:
        capture = root / "merged.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
            "--frames", "150", "--capture", capture, "--data-dir", qa],
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
        (root / "capture.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-500:]
        data = next(Path(qa).rglob("thumb012.gra")).read_bytes()
        assert data[:16] == b"THUM" + words(0, 80, 60)
        reduced = Image.frombytes("RGBA", (80, 60), data[16:], "raw", "BGRA")
        with Image.open(capture) as full:
            for image in (full.convert("RGB"), reduced.convert("RGB")):
                for x in (1, 3, 5, 7):
                    actual = image.getpixel((image.width * x // 8, image.height // 2))
                    expected = tiles.getpixel((500 if x == 1 else 100 * x, 300))[:3]
                    assert max(abs(a - b) for a, b in zip(actual, expected)) <= 1, (actual, expected)
    print("PJADV group composition and scaled object writeback passed.")


def test_thumbnail(player, output):
    root = output.resolve() / "thumb"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"source.tga".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(0))
    Image.new("RGBA", (32, 32), (190, 51, 23, 255)).save(game / "source.tga")
    with tempfile.TemporaryDirectory(dir=root) as qa:
        for phase, code in [
            ("write", [0x01030903, 32, 32, 0x01031204, 2012, 10, 0,
                       0x04040103, 5, 1, 0x04040a03, 5, 2012, 0x04040302, 5,
                       0x01031103, 2012, 10, 0x04000102, 2012]),
            ("read", [0x01031204, 2012, 10, 1]),
        ]:
            (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + words(*code, 0x01000502, 10000))
            capture = root / f"{phase}.png"
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "100", "--capture", capture, "--data-dir", qa],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
            (root / f"{phase}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-500:]
            if phase == "write":
                saved = list(Path(qa).rglob("thumb010.gra"))
                assert len(saved) == 1, saved
                assert saved[0].read_bytes() == b"THUM" + words(0, 32, 32) + bytes([23, 51, 190, 255]) * 1024
            else:
                with Image.open(capture) as image:
                    assert image.convert("RGB").getpixel((10, 10)) == (190, 51, 23)
    print("PJADV THUM save and separate-process readback passed.")


def test_read_skip(player, output):
    # A shared read database must outlive the VM. The boundary table is
    # deliberately unsorted, and seeing a page alone cannot mark it read.
    root = output.resolve() / "read-skip"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    # Record the values seen on entry, then change the persistent settings
    # and apply a temporary zero delay. The next process must read 12 and 7.
    code = [0x131, 3, 1, 0x1a2, 3, 1, 0x7f, 3, 2, 0x1a2, 3, 2,
            0xc5, 0, 1, 3, 3, 0x1a2, 3, 3, 0xc7, 0, 2, 3, 4, 0x1a2, 3, 4,
            0xc6, 0, 1, 0, 6500, 0x1ba, 0, 2, 0, 0,
            0x141, 0, 12, 0x1b5, 0, 7, 0x74, 0, 0,
            0x1ca, 0, 1, 0x70, 0, 0, 0, 640, 0, 120, 0, 40, 0, 40]
    boundaries = []
    for _ in range(2):
        boundaries.append(len(code))
        code.extend([0x71, 0, 0, 0x6e, 0, 0, 2, 0, 0x72, 0, 0])
    code.append(2)
    for i, text in zip(boundaries, [b"First.\0", b"Second.\0"]):
        code[i+7] = len(code)
        code.extend(struct.unpack("<II", bytes(v ^ 255 for v in text).ljust(8, b"\0")))
    n = len(code)
    script = b"SYS4438 " + words(2, 0, 1, 0, 0, 0, 28, 2, n, 0, n+2, 0, n+2)
    (game / "scene.bin").write_bytes(script + words(*code, *reversed(boundaries)))
    with tempfile.TemporaryDirectory(dir=root) as qa:
        for phase, click, lines in [("show", False, 1), ("advance", True, 2), ("restart", False, 2)]:
            input_path = root / f"{phase}.json"
            input_path.write_text(json.dumps([dict(frame=45, pressed=["enter"])] if click else []))
            result = subprocess.run([player.resolve(), "play", game / "scene.bin",
                "--headless", "--no-audio", "--frames", "100", "--data-dir", qa,
                "--input-track", input_path], capture_output=True, timeout=40,
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"})
            (root / f"{phase}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-500:]
            info = json.loads(result.stdout.splitlines()[-1])
            state = info["runtime"]["sessions"][0]["native"]
            assert state["lines"] == lines and state["waiting"], (phase, state)
            profile, = Path(qa).rglob("age-profile.json")
            saved = json.loads(profile.read_text())
            assert saved["ints"] == ({"1": 8, "2": 5, "3": -1, "4": 1} if phase == "show"
                                     else {"1": 12, "2": 7, "3": 6500, "4": 0}), saved
            history = saved["read"]
            assert history["enabled"]
            assert history["seen"] == ({} if phase == "show" else {"0": [1]}), history
    print("AGE show, advance, commit and separate-process read skip passed.")


def test_age_fades(player, output):
    root = output.resolve() / "age-fades"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, fades=True)
    track = root / "input.json"
    track.write_text(json.dumps([dict(frame=i, pressed=["enter"]) for i in (45, 100, 125)]))
    with tempfile.TemporaryDirectory(dir=root) as qa:
        pcm = Path(qa) / "test.wav"
        r = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                            "--data-dir", qa, "--frames", "190", "--input-track", track],
            capture_output=True, timeout=60,
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "2",
                 "CRYSIRROR_HEADLESS_PCM_WAV": str(pcm), "CRYSIRROR_HEADLESS_PCM_RANGE": "1:189"})
        (root / "fades.log").write_bytes(r.stderr + r.stdout)
        assert r.returncode == 0, r.stderr[-1000:]
        report = json.loads(r.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        assert report["runtime"]["sessions"][0]["native"]["lines"] == 1
        with wave.open(str(pcm), "rb") as stream:
            assert stream.getframerate() == 48000
            samples = [abs(l) for l, _ in struct.iter_unpack("<hh", stream.readframes(stream.getnframes()))]
        # Average over a frame. Check both ramps and the silence between
        # them, including the cancel on an already completed fade.
        def level(i):
            return sum(samples[i*800:(i+1)*800]) / 800
        levels = [level(i) for i in (38, 62, 92, 114, 142, 180)]
        a, b, c, d, e, f = levels
        assert a > 100 and c < 1 and d < 1 and abs(a-f) < 2, levels
        assert 0.2*a < b < 0.8*a and 0.2*a < e < 0.8*a, levels
    print("AGE extended SFX fade-out, silent playing state and fade-in passed.", levels)


def test_age_routing(player, output):
    root = output.resolve() / "age-routing"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, routing=True)
    track = root / "contacts.json"
    # Publish both contacts on each input tick.
    packet = [dict(id=9, x=300, y=250, flags=18), dict(id=4, x=100, y=55, flags=2)]
    track.write_text(json.dumps([dict(frame=i, touches=packet, pressed=["enter"] if i == 16 else []) for i in range(120)]))
    with tempfile.TemporaryDirectory(dir=root) as qa:
        pcm = Path(qa) / "test.wav"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", qa, "--frames", "120", "--input-track", track],
            capture_output=True, timeout=60,
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2",
                 "CRYSIRROR_HEADLESS_PCM_WAV":str(pcm), "CRYSIRROR_HEADLESS_PCM_RANGE":"1:119"})
        (root / "routing.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-1000:]
        report = json.loads(result.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        assert report["runtime"]["sessions"][0]["native"]["lines"] == 1
        profile, = Path(qa).rglob("age-profile.json")
        assert json.loads(profile.read_text())["window_size"] == [960,620]
        with wave.open(str(pcm),"rb") as stream:
            left = [l for l, r in struct.iter_unpack("<hh",stream.readframes(stream.getnframes()))]
        # Ignore device ramps at discontinuities. A whole-file loop or
        # silence on a missing track cannot meet both conditions.
        assert 4500 <= sum(x > 100 for x in left) <= 5100
        assert all(x < -100 for x in left[-24000:])
    print("AGE touch, client resize, numbered PCM intro and repeat passed.")


def test_neko_transitions(player, output):
    for selector in range(56):
        root = output.resolve() / f"neko-transition-{selector}"
        game = root / "game"
        game.mkdir(parents=True, exist_ok=True)
        nekosdk(game, streak=selector)
        # Scattered incoming pieces start a full diagonal offscreen.
        # Check their landing in the second half, alongside the outgoing
        # versions at the corresponding phase of their flight.
        late = selector in (36,37)
        label = "second-half" if late else "first-half"
        capture = root / f"{label}.png"
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                     "--data-dir", qa, "--frames", "110" if late else "34", "--capture", capture],
                capture_output=True, timeout=60,
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2"})
        (root / f"{label}.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-1000:]
        with Image.open(capture) as im:
            rgb = im.convert("RGB")
            assert rgb.size == (800,600), rgb.size
            if 41 <= selector <= 52:
                vertical = selector in (43,44,47,48,51,52)
                n = rgb.width if vertical else rgb.height
                strip = [rgb.getpixel((v,300) if vertical else (400,v))[0] for v in range(n)]
                assert max(strip) >= 222 and min(strip) < 219, (selector,min(strip),max(strip))
                if selector % 2:
                    assert abs(min(strip) - 32) <= 2
                else:
                    assert min(strip) > 34
                assert (strip[0] < 219) == (selector < 49)
                for v in range(0,n,17):
                    assert strip[v] == rgb.getpixel((v,130) if vertical else (130,v))[0]
                print("NekoSDK blind", selector, "red range", min(strip), max(strip))
                continue
            if selector in (0,2):
                halves=sorted(rgb.getpixel((x,165))[0] for x in (200,600))
                assert halves==([32,32] if selector==0 else [32,224]), (selector, halves)
                print("NekoSDK immediate/mask",selector,halves)
                continue
            if selector in (1,53):
                red=rgb.getchannel("R").getextrema()
                assert 34 < red[0] <= red[1] < 222, (selector,red)
                print("NekoSDK full-screen",selector,"red range",red)
                continue
            if selector in (3,4,5):
                colors = set(rgb.crop((0,0,96,96)).getchannel("R").tobytes())
                assert len(colors)==2 and min(colors)<=34 and max(colors)>=222, (selector,colors)
                if selector != 5:
                    assert rgb.crop((0,0,4,4)).tobytes()==rgb.crop((4,4,8,8)).tobytes()
                else:
                    assert len(set(rgb.crop((0,0,4,4)).getchannel("R").tobytes()))==1
                print("NekoSDK dissolve", selector, "old and new visible")
                continue
            if selector < 12 or 38 <= selector <= 40:
                for axis in (0,1):
                    line = [rgb.getpixel((v,300) if axis == 0 else (400,v))[axis] for v in range(600)]
                    changes = sum(a!=b for a,b in zip(line, line[1:]))
                    reduced = selector in ((6,7,10,11,38,40) if axis == 0 else (8,9,10,11,39,40))
                    if reduced and selector >= 38:
                        assert max(line)-min(line)<230, (selector,axis,changes)
                    else:
                        assert (changes < 160 if reduced else changes == 599), (selector,axis,changes)
                    if selector % 2:
                        assert 0 < min(line) and max(line) < 255, (selector,min(line),max(line))
                print("NekoSDK mosaic", selector, "axes and blend checked")
                continue
            if selector <= 17:
                red = rgb.getpixel((400,300))[0]
                assert 34 < red < 222, (selector,red)
                axis = 0 if selector <= 14 else 1
                def line(i):
                    return rgb.getpixel((0,i) if axis == 0 else (i,0))[0]
                assert len(set(line(i) for i in range(500)))>1
                assert all(line(i)==line(i+3) for i in range(0,500,4))
                print("NekoSDK wave",selector,"red at center",red)
                continue
            if 30 <= selector <= 37:
                red = rgb.getchannel("R")
                lo,hi = red.getextrema()
                assert hi-lo > 8, (selector,lo,hi)
                assert lo>=30 and hi<=226, (selector,lo,hi)
                print("NekoSDK triangles",selector,"red range",lo,hi)
                continue
            if 22 <= selector <= 29:
                edge, center = [rgb.getpixel(p)[0] for p in ((3,3),(400,300))]
                incoming = selector in (22,23,26,27)
                assert abs(edge-(224 if incoming else 32))<=2, (selector,edge,center)
                if selector % 2:
                    assert 34 < center < 222, (selector,center)
                else:
                    assert abs(center-(32 if incoming else 224))<=2, (selector,center)
                print("NekoSDK rotation",selector,"red edge/center",edge,center)
                continue
            if selector < 22:
                edge, center = [rgb.getpixel(p)[0] for p in ((3,3),(400,300))]
                print("NekoSDK zoom", selector, "red edge/center", edge,center)
                assert abs(edge - (224 if selector<20 else 32))<=2
                if selector % 2:
                    assert 34 < center < 222
                else:
                    assert abs(center - (32 if selector<20 else 224))<=2
                continue
            axis = selector - 54
            same = [0,0]
            for x in range(200,600,3):
                for y in range(160,440,5):
                    p = rgb.getpixel((x,y))
                    assert abs(p[2]-96)<3, p
                    for k in (0,1):
                        same[k] += int(p[k] > 127) == ((x,y)[k] % 2)
            print("NekoSDK transition", selector, "unchanged channels", same)
            assert same[axis]<5000 and same[1-axis]>7400, same


def test_neko_scroll(player, output):
    root = output.resolve() / "neko-scroll"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    nekosdk(game, scroll=True)
    capture = root / "scroll.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", qa, "--frames", "60", "--capture", capture],
            capture_output=True, timeout=60,
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2"})
    (root / "scroll.log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-1000:]
    with Image.open(capture) as im:
        rgb = im.convert("RGB")
        assert rgb.getpixel((100,180))[0] < 10
        base,add,sub,overlap = [rgb.getpixel(p)[0] for p in ((300,180),(300,30),(150,180),(150,30))]
        print("NekoSDK normal, add, subtract, overlap", base, add, sub, overlap)
        assert add > base + 10 and sub < base - 10 and abs(overlap - base) < 4


def test_age_gesture(player, output):
    root = output.resolve() / "age-gesture"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, gesture=True)
    for gesture in (4, 5):
        track = root / f"input-{gesture}.json"
        track.write_text(json.dumps([dict(frame=16, pressed=["enter"], touch_gesture=gesture)]))
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                     "--data-dir", qa, "--frames", "60", "--input-track", track],
                capture_output=True, timeout=60,
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2"})
        track.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-1000:]
        report = json.loads(result.stdout.splitlines()[-1])
        state = report["runtime"]["sessions"][0]["native"]
        assert state["halted"] == (gesture == 4) and state["lines"] == int(gesture == 5), state
    print("AGE gesture mapping and nonmatching gesture passed.")


def test_age_echo(player, output):
    starts = []
    for armed in (False, True):
        root = output.resolve() / ("age-wet" if armed else "age-dry")
        game = root / "game"
        game.mkdir(parents=True, exist_ok=True)
        age(game, echo=armed)
        with tempfile.TemporaryDirectory(dir=root) as qa:
            pcm = Path(qa) / "test.wav"
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                     "--data-dir", qa, "--frames", "60"],
                capture_output=True, timeout=60,
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2",
                     "CRYSIRROR_HEADLESS_PCM_WAV":str(pcm), "CRYSIRROR_HEADLESS_PCM_RANGE":"1:59"})
            (root / "echo.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-1000:]
            report = json.loads(result.stdout.splitlines()[-1])
            assert not report["window_created"] and not report["audio_emitted"]
            with wave.open(str(pcm),"rb") as stream:
                assert stream.getframerate() == 48000
                frames = list(struct.iter_unpack("<hh", stream.readframes(stream.getnframes())))
            active = [i for i,(l,r) in enumerate(frames) if max(abs(l),abs(r)) > 100]
            assert 940 <= len(active) <= 1010, (armed,len(active))
            assert active[-1] - active[0] < 1010
            starts.append(active[0])
    assert abs(starts[1] - starts[0] - 4800) <= 2, starts
    print("AGE dry and fully wet pulse offsets", starts)


def age_mesh_frame(player, output, version, assets, extra=()):
    code = [0x25a,0,0x102030, 0x2bd,0,1, 0x329,0,1,0,4,
            0x32d,0,255,0,0xffffff, 0x330,0,40,0,4, *extra, 0x72,0,0, 2]
    return age_script_frame(player, output, version, "mesh", words(*code), assets)


def age_script_frame(player, output, version, name, program, assets=()):
    assert len(program) % 4 == 0
    n = len(program) // 4
    script = b"SYS" + version + b" " + words(2,0,1,0,0,0,28,0,n,0,n,0,n) + program
    root = output.resolve() / ("age-" + name + "-" + version.decode("ascii"))
    directory = words(1) + b"DATA1.ALF".ljust(256, b"\0") + words(1 + len(assets))
    archive = bytearray()
    for i, (name, data) in enumerate([(b"start.bin", script), *assets]):
        directory += name.ljust(64, b"\0") + words(0, i, len(archive), len(data))
        archive += data
    packed = b"".join(b"\xff" + directory[i:i+8] for i in range(0, len(directory), 8))
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "sys4ini.bin").write_bytes((b"S4IC" + version[1:] + b" ").ljust(0x108, b"\0") + words(800, 600)
        + bytes(0x1c) + words(len(directory), len(directory), len(packed)) + packed)
    (game / "Data1.alf").write_bytes(archive)
    capture = root / "triangles.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--frames", "65", "--data-dir", qa, "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "2"},
                                capture_output=True, timeout=60)
    capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-900:]
    report = json.loads(result.stdout.splitlines()[-1])
    assert not report["window_created"] and not report["audio_emitted"]
    return Image.open(capture).convert("RGB")


def test_age_republished_surface(player, output):
    # A retained layer still displays the old image while a draw block
    # publishes an identical replacement. Erasing that layer must not
    # invalidate the replacement when the next block recreates its slot.
    def cmd(op, *args):
        return words(op, *(word for arg in args for word in (0, arg)))

    def block(rgb):
        return (cmd(0x1f4) + cmd(0x1f8, 13, 100, 40, 0)
                + cmd(0x20b, 13, 0, 0, 100, 40, 255, rgb)
                + cmd(0x1fb, 17000, 13, 0, 0, 100, 40, 200, 100)
                + cmd(0x1f5) + cmd(0x20c))

    # Keep a second object visible so the erase presents a nonempty frame.
    program = (cmd(0x1f8, 15, 100, 40, 0)
               + cmd(0x20b, 15, 0, 0, 100, 40, 255, 0xffff00)
               + cmd(0x1fb, 17100, 15, 0, 0, 100, 40, 0, 0)
               + block(0xff0000) * 2 + cmd(0x1f7, 17000, 1) + cmd(0x20c)
               + block(0x00ff00) + cmd(0x72, 0) + words(2))
    image = age_script_frame(player, output, b"4415", "republished", program)
    assert image.getpixel((40, 20)) == (255, 255, 0)
    assert image.getpixel((240, 120)) == (0, 255, 0)
    print("AGE republished surface survives old layer retirement.")


def test_age_range_rotation(player, output):
    # Rotate around the first object's top left corner. The second
    # rectangle sits at the exclusive upper bound of the range.
    program = words(
        0x1f8, 0, 2, 0, 100, 0, 40, 0, 0,
        0x20b, 0, 2, 0, 0, 0, 0, 0, 100, 0, 40, 0, 255, 0, 0xff0000,
        0x1fb, 0, 20, 0, 2, 0, 0, 0, 0, 0, 100, 0, 40, 0, 200, 0, 100,
        0x1fb, 0, 22, 0, 2, 0, 0, 0, 0, 0, 100, 0, 40, 0, 500, 0, 100,
        0x217, 0, 20, 0, 200, 0, 100, 0, 0,
        0x255, 0, 20, 0, 2, 0, 0, 0, 0, 0, 1, 0, 90,
        0x20c, 0x72, 0, 0, 2)
    image = age_script_frame(player, output, b"4438", "range-rotation", program)
    red = (255, 0, 0)
    assert image.getpixel((180, 170)) == red
    assert image.getpixel((270, 120)) != red
    assert image.getpixel((570, 120)) == red
    print("AGE range rotation, anchor and exclusive upper bound passed.")


def test_age_transition_scratch(player, output):
    # A normal fade releases surface 32. Fast-forward to white leaves
    # it resident, even if the source picture doesn't exist. Present
    # the same two objects afterwards to distinguish the two paths.
    for skip in (False, True):
        program = words(
            0x1f8, 0, 2, 0, 800, 0, 600, 0, 0,
            0x20b, 0, 2, 0, 0, 0, 0, 0, 800, 0, 600, 0, 255, 0, 0xff0000,
            0x88, 0, int(skip), 0x24, 0, 999 if skip else 2, 0, 3,
            0x88, 0, 0,
            0x1fb, 0, 1, 0, 2, 0, 0, 0, 0, 0, 800, 0, 600, 0, 0, 0, 0,
            0x1fb, 0, 2, 0, 32, 0, 0, 0, 0, 0, 400, 0, 600, 0, 0, 0, 0,
            0x20c, 0x72, 0, 0, 2)
        image = age_script_frame(player, output, b"4433", "scratch-" + str(int(skip)), program)
        left, right = [image.getpixel((x, 100)) for x in (80, 720)]
        assert right == (255, 0, 0), (skip, right)
        assert left == ((255, 255, 255) if skip else right), (skip, left)
    print("AGE fade scratch release and direct finalization passed.")


def test_age_vertical(player, output):
    # 0x80 selects window 7. Its 80px height takes exactly two full
    # cells. The next pair wraps into the column on the left.
    setup = [0x25a,0,0x102030, 0x2bd,0,1, 0x74,0,0, 0x75,0,40,
             0x76,0,0xffffff, 0x80,0,7, 0x70,0,0,0,500,0,80,0,70,0,60,
             0x7a,0,0,0,200,0,0, 0x1d9,0,0,0,1]
    literal = bytes(x ^ 255 for x in "山川風雨".encode("cp932") + b"\0").ljust(12, b"\0")
    program = words(*setup, 0x6e,0,0,2,len(setup)+9, 0x72,0,0,2) + literal
    image = age_script_frame(player, output, b"4443", "vertical", program)
    mask = image.getchannel("R").point(lambda v: 255 if v > 96 else 0)
    hits = [mask.crop((x,y,x+40,y+40)).histogram()[255]
            for x in (270,230) for y in (60,100)]
    assert min(hits) > 20, (hits, mask.getbbox())
    assert not mask.crop((312,50,500,160)).getbbox(), mask.getbbox()
    print("AGE vertical two-column glyph coverage", hits)


def test_age_x_tint(player, output):
    # This tint is already in the material varying. Applying it a second
    # time in the host layer would visibly darken the triangle.
    model = b"""xof 0303txt 0032
Frame root {
  Mesh { 3; -0.5;1;4;, 0.5;1;4;, 0;0;4;; 1; 3;0;1;2;;
    MeshMaterialList {1;1;0; Material{1;1;1;1;;0;0;0;0;;0;0;0;;}}
  }
}"""
    tint = (0x332,0,40,0,2,0,255,0,0x4080c0)
    image = age_mesh_frame(player, output, b"4443", [(b"plain.x", model)], tint)
    rgb = image.getpixel((400,180))
    assert max(abs(x-y) for x,y in zip(rgb, (64,128,192))) <= 1, rgb
    # A 180 degree replacement moves the triangle below the origin.
    # Check that the service wait also publishes a timed final pose.
    half_turn = (0x336,0,40,0,0,0,0,0,2,0,180)
    tween = (0x339,0,40,0,10,0,50,0,0,0,0,0,2,0,180,0x21c)
    for name, motion in [("rotation", half_turn), ("tween", tween)]:
        moved = age_mesh_frame(player, output/name, b"4443", [(b"plain.x", model)], tint+motion)
        assert moved.getpixel((400,180)) == (16,32,48), name
        assert moved.getpixel((400,420)) == rgb, name
    print("AGE X material tint, axis rotation and timed wait passed.", rgb)


def test_age_cmo(player, output):
    """Two meshes share a DDS. Draw the farther triangle last."""
    def text(value):
        raw = value.encode("utf-16le")
        return words(len(raw) // 2) + raw

    def triangle(width, height, z, rgba):
        material = text("Paint")
        material += struct.pack("<17f", 0,0,0,1, 1,1,1,1, 0,0,0,1, 1, 0,0,0,1)
        # Offset U into the second texel, one whole turn past the right edge.
        material += struct.pack("<16f", 1,0,0,0, 0,1,0,0, 0,0,1,0, 1.5,0,0,1)
        material += text("Basic") + text("Swatch.dds") + words(*([0] * 7))
        mesh = text("Triangle") + words(1) + material + b"\0"
        mesh += words(1, 0,0,0,0,1, 1,3) + struct.pack("<3H", 0,1,2) + words(1,3)
        for x,y in [(-width, height), (width, height), (0, 0)]:
            mesh += struct.pack("<10f4B2f", x,y,z, 0,0,-1, 1,0,0,1, *rgba, 0.25,0.5)
        return mesh + words(0) + struct.pack("<10f", 0,0,z,4, -width,0,z, width,height,z)

    cmo = words(2) + triangle(.5,1,4,(128,255,0,255)) + triangle(1.5,2,6,(0,0,255,255))
    dds = bytearray(128)
    dds[:4] = b"DDS "
    struct.pack_into("<6I", dds, 4, 124,0x100f,1,2,8,0)
    struct.pack_into("<II4s", dds, 76, 32,4,b"DX10")
    struct.pack_into("<I", dds, 108, 0x1000)
    dds += words(28,3,0,1,0) + bytes((0,255,0,255, 200,60,180,255))
    image = age_mesh_frame(player, output, b"4482", [(b"scene.CmO", cmo), (b"SWATCH.DDS", dds)])
    samples = [image.getpixel(p) for p in [(400,180), (300,110), (20,20)]]
    for actual, expected in zip(samples, [(100,60,0), (0,0,180), (16,32,48)]):
        assert max(abs(x-y) for x,y in zip(actual, expected)) <= 1, samples
    print("AGE CMO depth, UV transform, wrapping and vertex colours passed.", samples)


def test_age_acif(player, output):
    for rev in (b"288", b"309", b"321", b"324", b"335"):
        check_age_acif(player, output, rev)


def check_age_acif(player, output, rev):
    root = output.resolve() / ("age-acif-" + rev.decode("ascii"))
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, legacy=True, acif=True, sys3=rev)
    capture = root / "bands.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--frames", "90", "--data-dir", qa, "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "2"},
                                capture_output=True, timeout=45)
    capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-900:]
    report = json.loads(result.stdout.splitlines()[-1])
    assert not report["window_created"] and not report["audio_emitted"]
    image = Image.open(capture).convert("RGB")
    bands = [image.getpixel((x, 40)) for x in (25, 75, 125)]
    assert bands == [(255, 0, 0), (127, 0, 127), (0, 0, 255)], bands
    print("AGE SYS3" + rev.decode("ascii"), "ACIF after surface repaint passed.", bands)


def test_age_drawings(player, output):
    root = output.resolve() / "age-drawings"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, drawings=True)
    capture = root / "drawings.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", qa, "--frames", "180", "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                capture_output=True, timeout=45)
    capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-1000:]
    report = json.loads(result.stdout.splitlines()[-1])
    assert not report["window_created"] and not report["audio_emitted"]
    state = report["runtime"]["sessions"][0]["native"]
    assert state["lines"] == 1, state
    with Image.open(capture) as im:
        a, b, c, d = [im.getpixel(p)[:3] for p in [(60,60),(200,60),(380,60),(200,95)]]
        # The text slot uses a distinct brush and centered alignment.
        ink = [(x,y) for y in range(120,290) for x in range(620)
               if (lambda r,g,b: r > 150 and g < 70 and b > 150)(*im.getpixel((x,y))[:3])]
        assert len(ink) > 80, len(ink)
        assert all(80 <= x < 520 and 160 <= y < 250 for x,y in ink)
        assert abs(min(x for x,y in ink) + max(x for x,y in ink) - 600) < 20
    assert a == d and b == (0,255,0) and c == (255,0,0), (a,b,c,d)
    print("AGE vector target, clone, erase, brush rebinding and effect wait passed.")


def test_filters(player, output):
    root = output.resolve() / "age-filters"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, filters=True)
    for frame in (64, 160, 260):
        capture = root / f"filter-{frame}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", root / "qa", "--frames", str(frame), "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-500:]
        state = json.loads(result.stdout.splitlines()[-1])["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as im:
            a, b = [im.getpixel((x, 100))[:3] for x in (80, 720)]
        if frame == 64:
            assert a == b == (255, 0, 0), (a, b, state)
        else:
            assert a == (0, 255, 0) and b == (76, 76, 76), (a, b, state)
        assert state["lines"] == int(frame == 260), state
    print("AGE scaled copy, grey, mosaic, blur and transition resume passed.")


def test_reveal(player, output):
    root = output.resolve() / "age-reveal"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    age(game, reveal=True)
    for frame in (32, 105):
        capture = root / f"strip-{frame}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", root / "qa", "--frames", str(frame), "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-500:]
        state = json.loads(result.stdout.splitlines()[-1])["runtime"]["sessions"][0]["native"]
        if frame == 32:
            with Image.open(capture) as im:
                a, b = [im.getpixel((x, 100))[:3] for x in (80, 720)]
                assert a == (255, 0, 0) and b == (0, 255, 0) and not state["lines"], (a, b, state)
        else:
            assert state["lines"] == 1 and state["waiting"], state
    print("AGE wipe over the previous frame and script resumption passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--movie", action="store_true", help="Exercise PJADV movies with local ffmpeg")
    args = parser.parse_args()
    test_speaker(args.player, args.output)
    test_picture_children(args.player, args.output)
    test_mark_blits(args.player, args.output)
    test_thumbnail(args.player, args.output)
    test_capture(args.player, args.output)
    test_read_skip(args.player, args.output)
    test_age_routing(args.player, args.output)
    test_neko_scroll(args.player, args.output)
    test_neko_transitions(args.player, args.output)
    test_age_gesture(args.player, args.output)
    test_age_echo(args.player, args.output)
    test_age_republished_surface(args.player, args.output)
    test_age_range_rotation(args.player, args.output)
    test_age_transition_scratch(args.player, args.output)
    test_age_vertical(args.player, args.output)
    test_age_x_tint(args.player, args.output)
    test_age_cmo(args.player, args.output)
    test_age_acif(args.player, args.output)
    test_age_drawings(args.player, args.output)
    test_age_fades(args.player, args.output)
    test_reveal(args.player, args.output)
    test_filters(args.player, args.output)
    if args.movie:
        if not shutil.which("ffmpeg"):
            parser.error("--movie requires ffmpeg")
        test_movie(args.player, args.output)
        test_pj_playlist(args.player, args.output)
    def probe(entry):
        result = subprocess.run([args.player.resolve(), "play", entry, "--headless", "--no-audio",
            "--frames", "30", "--data-dir", args.output.resolve() / "negative-qa"],
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"},
            capture_output=True, timeout=30)
        return result

    for build in [pajamas, nekosdk, age, age3, age_composite]:
        root = args.output.resolve() / build.__name__
        game = root / "game"
        game.mkdir(parents=True, exist_ok=True)
        build(game)
        images = []
        for name, events in [("before", []), ("after", [{"frame": 30, "pressed": ["mouse_left"], "pointer": [400, 318]}])]:
            if build == age_composite and events:
                events[0]["frame"] = 130
            track = root / f"{name}.json"
            track.write_text(json.dumps(events))
            capture = root / f"{name}.png"
            result = subprocess.run([args.player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "180" if build == age_composite else "65", "--input-track", track, "--capture", capture, "--data-dir", root / "qa"],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"},
                capture_output=True, timeout=90)
            (root / f"{name}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-900:]
            report = json.loads(result.stdout.splitlines()[-1])
            assert not report["window_created"] and not report["audio_emitted"]
            state = report["runtime"]["sessions"][0]["native"]
            print(build.__name__, name, state, flush=True)
            assert state["lines"] == (0 if build == pajamas else 1) + int(bool(events))
            assert state["waiting"] or state["choosing"]
            if build in (age, age3):
                assert state["module"] == (0 if events else 1)
            with Image.open(capture) as image:
                image = image.convert("RGB")
                assert image.size == (800, 600) and max(image.getextrema()[0]) > 180
                if build == pajamas:
                    r,g,b = image.getpixel((25,25))
                    assert r > g > b > 0, (r,g,b)
                if build == age_composite:
                    assert image.getpixel((415, 233)) == (255, 255, 0), image.getpixel((415, 233))
                    assert image.getpixel((495, 233)) == (32, 64, 96)
                    assert image.getpixel((95, 73)) == (255, 0, 0)
                if build in (age, age3):
                    assert image.getpixel((25, 25)) == (32, 64, 96), image.getpixel((25, 25))
                if build == age3:
                    assert image.getpixel((775, 25)) == (160, 48, 16)
                if build == age:
                    for i in range(3):
                        for dx, dy in [(10, 42), (50, 18)]:
                            rgb = image.getpixel((80+80*i+dx, 50+dy))
                            frozen = image.getpixel((400+80*i+dx, 50+dy))
                            assert frozen == (rgb if i == 1 else (32, 64, 96)), (i, frozen)
                            assert rgb[i] > 249 and sum(rgb)-rgb[i] < 6, (i, rgb)
                images.append(image.tobytes())
        assert images[0] != images[1]

    with tempfile.TemporaryDirectory(dir=args.output.resolve()) as temp:
        game = Path(temp)
        bad = bytearray((args.output / "pajamas/game/archive.dat").read_bytes())
        bad[-1] ^= 1
        (game / "archive.dat").write_bytes(bad)
        failure = probe(game)
        assert failure.returncode != 0, failure.stdout

    # A common extension or conventional filename must not claim the project.
    with tempfile.TemporaryDirectory(dir=args.output.resolve()) as temp:
        game = Path(temp)
        for filename in ("script.bin", "scenario.dat", "sys4ini.bin"):
            (game / filename).write_bytes(b"unrelated file")
        assert b"no supported game engine" in probe(game).stderr
        raw = bytearray((args.output / "nekosdk/game/script/test.bin").read_bytes())
        (game / "a.bin").write_bytes(raw)
        struct.pack_into("<I", raw, 19 + 4 + 12, 0xbeef)
        (game / "b.bin").write_bytes(raw)
        assert b"multiple ADV scripts" in probe(game).stderr
        assert probe(game / "a.bin").returncode == 0
        failure = probe(game / "b.bin")
        assert failure.returncode != 0 and b"unsupported ADVScript2 node opcode 0xbeef" in failure.stderr
        print("Unrelated files, ambiguous entry, explicit selection and unsupported opcode passed.")


if __name__ == "__main__":
    main()
