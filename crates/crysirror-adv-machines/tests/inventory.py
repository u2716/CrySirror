# SPDX-License-Identifier: MPL-2.0
"""Read-only dispatch inventory. A matching arm is NOT a semantic pass.

Python >= 3.11. Optional --player uses pefile and capstone for x86 immediate
comparisons. Do not infer absence from those comparisons: code generators
may also use subtraction chains and indexed branches.
"""
import argparse
import re
import struct
import tomllib
from pathlib import Path

SRC = Path(__file__).resolve().parents[1] / "src"


def slots(spec):
    result = set()
    for field in spec.split():
        bounds = [int(n) for n in field.split("-")]
        result.update(range(bounds[0], bounds[-1]+1))
    return result


# Scene table writes, excluding the independent flow translator.
NEKO = {
    "2007@4a98ba": slots("0-22 30-48 50-54 60 71-75 80-89"),
    "2017@4dc4b6": slots("0-23 25-26 30-48 50-55 60-61 71-75 80-101 103-109 "
                           "115-118 120-121 130-141 145-147 150 160-163 170"),
}
# 45CCC4 bounds the 1-based ID to 43 values. 45E720 uses this
# remapping byte to index its constructor table. Index 16 rejects the ID.
FLOW_2017 = slots("1-8 20-22 30-31 40-43")
DISPATCH = {
    "aneimo.exe": (0x404a9a, 0x40b669),
    "tsadv.exe": (0x405a75, 0x411d4e),
    "lyrsadv.exe": (0x406f21, 0x41829a),
}


def arms(file, begin, indent, lengths=False, flow=False):
    text = (SRC / (file+".rs")).read_text()
    body = text.split(begin, 1)[1].split("\n"+" "*indent+"_ =>", 1)[0]
    if lengths:
        # rustfmt wraps a literal on its own line after long alternatives.
        body = re.sub(r"=> \{\s*(\d+)\s*\}", r"=> \1,", body)
    result = {}
    # Restrict to rustfmt's top-level arms. Include wrapped alternatives.
    pending = ""
    for line in body.splitlines():
        if not re.match(r"^ {%d}[0-9|]" % indent, line):
            continue
        lhs, arrow, rhs = line.partition("=>")
        pending += lhs.strip()
        if not arrow:
            continue
        if (" if s.neko.flow" in pending) == flow:
            for field in pending.split(" if ")[0].split("|"):
                limits = [int(s, 0) for s in field.split("..=")]
                for opcode in range(limits[0], limits[-1]+1):
                    value = int(rhs.strip().rstrip(",")) if lengths else None
                    if opcode in result and result[opcode] != value:
                        raise ValueError(f"{file} conflicting arity {opcode:#x}")
                    result[opcode] = value
        pending = ""
    if pending or not result:
        raise ValueError(f"Check {file} match formatting")
    return result


def scenario(path):
    with path.open("rb") as f:
        magic, n = struct.unpack("<12sI", f.read(16))
        if magic == b"GAMEDAT PAC2" and n <= 1000000:
            names = [f.read(32).split(b"\0")[0].lower() for _ in range(n)]
            i = next(i for i, name in enumerate(names)
                     if name in (b"scenario.dat", b"dlscenario.dat"))
            f.seek(16 + 32*n + 8*i)
            off, size = struct.unpack("<II", f.read(8))
            f.seek(16 + 40*n + off)
        else:
            f.seek(0)
            size = path.stat().st_size
        if size > 256 * 1024**2:
            raise ValueError("scenario too large")
        data = f.read(size)
    if len(data) != size or not data.startswith(b"PJADV_SF0001"):
        raise ValueError("missing SF0001")
    pos, codes, invalid = 32, set(), set()
    extended = dual = elapsed = False
    while pos < size:
        op, = struct.unpack_from("<I", data, pos)
        length = {0x80030B14: 21, 0x01040805: 6, 0x00200C02: 1, 0x00201B02: 1, 0x01008103: 1, 0x80030E02: 3, 0x80000202: 3, 0x04020408: 9, 0x04031505: 3, 0x04050203: 4}.get(op, op & 255)
        extended |= op in (0x00100D02, 0x00200D01, 0x05020005, 0x00101B02)
        dual |= op in (0x00101902, 0x00101C02, 0x05020005, 0x05060404, 0x05040002)
        elapsed |= op == 0x00410103
        if op == 0x01002701 and extended and not (dual or elapsed):
            length = 2
        if op == 0x01008002:
            count, = struct.unpack_from("<I", data, pos+4)
            codes.add(op)
            pos += 4*(count+2)
            continue
        if not 1 <= length <= 127:
            invalid.add(op)
            length = 1
        else:
            codes.add(op)
        pos += length*4
    if pos != size:
        raise ValueError("truncated operands")
    if invalid:
        print("non-instruction words", sorted(map(hex, invalid)))
    return codes


