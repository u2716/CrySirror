// SPDX-License-Identifier: MPL-2.0
//! Linked call sites, field positions, element and address instructions must
//! keep the semantics of the generic interpreter. The programs exercise each
//! kind of site with changing receivers, failures and storage types; Mono
//! with double-precision Single arithmetic is the reference.
use std::{fs, path::PathBuf, process::Command};

#[test]
#[ignore = "child process of the comparisons"]
fn game_domain_child() {
    let Some(program) = std::env::var_os("CRYSIRROR_TEST_PROGRAM") else { return };
    // Game domains start guest threads only under finite budgets.
    let mut config = unity_clr::runtime::RuntimeConfig::default();
    config.max_steps = Some(1 << 32);
    let mut vm = unity_clr::Runtime::with_game_config(config);
    let mut limits = vm.resource_limits().clone();
    limits.max_guest_threads = Some(64);
    vm.set_resource_limits(limits).unwrap();
    let assembly = vm.load_file(PathBuf::from(program)).unwrap();
    vm.invoke_static(assembly, &std::env::var("CRYSIRROR_TEST_ENTRY").unwrap(), "Main", &[]).unwrap();
    assert_eq!(vm.output(), std::env::var("CRYSIRROR_TEST_EXPECTED").unwrap());
}

/// Native compilers are chosen explicitly, never by default.
#[test]
fn interpreter_is_the_default() {
    if std::env::var_os("CRYSIRROR_CLR_LLVM_CACHE").is_none() {
        assert!(unity_clr::Runtime::with_game_config(Default::default()).llvm_stats().is_none());
    }
}

fn run(name: &str, entry: &str, source: &str) {
    run_compiled("mcs", name, entry, source);
}

fn run_compiled(compiler: &str, name: &str, entry: &str, source: &str) -> Vec<u8> {
    let dir: PathBuf = std::env::temp_dir().join(format!("crysirror-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Program.cs"), source).unwrap();
    let compiled = Command::new(compiler).current_dir(&dir).args(["-optimize+", "-unsafe", "Program.cs"]).output().unwrap();
    assert!(compiled.status.success(), "{}{}", String::from_utf8_lossy(&compiled.stdout), String::from_utf8_lossy(&compiled.stderr));
    let reference = Command::new("mono").current_dir(&dir).args(["-O=-float32", "Program.exe"]).output().unwrap();
    assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
    for stress in ["0", "1"] {
        let output = Command::new(env!("CARGO_BIN_EXE_crysirror-clr"))
            .current_dir(&dir)
            .args(["run", "Program.exe", "--no-probe"])
            .env("UNITY_CLR_GC_STRESS", stress)
            .output()
            .unwrap();
        assert!(output.status.success(), "stress {stress}: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&reference.stdout), "{name}, stress {stress}");
    }
    // Native compilation applies to game domains only.
    for native in ["0", "1"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "game_domain_child", "--ignored", "--nocapture"])
            .env("CRYSIRROR_TEST_PROGRAM", dir.join("Program.exe"))
            .env("CRYSIRROR_TEST_EXPECTED", String::from_utf8_lossy(&reference.stdout).as_ref())
            .env("CRYSIRROR_TEST_ENTRY", entry)
            .env("CRYSIRROR_CLR_BASELINE", native)
            .env("CRYSIRROR_CLR_LLVM_CACHE", "0")
            .env("CRYSIRROR_CLR_LLVM_REPORT", "1")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{name}, native {native}: {log}");
        let supported = cfg!(all(
            any(target_arch = "aarch64", target_arch = "x86_64"),
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        ));
        assert_eq!(log.contains("CLR baseline executed_methods="), native == "1" && supported, "{log}");
    }
    let image = fs::read(dir.join("Program.exe")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    image
}

