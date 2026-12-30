"""Run a self-authored Whale game through the desktop player.

usage: player.py PLAYER
"""
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zlib

MASK = (1 << 64) - 1


def crc64(name):
    crc = MASK
    for byte in name:
        value = (crc >> 56 ^ byte) << 56
        for _ in range(8):
            value = (value << 1 ^ (0x42F0E1EBA9EA3693 if value >> 63 else 0)) & MASK
        crc = (crc << 8 ^ value) & MASK
    return crc ^ MASK


def archive(files):
    """The older layout: a count, rows and the data. Scripts are deflated."""
    title = 0x1234ABCD
    rows, data = b"", b""
    start = 4 + 21 * len(files)
    for path, plain in files:
        name = path.encode("cp932")
        key = crc64(name)
        low = key & 0xFFFFFFFF
        if path.startswith("script/"):
            kind, stored = 2, bytearray(zlib.compress(plain))
            lock = struct.pack("<I", title ^ low)
            for at in range(len(stored) // 4 * 4):
                stored[at] ^= lock[at % 4]
            parts = [0, 0, 0]
        else:
            kind, stored = 0, plain
            parts = [name[len(name) >> n] for n in (1, 2, 3)]
        numbers = (start + len(data), len(stored), len(plain))
        rows += struct.pack("<QB", key, kind ^ key & 0xFF)
        rows += b"".join(struct.pack("<I", n ^ p ^ low) for n, p in zip(numbers, parts))
        data += stored
    return struct.pack("<I", 0x26ACA46E ^ len(files)) + rows + data


def picture():
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    header = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
    pixels = (b"\0" + bytes([20, 80, 140]) * 2) * 2
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b"")


BOOT = """int Width=640,Height=360,seen=0,g_way=0,done=0
string GameName="self test",out=""
screen %Width,%Height,%Width,0
loadSetting "maker",$GameName
sufMessGosub *text_lb
setMessXY 20,260
setMessLine 2,2
setPosition 1
sp 0,"bg/plain.png",0,0
sp_wh 0,32000,18000
draw
loadSqu "embed/main.nut"
funcSqu twice,1
twice 21,%0
if(%0!=42) goto *bad
goto *story

*text_lb
formatMessDraw
*text_loop
setMessDraw %3
eventWaitPT %4,%5,%6
if(%5==1 && %6==3) goto *text_end
if(%3) draw:goto *text_loop
draw2
goto *text_loop
*text_end
endMessDraw
cal %seen+=1
if(%seen==2) saveSave 5,1
clearMess2
return

*load_lb
cal %done=1
return

*bad
saveText "bad.txt"
end
"""
STORY = """*story
cal %g_way=7
sp_xy 0,100,90:draw
【Ａ】「一つ目」
二つ目の{台詞/せりふ}
sp_a 0,10:draw
sp_aa 0,255,200,0,0x110
if(%done) goto *over
cal %g_way=1
三つ目
loadSave 5,1
goto *bad
*over
sp_gxy 0,1,1,%0,%1
getLog 1,$1
addText "way "+$(%g_way)+" at "+$(%0)+" log "+$1
saveText "result.txt"
saveSetting
end
"""
NUT = "function twice(n) { sleep(20); draw(); return n * 2; }\n"


def main(player):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        game = root / "game"
        game.mkdir()
        texts = [("script/0.txt", BOOT), ("script/story.txt", STORY)]
        lines = lambda text: text.replace("\n", "\r\n").encode("cp932")
        (game / "script.dat").write_bytes(archive([(name, lines(text)) for name, text in texts]))
        files = [("bg/plain.png", picture()), ("embed/main.nut", NUT.encode())]
        (game / "arc0.dat").write_bytes(archive(files))
        plan = json.loads(subprocess.check_output([player, "play", game, "--detect-only"]))
        assert plan["engine"] == "Whale", plan
        track = root / "input.json"
        track.write_text(json.dumps([{"frame": n, "pressed": ["mouse_left"]} for n in range(120, 900, 60)]))
        capture = root / "end.png"
        subprocess.run([
            player, "play", game, "--headless", "--no-audio", "--data-dir", root / "state",
            "--frames", "1000", "--input-track", track, "--capture", capture,
        ], check=True, stdout=subprocess.DEVNULL)
        found = {path.name: path for path in (root / "state").rglob("*") if path.is_file()}
        assert "bad.txt" not in found, sorted(found)
        text = found["result.txt"].read_bytes().decode("cp932")
        assert text.startswith("way 7 at 100 log 二つ目の{台詞/せりふ}"), text
        packed = found["setting.dat"].read_bytes()
        assert len(zlib.decompress(packed[4:])) == struct.unpack("<I", packed[:4])[0]
        print("passed")


if __name__ == "__main__":
    main(sys.argv[1])