def dispatch_words(instructions):
    """Include fall-through subtract chains like 4077C8 in the 2004 player.

    Only carry a difference across equal/not-equal branches. No arithmetic
    state survives a call or another instruction that could clobber EAX.
    """
    base = None
    for addr, size, mnemonic, operand in instructions:
        if mnemonic in ("je", "jne"):
            continue
        if mnemonic in ("cmp", "sub") and re.fullmatch("eax, (0x[0-9a-f]+|[0-9]+)", operand):
            immediate = int(operand[5:], 0)
            value = (immediate + (base or 0)) & 0xffffffff
            if 0x100000 <= value and 1 <= (value & 255) <= 127:
                yield value
            if mnemonic == "sub":
                base = value
        else:
            base = None


def comparisons(path):
    import capstone
    import pefile
    lo, hi = DISPATCH[path.name.lower()]
    with pefile.PE(str(path), fast_load=True) as pe:
        base = pe.OPTIONAL_HEADER.ImageBase
        data = pe.get_data(lo-base, hi-lo)
    md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_32)
    md.skipdata = True
    instructions = list(md.disasm_lite(data, lo))
    candidates = set(dispatch_words(instructions))
    # Keep these in the raw inventory, but show where the compared register
    # came from. These constants are not evidence of an opcode handler.
    for i, (address, _, op, operand) in enumerate(instructions):
        if op != "cmp" or i < 4:
            continue
        before = [x[2:] for x in instructions[i-4:i]]
        if operand == "eax, 0x40000001" and ("add", "esi, 4") in before:
            print(f"PJADV {path.name} {address:#x} weather operand comparison {operand[5:]}")
        if operand in ("eax, 0xffff0001", "eax, 0xffff0004") and (
                "mov", "eax, dword ptr [0x44f314]") in before:
            print(f"PJADV {path.name} {address:#x} button destination comparison {operand[5:]}")
    if len(candidates) < 100:
        raise ValueError("unrecognized dispatcher build")
    return candidates


def transition_factory(path, old):
    """Read the independent node-9 factory. Internal uses can bypass node 9."""
    import pefile
    with pefile.PE(str(path), fast_load=True) as pe:
        base = pe.OPTIONAL_HEADER.ImageBase
        site, jump = (0x42DDC2, 0x42DDD3) if old else (0x475E67, 0x475E71)
        guard = pe.get_data(site-base, jump-site)
        branch = pe.get_data(jump-base, 7)
        if (guard[:3] != bytes.fromhex("4083f8") or guard[-6:-4] != bytes.fromhex("0f87")
                or branch[:3] != bytes.fromhex("ff2485")):
            raise ValueError(f"{path.name}: unknown transition factory")
        fallback = jump + struct.unpack_from("<i", guard, len(guard)-4)[0]
        table, = struct.unpack_from("<I", branch, 3)
        count = guard[3]+1
        functions = struct.unpack(f"<{count}I", pe.get_data(table-base, 4*count))
        if functions[1] != fallback or any(not jump+7 <= f <= fallback for f in functions):
            raise ValueError(f"{path.name}: unexpected transition target")
        return {i-1: f for i, f in enumerate(functions)}