#[test]
#[ignore = "requires mcs and mono"]
fn reference_sites_match_mono_and_preserve_step_boundaries() {
    use unity_clr::{Runtime, Value};
    let image = run_compiled("mcs", "reference-sites", "ReferenceSites", include_str!("harness/ReferenceSites.cs"));
    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        vm.invoke_static(asm, "ReferenceSites", "Seed", &[]).unwrap();
        let hash = vm.invoke_static(asm, "ReferenceSites", "Read", &[]).unwrap();
        vm.collect_garbage_minor().unwrap();
        assert_eq!(vm.invoke_static(asm, "ReferenceSites", "Read", &[]).unwrap(), hash);
        for (method, expected) in [("Empty", 1), ("Present", 0)] {
            // ldarg.0, ldnull, ceq/cgt.un, ret. Stop on each side of the comparison.
            for limit in [1, 2, 3] {
                vm.config.max_steps = Some(limit);
                let err = vm.invoke_static(asm, "ReferenceSites", method, &[Value::Null]).unwrap_err();
                assert!(err.to_string().contains("instruction budget exhausted"), "{err}");
                assert_eq!(vm.steps_executed(), limit + 1);
            }
            vm.config.max_steps = None;
            assert_eq!(vm.invoke_static(asm, "ReferenceSites", method, &[Value::Null]).unwrap(), Some(Value::I32(expected)));
        }
    }
}

#[test]
#[ignore = "requires mcs and mono"]
fn scalar_constructors_preserve_field_order_precision_and_copies() {
    run("scalar-constructors", "Program", r#"
using System;
struct Point {
    public float X, Y;
    public int Tag;
    public Point(float x, float y) { Y = y; Tag = 19; X = x; }
}
class Holder { public Point P; }
class Program {
    static float Read(Holder h) { return h.P.Y; }
    static Point Offset(Point p, float dx) {
        return new Point(p.X + dx, p.Y - dx);
    }
    static void Main() {
        Holder h = new Holder();
        h.P = new Point(16777216f, 100f);
        for (int i = 0; i < 16; i++) {
            Point old = h.P;
            h.P = Offset(old, 1f);
            Console.WriteLine(h.P.X == 16777216f && h.P.Y == old.Y - 1f && h.P.Tag == 19);
            old.X = 0;
            Console.WriteLine(Read(h) == 99f - i);
        }
        try { Read(null); }
        catch (NullReferenceException) { Console.WriteLine(Read(h) == 84f); }
    }
}
"#);
}

#[test]
#[ignore = "requires mcs and mono"]
fn overlapping_local_and_folded_struct_stores_match_mono() {
    run("overlay-stores", "OverlayStores", include_str!("harness/OverlayStores.cs"));
}

#[test]
#[ignore = "requires mcs and mono"]
fn interior_field_stores_match_mono_and_preserve_barriers_and_budget() {
    use unity_clr::{Runtime, Value};
    let image = run_compiled("mcs", "interior-stores", "InteriorStores", include_str!("harness/InteriorStores.cs"));
    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        let ty = "InteriorStores";
        vm.invoke_static(asm, ty, "Seed", &[]).unwrap();
        vm.invoke_static(asm, ty, "Tick", &[Value::I32(1)]).unwrap();
        vm.invoke_static(asm, ty, "Publish", &[Value::I32(0)]).unwrap();
        vm.collect_garbage_minor().unwrap();
        // Exercise a warmed site, force the regular payload-accounted path
        // at the same site, then remove the limit without relinking.
        for (n, cap) in [(10, None), (20, Some(1 << 24)), (30, None)] {
            let mut limits = vm.resource_limits();
            limits.heap.max_object_payload_bytes = cap;
            vm.set_resource_limits(limits).unwrap();
            // Only one store to the promoted owner. An unrelated write
            // barrier must not mask a lost edge in its nested struct.
            vm.invoke_static(asm, ty, "Publish", &[Value::I32(n)]).unwrap();
            vm.collect_garbage_minor().unwrap();
            assert_eq!(vm.invoke_static(asm, ty, "Read", &[]).unwrap(), Some(Value::I32(n + 9)));
            let items = vm.invoke_static(asm, ty, "Items", &[]).unwrap().unwrap().as_object().unwrap();
            vm.invoke_static(asm, ty, "Clear", &[]).unwrap();
            vm.collect_garbage().unwrap();
            assert!(vm.heap.get(items).is_err(), "the overwritten array should be collectible");
            // Tick: ldsfld, ldflda, ldarg.0, stfld, ret.
            vm.invoke_static(asm, ty, "Tick", &[Value::I32(1)]).unwrap();
            for (limit, expected) in [(3, 1), (4, n)] {
                vm.config.max_steps = Some(limit);
                let err = vm.invoke_static(asm, ty, "Tick", &[Value::I32(n)]).unwrap_err();
                assert!(err.to_string().contains("instruction budget exhausted"), "{err}");
                assert_eq!(vm.steps_executed(), limit + 1);
                vm.config.max_steps = None;
                assert_eq!(vm.invoke_static(asm, ty, "Count", &[]).unwrap(), Some(Value::I32(expected)));
            }
        }
    }
}

