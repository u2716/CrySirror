// SPDX-License-Identifier: MPL-2.0
//! Pin the IL sequence: a C# compiler may use ldloca instead of ldloc.
use std::{fs, process::Command};
use unity_clr::{Runtime, RuntimeConfig, Value};

const PROGRAM: &str = r#"
.assembly extern mscorlib {
    .publickeytoken = (B7 7A 5C 56 19 34 E0 89)
    .ver 4:0:0:0
}
.assembly StructReads {}
.module StructReads.exe
.class public sequential ansi sealed Pair extends [mscorlib]System.ValueType {
    .field public int32 X
    .field public int32 Y
    .method public specialname rtspecialname instance void .ctor(int32 a, int32 b) cil managed {
        .maxstack 2
        nop
        ldarg.0
        ldarg.2
        stfld int32 Pair::Y
        ldarg.0
        ldarg.1
        stfld int32 Pair::X
        ret
    }
}
.class public sequential ansi sealed Outer extends [mscorlib]System.ValueType {
    .field public valuetype Pair Item
}
.class public auto ansi Probe extends [mscorlib]System.Object {
    .field public int32 Data
    .method public static int32 ReadArg(valuetype Pair p) cil managed {
        .maxstack 2
        ldarg.0
        ldfld int32 Pair::Y
        ldc.i4.1
        add
        ret
    }
    .method public static int32 Sum(valuetype Pair p) cil managed {
        .maxstack 2
        ldarga.s 0
        ldfld int32 Pair::X
        ldarga.s 0
        ldfld int32 Pair::Y
        add
        ret
    }
    .method public static int32 Construct() cil managed {
        .maxstack 2
        .locals init (valuetype Pair p, int32 total)
      Again:
        ldloc.1
        ldc.i4.3
        newobj instance void Pair::.ctor(int32, int32)
        stloc.0
        ldloc.0
        call int32 Probe::Sum(valuetype Pair)
        ldloca.s 0
        ldfld int32 Pair::X
        add
        stloc.1
        ldloc.1
        ldc.i4.s 45
        blt.s Again
        ldloc.1
        ret
    }
    .method public static int32 Copies() cil managed {
        .maxstack 2
        .locals init (valuetype Outer o, valuetype Pair p)
        ldloca.s 0
        ldflda valuetype Pair Outer::Item
        ldc.i4.7
        stfld int32 Pair::Y
        ldloc.0
        ldfld valuetype Pair Outer::Item
        stloc.1
        ldloca.s 1
        ldc.i4.s 23
        stfld int32 Pair::Y
        ldloc.0
        ldfld valuetype Pair Outer::Item
        call int32 Probe::ReadArg(valuetype Pair)
        ldloc.1
        ldfld int32 Pair::Y
        add
        ret
    }
    .method public static int32 Choose(int32 flag) cil managed {
        .maxstack 2
        .locals init (valuetype Pair a, valuetype Pair b)
        ldloca.s 0
        ldc.i4.5
        stfld int32 Pair::Y
        ldloca.s 1
        ldc.i4.7
        stfld int32 Pair::Y
        ldarg.0
        brfalse.s UseA
        ldloc.1
        br.s ReadField
      UseA:
        ldloc.0
      ReadField:
        ldfld int32 Pair::Y
        ret
    }
    .method public static int32 Repeated() cil managed {
        .maxstack 2
        .locals init (valuetype Pair p, int32 total)
        ldloca.s 0
        ldc.i4.s 9
        stfld int32 Pair::Y
      Again:
        ldloc.0
        ldfld int32 Pair::Y
        ldloc.1
        add
        stloc.1
        ldloc.1
        ldc.i4.s 36
        blt.s Again
        ldloc.1
        ret
    }
    .method public static int32 NullReceiver() cil managed {
        .maxstack 1
        .locals init (class Probe p)
        ldloc.0
        ldfld int32 Probe::Data
        ret
    }
    .method public static void Main() cil managed {
        .entrypoint
        call int32 Probe::Construct()
        call void [mscorlib]System.Console::WriteLine(int32)
        call int32 Probe::Copies()
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.0
        call int32 Probe::Choose(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        ldc.i4.1
        call int32 Probe::Choose(int32)
        call void [mscorlib]System.Console::WriteLine(int32)
        call int32 Probe::Repeated()
        call void [mscorlib]System.Console::WriteLine(int32)
        ret
    }
}
"#;

#[test]
#[ignore = "requires Mono and ilasm"]
fn adjacent_struct_field_loads_match_mono_and_preserve_step_boundaries() {
    let dir = std::env::temp_dir().join(format!("crysirror-struct-reads-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("Probe.il"), PROGRAM).unwrap();
    let assembled = Command::new("ilasm")
        .current_dir(&dir)
        .args(["Probe.il", "/output:Probe.exe"])
        .output()
        .unwrap();
    assert!(
        assembled.status.success(),
        "{}{}",
        String::from_utf8_lossy(&assembled.stdout),
        String::from_utf8_lossy(&assembled.stderr)
    );
    let mono = Command::new("mono").current_dir(&dir).arg("Probe.exe").output().unwrap();
    let image = fs::read(dir.join("Probe.exe")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(mono.status.success(), "{}", String::from_utf8_lossy(&mono.stderr));
    assert_eq!(String::from_utf8(mono.stdout).unwrap().lines().collect::<Vec<_>>(), ["45", "31", "5", "7", "36"]);

    for mut vm in [Runtime::new(), Runtime::with_game_config(Default::default())] {
        let asm = vm.load_assembly(&image).unwrap();
        // Exercise initial resolution, the linked slot and a branch directly
        // to the second instruction of the pair after warming the first.
        for _ in 0..4 {
            assert_eq!(vm.invoke_static(asm, "Probe", "Construct", &[]).unwrap(), Some(Value::I32(45)));
            // Four iterations (3, 9, 21, 45), each 13 + 8 ctor + 6 Sum.
            assert_eq!(vm.steps_executed(), 110);
            assert_eq!(vm.invoke_static(asm, "Probe", "Copies", &[]).unwrap(), Some(Value::I32(31)));
            for (flag, expected) in [(0, 5), (1, 7)] {
                let result = vm.invoke_static(asm, "Probe", "Choose", &[Value::I32(flag)]).unwrap();
                assert_eq!(result, Some(Value::I32(expected)));
            }
            let error = vm.invoke_static(asm, "Probe", "NullReceiver", &[]).unwrap_err();
            assert!(error.to_string().contains("NullReferenceException"), "{error}");
        }
        // A linked frameless constructor still consumes one level of
        // managed call depth, before the call to Sum can be reached.
        vm.config.max_frames = 1;
        let error = vm.invoke_static(asm, "Probe", "Construct", &[]).unwrap_err();
        assert!(error.to_string().contains("maximum managed call depth"), "{error}");
        assert_eq!(vm.steps_executed(), 3);
    }

    // Split a warmed constructor, an argument-address read and a
    // local-address read. SetMany charges its eight steps together.
    for limit in [56, 57, 62, 65, 69, 75, 109, 110] {
        let mut vm = Runtime::with_game_config(RuntimeConfig {
            max_steps: Some(limit),
            ..Default::default()
        });
        let asm = vm.load_assembly(&image).unwrap();
        let result = vm.invoke_static(asm, "Probe", "Construct", &[]);
        if limit < 110 {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("instruction budget exhausted"), "{error}");
            assert_eq!(vm.steps_executed(), if (57..65).contains(&limit) { 65 } else { limit + 1 });
        } else {
            assert_eq!(result.unwrap(), Some(Value::I32(45)));
            assert_eq!(vm.steps_executed(), 110);
        }
    }

    // 3 setup instructions, 4 iterations of 8, 2 final instructions.
    // The third iteration's ldloc and ldfld are steps 20 and 21.
    for limit in [19, 20, 21, 36, 37] {
        let mut vm = Runtime::with_config(RuntimeConfig {
            max_steps: Some(limit),
            ..Default::default()
        });
        let asm = vm.load_assembly(&image).unwrap();
        let result = vm.invoke_static(asm, "Probe", "Repeated", &[]);
        if limit < 37 {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("instruction budget exhausted"), "{error}");
            assert_eq!(vm.steps_executed(), limit + 1);
        } else {
            assert_eq!(result.unwrap(), Some(Value::I32(36)));
            assert_eq!(vm.steps_executed(), 37);
        }
    }
}
