# SPDX-License-Identifier: MPL-2.0
"""Synthetic Mode 1 sectors only. Run with python3 -B tools/test_clonecd_iso.py."""
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZipFile

import clonecd_iso as cd


def bcd(n):
    return 16 * (n // 10) + n % 10


def frame(lba, data):
    minutes, ticks = divmod(lba + 150, 4500)
    seconds, frames = divmod(ticks, 75)
    header = cd.SYNC + bytes([bcd(minutes), bcd(seconds), bcd(frames), 1])
    body = header + data.ljust(cd.BLOCK, b"\0")
    return body + cd.edc(body).to_bytes(4, "little") + bytes(284)


def pair(n, width=4):
    return n.to_bytes(width, "little") + n.to_bytes(width, "big")


def record(name, lba, size, folder=False):
    r = bytearray((34 + len(name)) & ~1)
    r[0] = len(r)
    r[2:18] = pair(lba) + pair(size)
    r[25] = 2 if folder else 0
    r[28:32] = pair(1, 2)
    r[32] = len(name)
    r[33:33+len(name)] = name
    return r


def fixture(joliet=True, name="FILE.EXE", body=None):
    if body is None:
        body = bytearray(2060)
        body[:2] = b"MZ"
        body[60:64] = (2046).to_bytes(4, "little")
        body[2046:2050] = b"PE\0\0"
    codec = "utf-16be" if joliet else "ascii"
    primary = bytearray(cd.BLOCK)
    primary[:7] = b"\x01CD001\x01"
    primary[80:88] = pair(28)
    primary[128:132] = pair(cd.BLOCK, 2)
    primary[156:190] = record(b"\0", 20, cd.BLOCK, True)
    root = record(b"\0", 20, cd.BLOCK, True) + record(b"\1", 20, cd.BLOCK, True)
    root += record("APP".encode(codec), 21, cd.BLOCK, True)
    sub = record((name + ";1").encode(codec), 23, len(body))
    sub += record("SMALL.DAT;1".encode(codec), 22, 3)
    result = {16: primary, 20: root, 21: sub, 22: b"abc", 23: body[:2048], 24: body[2048:]}
    if joliet:
        vd = primary.copy()
        vd[0] = 2
        vd[88:91] = b"%/E"
        result[17] = vd
    result[18 if joliet else 17] = b"\xffCD001\x01"
    return result, body


def raw(blocks):
    return b"".join(frame(lba, data) for lba, data in reversed(list(blocks.items())))


def volume(data):
    return cd.Volume(cd.Disc(BytesIO(data), len(data)))


class CloneCdTests(unittest.TestCase):
    def test_edc_and_absolute_bcd(self):
        self.assertEqual(cd.edc(b"123456789"), 0x6EC2EDC4)
        for lba in (-150, -1, 0, 74, 75, 4349, 4350, 166034):
            self.assertEqual(cd.address(frame(lba, b"")), lba)
        for index, bad in ((1, 0), (12, 0x0A), (13, 0x60), (14, 0x75), (15, 2)):
            data = bytearray(frame(0, b""))
            data[index] = bad
            with self.assertRaises(ValueError):
                cd.Disc(BytesIO(data), len(data))

    def test_reordered_primary_and_joliet(self):
        for joliet, name in ((False, "FILE.EXE"), (True, "見本.EXE")):
            sectors, body = fixture(joliet, name)
            disc = volume(raw(sectors) + frame(23, sectors[23]) * 2)
            self.assertEqual(disc.joliet, joliet)
            info = disc.identify("app/" + name.lower())
            self.assertEqual(info["sha256"], sha256(body).hexdigest())
            self.assertEqual(info["size"], len(body))
            self.assertTrue(info["mz"] and info["pe"])

    def test_missing_conflicting_and_bad_edc(self):
        sectors, _ = fixture()
        original = sectors.pop(23)
        corrupt = bytearray(frame(23, original))
        corrupt[104] ^= 1
        for extra, why in [(b"", "missing sector"), (corrupt, "EDC"),
                           (frame(23, original) + frame(23, b"other"), "conflicting")]:
            with self.assertRaisesRegex(ValueError, why):
                volume(raw(sectors) + extra).identify("app/file.exe")

    def test_directory_bounds_names_and_collisions(self):
        for name in ("../bad", "a\\b", "NUL", "A:B", "small.dat"):
            with self.assertRaises(ValueError):
                volume(raw(fixture(name=name)[0])).lookup("APP/SMALL.DAT")
        for offset, bad in [(0, 2), (6, 1), (25, 128), (27, 1)]:
            sectors, _ = fixture()
            sectors[21][offset] = bad
            with self.assertRaises(ValueError):
                volume(raw(sectors)).lookup("APP/FILE.EXE")
        sectors, _ = fixture()
        sectors[21][2:10] = pair(28)
        with self.assertRaisesRegex(ValueError, "exceeds"):
            volume(raw(sectors)).lookup("APP/FILE.EXE")

    def test_explicit_install_only_new_root(self):
        sectors, body = fixture()
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            path = base / "disc.zip"
            with ZipFile(path, "w", ZIP_DEFLATED) as z:
                z.writestr("Disc/Track.img", raw(sectors))
            with cd.image(path, "Disc/Track.img") as disc:
                vol = cd.Volume(disc)
                target = base / "game"
                for bad in ("", "APP", "/APP/FILE.EXE", "../APP/FILE.EXE", "APP//FILE.EXE"):
                    with self.assertRaises(ValueError):
                        vol.install(target, [bad])
                self.assertFalse(target.exists())
                vol.install(target, ["APP/FILE.EXE"])
                self.assertEqual((target / "APP/FILE.EXE").read_bytes(), body)
                with self.assertRaises(FileExistsError):
                    vol.install(target, ["APP/SMALL.DAT"])
                self.assertFalse((target / "APP/SMALL.DAT").exists())

    def test_partial_install_is_removed(self):
        sectors, _ = fixture()
        del sectors[24]
        with tempfile.TemporaryDirectory() as temp:
            target = Path(temp) / "game"
            with self.assertRaisesRegex(ValueError, "missing sector"):
                volume(raw(sectors)).install(target, ["APP/SMALL.DAT", "APP/FILE.EXE"])
            self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main()