#[test]
#[ignore = "requires mcs and mono"]
fn linked_sites_match_mono() {
    run("inline-caches", "InlineCaches", include_str!("harness/InlineCaches.cs"));
}

#[test]
#[ignore = "requires ilasm and mono"]
fn local_getters_match_mono_and_preserve_step_boundaries() {
    use unity_clr::{Runtime, Value};
    let dir = std::env::temp_dir().join(format!("crysirror-local-get-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("LocalGet.il"), include_str!("harness/LocalGet.il")).unwrap();
    let output = Command::new("ilasm").current_dir(&dir)
        .args(["LocalGet.il", "/exe", "/output:LocalGet.exe"]).output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr));
    let reference = Command::new("mono").current_dir(&dir).arg("LocalGet.exe").output().unwrap();
    assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
    let image = fs::read(dir.join("LocalGet.exe")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        vm.invoke_static(asm, "LocalGet", "Main", &[]).unwrap();
        assert_eq!(vm.output(), String::from_utf8_lossy(&reference.stdout));
        vm.invoke_static(asm, "LocalGet", "Seed", &[Value::I32(-7)]).unwrap();
        assert_eq!(vm.invoke_static(asm, "LocalGet", "Read", &[]).unwrap(), Some(Value::I32(-7)));
        vm.collect_garbage_minor().unwrap();
        vm.invoke_static(asm, "LocalGet", "Update", &[Value::I32(91)]).unwrap();
        vm.collect_garbage_minor().unwrap();
        assert_eq!(vm.invoke_static(asm, "LocalGet", "Unbox", &[]).unwrap(), Some(Value::I32(91)));
        // Read: ldsfld, callvirt, seven getter instructions, conv.i4, ret.
        // Empty and OtherLocal split null comparisons and shared epilogues
        // at every instruction, including a reload of a different local.
        // BranchJoin also enters a conditional branch independently of
        // its preceding load. BranchArg must preserve the lower operand.
        for (method, args, cost, expected) in [
            ("Read", vec![], 11, 91),
            ("Empty", vec![], 11, 0),
            ("OtherLocal", vec![], 9, 1),
            ("BranchArg", vec![Value::I32(0)], 6, 22),
            ("BranchArg", vec![Value::I32(-1)], 6, 24),
            ("BranchJoin", vec![Value::I32(0)], 6, 2),
            ("BranchJoin", vec![Value::I32(-1)], 7, 3),
            ("BranchWide", vec![Value::I32(0)], 7, 0),
            ("BranchWide", vec![Value::I32(-1)], 12, 1),
            ("BranchRef", vec![Value::Null], 4, 0),
        ] {
            for limit in 1..=cost {
                vm.config.max_steps = Some(limit);
                let result = vm.invoke_static(asm, "LocalGet", method, &args);
                if limit < cost {
                    let err = result.unwrap_err();
                    assert!(err.to_string().contains("instruction budget exhausted"), "{err}");
                    assert_eq!(vm.steps_executed(), limit + 1);
                } else {
                    assert_eq!(result.unwrap(), Some(Value::I32(expected)));
                    assert_eq!(vm.steps_executed(), cost);
                }
            }
        }
        vm.config.max_steps = None;
        for (method, arg, message) in [
            ("InvalidCondition", Value::F32(1.), "invalid branch condition type"),
            ("FullStack", Value::I32(0), "method exceeds declared maxstack"),
        ] {
            let err = vm.invoke_static(asm, "LocalGet", method, &[arg]).unwrap_err();
            assert!(err.to_string().contains(message), "{method}: {err}");
            assert_eq!(vm.steps_executed(), 2, "{method}");
        }
    }
}