def scene_registrations(path, old):
    """Reproduce the observed constructor stores. Never load a game module."""
    import capstone
    import pefile

    start = 0x4A98BA if old else 0x4DC4B6
    with pefile.PE(str(path), fast_load=True) as pe:
        base = pe.OPTIONAL_HEADER.ImageBase
        if base != 0x400000 or pe.FILE_HEADER.Machine != 0x14c:
            raise ValueError(f"{path.name}: unexpected image layout")

        def read(va, size=4):
            if va < base or va + size > base + pe.OPTIONAL_HEADER.SizeOfImage:
                raise ValueError(f"{path.name}: out-of-image reference at {va:#x}")
            data = pe.get_data(va-base, size)
            if len(data) != size:
                raise ValueError(f"{path.name}: short read at {va:#x}")
            return data

        def pointer(va):
            return struct.unpack("<I", read(va))[0]

        def code(va):
            section = pe.get_section_by_rva(va-base)
            if not section or not section.Characteristics & 0x20000000:
                raise ValueError(f"{path.name}: invalid translator entry {va:#x}")
            return va

        md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_32)
        if not old:
            selectors = read(0x45EAD8, 43)
            flow_slots = {i for i, v in enumerate(selectors, 1) if v != 16}
            if flow_slots != FLOW_2017 or selectors[0] != selectors[41]:
                raise ValueError(f"{path.name}: unexpected flow factory")
            for selector in set(selectors):
                code(pointer(0x45EA94 + 4*selector))
        registers = {}
        result = {}
        vtable = None
        for pc, _, mnemonic, operands in md.disasm_lite(read(code(start), 8000), start):
            if mnemonic == "ret":
                break
            if mnemonic != "mov":
                continue
            dest, src = operands.replace("dword ptr ", "").split(", ")
            if dest in {"ebp", "ebx", "edi", "edx", "ecx"} and src.startswith("0x"):
                registers[dest] = int(src, 16)
            if dest == "[eax]":
                vtable = int(src, 16) if src.startswith("0x") else registers.get(src)
            if src != "eax":
                continue
            # In 2007 the first destination was precomputed in EBX.
            # The 2017 table lives at a fixed address after the manager vptr.
            if old and dest == "[ebx]":
                offset = 0
            elif old and dest.startswith("[esi + "):
                offset = int(dest[7:-1], 0) - 4
            elif not old and dest.startswith("[0x"):
                offset = int(dest[1:-1], 16) - 0x1009ABC
            else:
                continue
            if not 0 <= offset < 800:
                continue
            slot = offset // 4
            if not vtable or offset % 4 or slot in result:
                raise ValueError(f"{path.name}: unexpected table store at {pc:#x}")
            name = "-"
            if not old:
                # MSVC complete object locator and type descriptor.
                descriptor = pointer(pointer(vtable-4)+12)
                raw = read(descriptor+8, 96).split(b"@", 1)[0]
                if not raw.startswith(b".?AVCTrans"):
                    raise ValueError(f"{path.name}: unexpected RTTI in slot {slot}")
                name = raw[4:].decode("ascii")
            result[slot] = (pc, name, code(pointer(vtable)), code(pointer(vtable+4)))
            vtable = None
        if set(result) != next(v for k, v in NEKO.items() if k.startswith("2007" if old else "2017")):
            raise ValueError(f"{path.name}: scene registrations differ from the audited edition")
        return result


