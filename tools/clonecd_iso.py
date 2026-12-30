#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Inspect a local CloneCD MODE1/2352 image or install explicitly named files.

Index by the recorded absolute BCD address. Check EDC and duplicate payloads
on every requested sector. Do not attempt correction or infer missing blocks.
"""
import argparse
from array import array
from contextlib import contextmanager
from dataclasses import asdict, dataclass
import hashlib
import json
from pathlib import Path
import unicodedata
from zipfile import BadZipFile, ZipFile

from local_assets import output_root

FRAME, BLOCK = 2352, 2048
SYNC = b"\0" + b"\xff" * 10 + b"\0"
MAX_LBA = 100 * 60 * 75 - 150
RESERVED = {"NUL", "CON", "PRN", "AUX"} | {f"{p}{i}" for p in ("COM", "LPT") for i in range(1, 10)}


def _remainder(x):
    for _ in range(8):
        x = (x >> 1) ^ (0xD8018001 if x & 1 else 0)
    return x


_EDC = tuple(map(_remainder, range(256)))


def edc(data):
    value = 0
    for byte in data:
        value = (value >> 8) ^ _EDC[(value ^ byte) & 255]
    return value


def address(frame):
    if frame[:12] != SYNC or frame[15] != 1:
        raise ValueError("expected MODE1/2352 sync and mode")
    m, s, f = frame[12:15]
    if any(v & 15 > 9 for v in (m, s, f)) or m >= 0xA0 or s >= 0x60 or f >= 0x75:
        raise ValueError("invalid BCD sector address")
    minutes, seconds, ticks = (10 * (v >> 4) + (v & 15) for v in (m, s, f))
    return (minutes * 60 + seconds) * 75 + ticks - 150


class Disc:
    def __init__(self, source, length):
        self.source = source
        self.frames, rest = divmod(length, FRAME)
        if rest or not 0 < self.frames <= 2 * MAX_LBA:
            raise ValueError("invalid raw image length")
        self.first = array("i", [-1]) * MAX_LBA
        self.duplicates = {}
        for index in range(self.frames):
            raw = source.read(FRAME)
            if len(raw) != FRAME:
                raise ValueError("short raw frame")
            lba = address(raw)
            if lba < 0:  # Track-one pregap.
                continue
            if self.first[lba] < 0:
                self.first[lba] = index
            else:
                self.duplicates.setdefault(lba, []).append(index)

    def sector(self, lba):
        if not 0 <= lba < MAX_LBA or self.first[lba] < 0:
            raise ValueError(f"missing sector at LBA {lba}")
        result = None
        for index in (self.first[lba], *self.duplicates.get(lba, ())):
            self.source.seek(index * FRAME)
            raw = self.source.read(FRAME)
            if len(raw) != FRAME or address(raw) != lba:
                raise ValueError(f"frame changed at LBA {lba}")
            if edc(raw[:2064]) != int.from_bytes(raw[2064:2068], "little"):
                raise ValueError(f"bad MODE1 EDC at LBA {lba}")
            data = raw[16:2064]
            if result is not None and data != result:
                raise ValueError(f"conflicting frames at LBA {lba}")
            result = data
        return result


def both(record, offset, width=4):
    value = int.from_bytes(record[offset:offset + width], "little")
    if value != int.from_bytes(record[offset + width:offset + 2 * width], "big"):
        raise ValueError("inconsistent ISO dual-endian integer")
    return value


def component(name):
    name = unicodedata.normalize("NFC", name)
    if (not name or name.endswith((" ", ".")) or any(ord(c) < 32 or c in '/\\:*?"<>|' for c in name)
            or name.split(".")[0].upper() in RESERVED):
        raise ValueError(f"unsafe path component {name!r}")
    return name


@dataclass(frozen=True)
class Entry:
    name: str
    lba: int
    size: int
    directory: bool


class Volume:
    def __init__(self, disc):
        self.disc = disc
        primary = joliet = None
        for i in range(16, 80):
            vd = disc.sector(i)
            if vd[1:7] != b"CD001\x01":
                raise ValueError("invalid ISO volume descriptor")
            if vd[0] == 255:
                break
            if vd[0] == 1:
                if primary is not None:
                    raise ValueError("ambiguous primary descriptors")
                primary = vd
            elif vd[0] == 2 and vd[88:91] in (b"%/@", b"%/C", b"%/E"):
                if joliet is not None:
                    raise ValueError("ambiguous Joliet descriptors")
                joliet = vd
        else:
            raise ValueError("missing volume descriptor terminator")
        if primary is None:
            raise ValueError("missing primary descriptor")
        self.blocks = both(primary, 80)
        if not 16 < self.blocks <= MAX_LBA:
            raise ValueError("invalid volume extent")
        vd = joliet or primary
        if both(vd, 80) != self.blocks or both(vd, 128, 2) != BLOCK or both(primary, 128, 2) != BLOCK:
            raise ValueError("unsupported ISO block layout")
        self.joliet = joliet is not None
        self.root = self.entry(vd[156:156 + vd[156]], "")
        if not self.root.directory:
            raise ValueError("invalid root directory")
        self.cache = {}

    def entry(self, record, name):
        if len(record) < 34 or record[0] != len(record) or 33 + record[32] > len(record):
            raise ValueError("invalid ISO directory record")
        if record[1] or record[25] & 0x80 or any(record[26:28]) or both(record, 28, 2) != 1:
            raise ValueError("unsupported extended, multi-extent or interleaved file")
        lba, size = both(record, 2), both(record, 10)
        if lba * BLOCK + size > self.blocks * BLOCK:
            raise ValueError("file exceeds ISO volume")
        return Entry(name, lba, size, bool(record[25] & 2))

    def chunks(self, entry):
        for offset in range(0, entry.size, BLOCK):
            yield self.disc.sector(entry.lba + offset // BLOCK)[:entry.size - offset]

    def children(self, entry):
        if not entry.directory or not 0 < entry.size <= 8 << 20:
            raise ValueError("invalid or oversized ISO directory")
        if entry in self.cache:
            return self.cache[entry]
        result = {}
        for block in self.chunks(entry):
            pos = 0
            while pos < len(block) and block[pos]:
                length = block[pos]
                record = block[pos:pos + length]
                child = self.entry(record, "")
                pos += length
                raw = record[33:33 + record[32]]
                if raw in (b"\0", b"\1"):
                    continue
                name = raw.decode("utf-16-be" if self.joliet else "ascii").removesuffix(";1")
                if not self.joliet and not child.directory:
                    name = name.removesuffix(".")
                name = component(name)
                if name.casefold() in result:
                    raise ValueError(f"ambiguous name {name!r}")
                result[name.casefold()] = Entry(name, child.lba, child.size, child.directory)
        self.cache[entry] = result
        return result

    def lookup(self, path):
        cur = self.root
        for part in path.split("/") if path else ():
            child = self.children(cur).get(component(part).casefold())
            if child is None:
                raise ValueError(f"no such disc path {path!r}")
            cur = child
        return cur

    def file(self, path):
        entry = self.lookup(path)
        if entry.directory:
            raise ValueError("select an individual file")
        return entry

    def identify(self, path):
        entry = self.file(path)
        digest = hashlib.sha256()
        mz = False
        pe_offset, signature = 0, b""
        for index, data in enumerate(self.chunks(entry)):
            digest.update(data)
            if index == 0:
                mz = data.startswith(b"MZ")
                pe_offset = int.from_bytes(data[60:64], "little") if mz else 0
            start = index * BLOCK
            if pe_offset >= 64 and start < pe_offset + 4 and start + len(data) > pe_offset:
                signature += data[max(0, pe_offset - start):pe_offset + 4 - start]
        return dict(path=path, size=entry.size, lba=entry.lba, sha256=digest.hexdigest(),
                    mz=mz, pe=signature == b"PE\0\0")

    def install(self, directory, paths):
        selected = {}
        for path in paths:
            entry = self.file(path)
            parts = tuple(map(component, path.split("/")))
            key = tuple(p.casefold() for p in parts)
            if key in selected:
                raise ValueError("duplicate destination")
            selected[key] = (parts, entry)
        if not selected or Path(directory).is_symlink():
            raise ValueError("select explicit files and a fresh destination")
        root = output_root(directory)
        root.mkdir(mode=0o700)
        files, folders = [], [root]
        try:
            for parts, entry in sorted(selected.values(), key=lambda pair: pair[1].lba):
                parent = root
                for part in parts[:-1]:
                    parent = parent / part
                    if not parent.exists():
                        parent.mkdir(mode=0o700)
                        folders.append(parent)
                    if parent.is_symlink() or not parent.resolve().is_relative_to(root):
                        raise ValueError("unsafe destination path")
                target = parent / parts[-1]
                with target.open("xb") as out:
                    files.append(target)
                    for block in self.chunks(entry):
                        out.write(block)
        except BaseException:
            for file in files:
                file.unlink()
            for folder in reversed(folders):
                folder.rmdir()
            raise


@contextmanager
def image(path, member):
    if member:
        with ZipFile(path) as archive:
            matches = [i for i in archive.infolist() if i.filename == member]
            if len(matches) != 1 or matches[0].flag_bits & 1:
                raise ValueError("expected one plain image member")
            with archive.open(matches[0]) as src:
                yield Disc(src, matches[0].file_size)
    else:
        with path.open("rb") as src:
            yield Disc(src, path.stat().st_size)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--member", help="exact IMG member of a local ZIP")
    parser.add_argument("--list", metavar="DIRECTORY", nargs="?", const="")
    parser.add_argument("--identify", metavar="PATH", action="append", default=[])
    parser.add_argument("--install", type=Path, metavar="NEW_DIRECTORY")
    parser.add_argument("--file", action="append", default=[], help="exact relative file to install")
    args = parser.parse_args()
    if bool(args.file) != bool(args.install):
        parser.error("--install requires at least one --file and vice versa")
    try:
        with image(args.image, args.member) as disc:
            volume = Volume(disc)
            result = dict(frames=disc.frames, blocks=volume.blocks, joliet=volume.joliet,
                          duplicate_addresses=len(disc.duplicates))
            if args.list is not None or not (args.identify or args.file):
                result["entries"] = [asdict(e) for e in volume.children(volume.lookup(args.list or "")).values()]
            if args.identify:
                result["identities"] = [volume.identify(path) for path in args.identify]
            if args.install:
                volume.install(args.install, args.file)
                result["installed"] = args.file
            print(json.dumps(result, ensure_ascii=False, indent=2))
    except (ValueError, OSError, BadZipFile) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