#[test]
#[ignore = "requires mcs and mono"]
fn list_add_matches_mono_and_preserves_minor_gc_and_budget() {
    use unity_clr::{Runtime, Value};
    let image = run_compiled("mcs", "list-add", "ListAdd", include_str!("harness/ListAdd.cs"));
    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        vm.invoke_static(asm, "ListAdd", "Seed", &[]).unwrap();
        // Promote both backing arrays, then drop every root to two distinct
        // young nodes except for the direct and nested references in them.
        vm.collect_garbage_minor().unwrap();
        vm.invoke_static(asm, "ListAdd", "AppendYoung", &[Value::I32(17)]).unwrap();
        vm.collect_garbage_minor().unwrap();
        assert_eq!(vm.invoke_static(asm, "ListAdd", "Last", &[]).unwrap(), Some(Value::I32(171_817)));

        // Optimized Tick = ldsfld, ldarg.0, callvirt Add, ret. Exhausting
        // fuel before the call must not mutate, after it must commit once.
        for (limit, count) in [(2, 4), (3, 5), (4, 6)] {
            vm.config.max_steps = Some(limit);
            let result = vm.invoke_static(asm, "ListAdd", "Tick", &[Value::I32(90)]);
            if limit < 4 {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("instruction budget exhausted"), "{error}");
                assert_eq!(vm.steps_executed(), limit + 1);
            } else {
                assert_eq!(result.unwrap(), None);
                assert_eq!(vm.steps_executed(), 4);
            }
            vm.config.max_steps = None;
            assert_eq!(vm.invoke_static(asm, "ListAdd", "Size", &[]).unwrap(), Some(Value::I32(count)));
        }
    }
}

#[test]
#[ignore = "requires mcs and mono"]
fn stack_sites_match_mono_and_preserve_barriers_and_budget() {
    use unity_clr::{Runtime, Value};
    let image = run_compiled("mcs", "stack-sites", "StackSites", include_str!("harness/StackSites.cs"));
    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        vm.invoke_static(asm, "StackSites", "Seed", &[]).unwrap();
        vm.collect_garbage_minor().unwrap();
        // The promoted backing array is the only owner of the new List<int>.
        vm.invoke_static(asm, "StackSites", "AddYoung", &[]).unwrap();
        vm.collect_garbage_minor().unwrap();
        assert_eq!(vm.invoke_static(asm, "StackSites", "Top", &[]).unwrap(), Some(Value::I32(73)));
        let item = vm.invoke_static(asm, "StackSites", "Pop", &[]).unwrap().unwrap().as_object().unwrap();
        assert!(vm.heap.get(item).is_ok());
        vm.collect_garbage().unwrap();
        assert!(vm.heap.get(item).is_err(), "Pop must clear the vacated array slot");

        // Push: ldsfld, ldarg.0, callvirt, ret. Pop: ldsfld, callvirt, ret.
        // Stop just before or after the call, with a warmed site and storage.
        let null = [Value::Null];
        for (method, limit, count) in [("Push", 2, 0), ("Push", 3, 1), ("Pop", 1, 1), ("Pop", 2, 0)] {
            vm.config.max_steps = Some(limit);
            let args: &[Value] = if method == "Push" { &null } else { &[] };
            let error = vm.invoke_static(asm, "StackSites", method, args).unwrap_err();
            assert!(error.to_string().contains("instruction budget exhausted"), "{error}");
            assert_eq!(vm.steps_executed(), limit + 1);
            vm.config.max_steps = None;
            assert_eq!(vm.invoke_static(asm, "StackSites", "Size", &[]).unwrap(), Some(Value::I32(count)));
        }
    }
}