def age_native_rows(path):
    # Explicit, uncalled dispatch rows in the 4.72 and 4.82J comparisons.
    # Parse only the enumerations. Addresses, struct offsets and constants
    # appearing elsewhere in the notes must not become opcode candidates.
    text = path.read_text(encoding="utf-8")
    for revision, count in [("4.72", 112), ("4.82J", 105)]:
        marker = f"**The {count} rows no script of the game runs**:"
        if text.count(marker) != 1:
            raise ValueError(f"missing or ambiguous AGE {revision} comparison")
        listing = text.split(marker)[1].split(". They were", 1)[0]
        if not re.fullmatch(r"\s*`0x[0-9a-f]+`(?:,\s*`0x[0-9a-f]+`)*", listing):
            raise ValueError(f"unexpected AGE {revision} enumeration")
        ops = {int(v, 16) for v in re.findall(r"`(0x[0-9a-f]+)`", listing)}
        if len(ops) != count:
            raise ValueError(f"AGE {revision} row count changed")
        yield revision, ops
    # 4.85Q comparison, final 15 rows. Only 385 lies outside the
    # enumerations above and the pinned TOML. Its arity is not inferred.
    if "op `0x385` differ in moved fields" not in text:
        raise ValueError("missing AGE 4.85Q drawing comparison")
    yield "4.85Q drawing", {0x385}


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--age-reference", type=Path)
    args.add_argument("--age-notes", type=Path,
                      help="also check unused AGE registrations in the pinned engine-re.md")
    args.add_argument("--pajamas", type=Path, nargs="+", default=[])
    args.add_argument("--player", type=Path, nargs="+", default=[])
    args.add_argument("--neko-2007", type=Path)
    args.add_argument("--neko-2017", type=Path)
    args.add_argument("--list-missing", action="store_true")
    args.add_argument("--require-dispatch", action="store_true",
                      help="fail on absent dispatch or AGE arity differences, independent of gameplay")
    opt = args.parse_args()
    if opt.require_dispatch and not (opt.age_reference and opt.pajamas and opt.player):
        args.error("--require-dispatch requires --age-reference, --pajamas and --player")
    if opt.age_notes and not opt.age_reference:
        args.error("--age-notes requires --age-reference")
    incomplete = False

    def report(label, reference, impl):
        nonlocal incomplete
        absent = sorted(reference - impl.keys())
        incomplete |= bool(absent)
        print(label, "arms", len(reference)-len(absent), "of", len(reference), "absent", len(absent))
        if opt.list_missing:
            print(" ".join(map(hex, absent)))

    neko = arms("neko", "match node.op {", 12)
    for name, table in NEKO.items():
        report("NekoSDK scene "+name, table, neko)
        old = name.startswith("2007")
        path = opt.neko_2007 if old else opt.neko_2017
        if path:
            found = scene_registrations(path, old)
            print("Verified scene table", name, len(found), "stores")
            factory = transition_factory(path, old)
            print(f"NekoSDK transition factory {name} {len(factory)} entries, "
                  f"{len(set(factory.values()))} unique targets including default")
            for selector, handler in factory.items():
                if not opt.list_missing or selector < 0 or selector > 55:
                    usage = "internal / node 9 unverified" if selector < 0 or selector > 55 else "scene selector"
                    print(f"  {selector:3} case {handler:#x} {usage}")
            for slot, (pc, cls, entry, other) in sorted(found.items()):
                if not opt.list_missing or slot not in neko:
                    print(f"  {slot:3} store {pc:#x} {cls} vfuncs {entry:#x} {other:#x}")

    report("NekoSDK flow 2017@45e720", FLOW_2017,
           arms("neko", "match node.op {", 12, flow=True))
    pj = arms("pajamas", "s.pc += 4 * instruction_words(op);\n        match op {", 12)
    print("PJADV dispatch", len(pj))
    scenarios = set()
    for kind, paths, read in [("scenarios", opt.pajamas, scenario),
                              ("comparison candidates", opt.player, comparisons)]:
        union = set()
        for path in paths:
            codes = read(path)
            report(f"PJADV {kind} {path.parent.name}", codes, pj)
            union.update(codes)
        if union:
            report("PJADV "+kind+" union", union, pj)
            if kind == "scenarios":
                scenarios = union
            elif scenarios:
                report("PJADV candidates absent from scenarios", union - scenarios, pj)
                report("PJADV scenarios and candidates combined", union | scenarios, pj)

    age = arms("age", "let argc = match op {", 12, True)
    for file in ["age_ops", "age_objects", "age_message", "age_live"]:
        for op, n in arms(file, "Some(match op {", 8, True).items():
            if age.setdefault(op, n) != n:
                raise ValueError(f"conflicting arity {op:#x}")
    print("AGE dispatch", len(age))
    if opt.age_reference:
        catalog = tomllib.loads(opt.age_reference.read_text())
        ref = {item["op"]: item["argc"] for item in catalog["opcode"]}
        if len(ref) != len(catalog["opcode"]):
            raise ValueError("duplicate opcode in AGE catalog")
        report("AGE public catalog", set(ref), age)
        print("outside catalog", sorted(map(hex, age.keys()-ref.keys())))
        mismatched = {
            hex(k): (age[k], ref[k]) for k in sorted(age.keys() & ref.keys()) if age[k] != ref[k]
        }
        print("arity differences (runtime, catalog)", mismatched)
        incomplete |= bool(mismatched)
        # A corpus is a lower bound on a specific edition. In particular two
        # games can share a SYS revision but exercise different operations.
        observed = set()
        for row in catalog.get("observation", []):
            ids = set(row["opcodes"])
            observed.update(ids)
            report(f"AGE corpus {row['script_revision']} {row['profile_id']}", ids, age)
        if observed:
            report("AGE corpus union", observed, age)
            report("AGE catalog outside corpora", ref.keys() - observed, age)
        if opt.age_notes:
            extra = set()
            for revision, ids in age_native_rows(opt.age_notes):
                report(f"AGE {revision} additional native rows", ids - ref.keys(), age)
                extra.update(ids - ref.keys())
                if opt.list_missing:
                    print("unmatched catalog rows in comparison", revision,
                          " ".join(map(hex, sorted((ids & ref.keys()) - age.keys()))))
            report("AGE additional native rows union", extra, age)
            report("AGE catalog and additional native rows", set(ref) | extra, age)
    if opt.require_dispatch and incomplete:
        raise SystemExit("Incomplete dispatch or mismatched operand counts")


if __name__ == "__main__":
    main()