#[test]
#[ignore = "requires ilasm"]
fn core_static_reads_preserve_write_barriers_and_instruction_budget() {
    use unity_clr::{Runtime, RuntimeConfig, Value};
    // Keep the same MemberRef across reads, an address and an illegal
    // store. Only the read instruction can acquire a load-only cache.
    let program = r#"
.assembly extern mscorlib {
    .publickeytoken = (B7 7A 5C 56 19 34 E0 89)
    .ver 4:0:0:0
}
.assembly CoreFields {}
.module CoreFields.dll
.class public CoreFields extends [mscorlib]System.Object {
    .method public static int32 Loop() cil managed {
        .maxstack 2
        .locals init (int32)
      Again:
        ldsfld string [mscorlib]System.String::Empty
        pop
        ldloc.0
        ldc.i4.1
        add
        stloc.0
        ldloc.0
        ldc.i4.3
        blt.s Again
        ldloc.0
        ret
    }
    .method public static int32 Same() cil managed {
        .maxstack 2
        ldsfld string [mscorlib]System.String::Empty
        ldsflda string [mscorlib]System.String::Empty
        ldind.ref
        ceq
        ret
    }
    .method public static void Store() cil managed {
        .maxstack 1
        ldsfld string [mscorlib]System.String::Empty
        pop
        ldnull
        stsfld string [mscorlib]System.String::Empty
        ret
    }
}
"#;
    let dir = std::env::temp_dir().join(format!("crysirror-core-fields-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("CoreFields.il"), program).unwrap();
    let output = Command::new("ilasm").current_dir(&dir)
        .args(["CoreFields.il", "/dll", "/output:CoreFields.dll"]).output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr));
    let image = fs::read(dir.join("CoreFields.dll")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        for _ in 0..3 {
            assert_eq!(vm.invoke_static(asm, "CoreFields", "Same", &[]).unwrap(), Some(Value::I32(1)));
            let err = vm.invoke_static(asm, "CoreFields", "Store", &[]).unwrap_err();
            assert!(err.to_string().contains("readonly static write"), "{err}");
        }
    }
    // The third ldsfld is step 19. Nine instructions per iteration, two after it.
    for limit in [18, 19, 28, 29] {
        let mut vm = Runtime::with_config(RuntimeConfig { max_steps: Some(limit), ..Default::default() });
        let asm = vm.load_assembly(&image).unwrap();
        let result = vm.invoke_static(asm, "CoreFields", "Loop", &[]);
        if limit < 29 {
            let err = result.unwrap_err();
            assert!(err.to_string().contains("instruction budget exhausted"), "{err}");
            assert_eq!(vm.steps_executed(), limit + 1);
        } else {
            assert_eq!(result.unwrap(), Some(Value::I32(3)));
            assert_eq!(vm.steps_executed(), 29);
        }
    }
}

#[test]
#[ignore = "requires mcs and mono"]
fn indirect_access_matches_mono() {
    run("indirect-access", "Extra", include_str!("harness/IndirectAccess.cs"));
}

/// A pointer to one struct read and written as another of the same shape.
#[test]
#[ignore = "requires mcs and mono"]
fn struct_pointers_viewed_as_another_struct() {
    run("struct-views", "Program", r#"
using System;
struct Pair { public int A; public float B; }
struct Mirror { public int X; public float Y; }
struct Wide { public long Whole; }
struct Outer { public int Head; public Pair Inner; }
unsafe static class Program {
    static float Read(Pair p) { return ((Mirror*)&p)->Y + ((Mirror*)&p)->X; }
    static void Main() {
        Pair p; p.A = 7; p.B = 1.5f;
        Console.WriteLine(Read(p) == 8.5f);
        ((Mirror*)&p)->X = 40;
        Console.WriteLine(p.A);
        Outer o = new Outer(); o.Inner.A = 3; o.Inner.B = 0.25f;
        Console.WriteLine(((Mirror*)&o.Inner)->X);
        ((Mirror*)&o.Inner)->Y = 2f;
        Console.WriteLine(o.Inner.B == 2f);
        Pair[] many = new Pair[3];
        for (int i = 0; i < 3; i++) fixed (Pair* at = &many[i]) { ((Mirror*)at)->X = i * 5; }
        Console.WriteLine(many[0].A + many[1].A + many[2].A);
        Pair bits; bits.A = 1; bits.B = 0f;
        Console.WriteLine(((Wide*)&bits)->Whole);
        long raw = 0x0000000200000009L;
        Console.WriteLine(((Mirror*)&raw)->X);
    }
}
"#);
}

/// Fixed buffers, also inside a struct that holds references.
#[test]
#[ignore = "requires csc and mono"]
fn fixed_buffers_in_structs_match_mono() {
    run_compiled("csc", "fixed-buffers", "Program", r#"
using System;
using System.Collections.Generic;
unsafe struct Plain {
    public int Head; public fixed int Ids[4]; public fixed bool Used[4]; public short Last;
    public void Fill(int k) { for (int i = 0; i < 4; i++) { Ids[i] = k * 10 + i; Used[i] = (i & 1) == 0; } }
    public int Sum() { int n = Head + Last; for (int i = 0; i < 4; i++) if (Used[i]) n += Ids[i]; return n; }
}
unsafe struct Batch {
    public int Start; public fixed int Ids[4]; public fixed bool Used[4]; public List<int> Lights; public string Name;
    public void Fill(int k) { for (int i = 0; i < 4; i++) { Used[i] = i != 2; Ids[i] = k + i; } }
    public int Sum() { int n = Start; for (int i = 0; i < 4; i++) if (Used[i]) n += Ids[i]; return n; }
    public int Pinned() { int n = 0; fixed (int* p = Ids) { p[3] = 1000; for (int* q = p; q < p + 4; q++) n += *q; } return n; }
}
unsafe class Holder { public Plain P; public Batch B; public static Batch Shared; }
unsafe static class Program {
    static void Main() {
        Plain p = new Plain(); p.Head = 1; p.Last = 2; p.Fill(3); Console.WriteLine(p.Sum());
        Plain copy = p; copy.Ids[0] = 500; Console.WriteLine(p.Sum() + " " + copy.Sum());
        Batch b = new Batch(); b.Start = 7; b.Name = "n"; b.Fill(20); Console.WriteLine(b.Sum() + b.Name);
        Batch other = b; other.Ids[1] = 90; Console.WriteLine(b.Sum() + " " + other.Sum());
        Console.WriteLine(b.Pinned() + " " + b.Sum());
        Batch[] many = new Batch[3];
        for (int i = 0; i < 3; i++) { many[i].Lights = new List<int> { i }; many[i].Fill(i * 100); }
        ref Batch second = ref many[1]; second.Ids[3] = 5;
        Console.WriteLine(many[0].Sum() + " " + many[1].Sum() + " " + many[2].Sum() + " " + many[2].Lights[0]);
        Holder h = new Holder(); h.P.Fill(4); h.B.Fill(6); fixed (int* q = h.B.Ids) q[0] = 60;
        Console.WriteLine(h.P.Sum() + " " + h.B.Sum() + " " + h.B.Pinned());
        Holder.Shared.Fill(8); Console.WriteLine(Holder.Shared.Sum());
        h.B = new Batch(); Console.WriteLine(h.B.Sum());
    }
}
"#);
}
