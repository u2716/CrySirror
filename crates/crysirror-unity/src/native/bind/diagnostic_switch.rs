// SPDX-License-Identifier: MPL-2.0
//! Debug switch consumers in non-development desktop players. No native
//! DiagnosticSwitch instances exist on these paths. Do not synthesize
//! switch properties or register virtual methods for invented receivers.
use crate::native::Shared;
use crysirror_dotnet::clr::{Error, Runtime};

const DEBUG: &str = "UnityEngine.Debug";
const MESSAGE: &str = "Diagnostic switches are not supported in this build.";

// The Win64 2021.3.33f1 non-development player maps the name at file offset
// 0x1a62518 to 0xc1c00 via 0x1a68d48. Before marshaling an array it calls
// 0x62ebd0 with MESSAGE (0x16e4908), System and NotSupportedException
// (0x176bbe8, 0x176c400). As in the Linux releases, Debug.GetDiagnosticSwitch
// must propagate that exception from the getter, even for an unknown name.
// Keep this distinct from profile(), which also selects a Linux-only ABI
// in managed_references. The switch instance calls require a live m_Ptr.
fn win64_switch_consumer(vm: &Runtime, e: &Shared) -> bool {
    use crysirror_dotnet::clr::metadata::TypeSig;
    if e.build_target != Some(19) || !e.since(2021, 2) || e.since(6000, 0) {
        return false;
    }
    vm.assemblies().any(|(asm, m)| {
        if m.name != "UnityEngine.CoreModule" {
            return false;
        }
        let (Ok(debug), Ok(switch)) = (
            vm.find_type(asm, DEBUG),
            vm.find_type(asm, "UnityEngine.DiagnosticSwitch"),
        ) else {
            return false;
        };
        // As in mono6::conflicting_core_target, distinguish Windows native
        // WebCam from the managed Linux implementation. Before 2023.2 the
        // Win64 player exposed instance methods rather than IntPtr calls.
        let frame = "UnityEngine.Windows.WebCam.PhotoCaptureFrame";
        if ![("GetDataLength", TypeSig::I4), ("GetHasLocationData", TypeSig::Bool)]
            .iter().all(|(name, ret)| {
                super::native_entry(vm, asm, frame, name, 0)
                    .is_some_and(|s| s.has_this && s.return_type == *ret)
                || vm.find_method(asm, frame, &format!("{name}_Injected"), 1)
                    .and_then(|h| m.method(h.token))
                    .is_ok_and(|d| super::matches_static_icall(d, &[TypeSig::I], ret))
            })
        {
            return false;
        }
        let Ok(def) = m.type_def(switch.token) else { return false };
        if !def.fields.iter().filter_map(|&id| m.field(id).ok())
            .any(|f| f.name == "m_Ptr" && f.ty == TypeSig::I)
        {
            return false;
        }
        let array = TypeSig::SzArray(Box::new(TypeSig::Class(switch.token)));
        vm.find_method(asm, DEBUG, "get_diagnosticSwitches", 0)
            .and_then(|h| m.method(h.token))
            .is_ok_and(|d| d.owner == debug.token && super::matches_static_icall(d, &[], &array))
    })
}

pub(super) fn profile(vm: &Runtime, e: &Shared) -> bool {
    if e.build_target != Some(24) {
        return false;
    }
    vm.assemblies().any(|(_, m)| {
        m.name == "UnityEngine.CoreModule"
            && match e.unity_version.as_str() {
                "2020.3.49f1" => {
                    m.module_version_id
                        == [
                            0x9d, 0x59, 0xec, 0xd3, 0x67, 0xbf, 0x8b, 0x4b, 0x8a, 0x05, 0xef, 0xcf,
                            0x2a, 0x02, 0x08, 0x83,
                        ]
                }
                "2021.3.45f2" => {
                    m.module_version_id
                        == [
                            0x15, 0x48, 0x3e, 0x67, 0x6b, 0x1d, 0x82, 0x4f, 0xb5, 0x9a, 0xb0, 0x75,
                            0x7a, 0x77, 0x4a, 0x1d,
                        ]
                }
                "2022.3.62f3" => {
                    m.module_version_id
                        == [
                            0x22, 0x28, 0xa8, 0xc3, 0xa5, 0x90, 0x81, 0x4e, 0x98, 0xee, 0xe7, 0x53,
                            0x62, 0x86, 0x28, 0x10,
                        ]
                }
                "2023.2.22f1" | "6000.7.0f1" => {
                    super::props::mono6::verified_linux_core(e, m.module_version_id)
                }
                _ => false,
            }
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if !profile(vm, e) && !win64_switch_consumer(vm, e) {
        return;
    }
    if e.unity_version == "2020.3.49f1" {
        // 0x1074900 marshals name through ICallString::ToUTF8 and releases
        // storage. Like the original lookup (0x1074790), no switch is installed.
        super::on(
            vm,
            e,
            DEBUG,
            &["SetDiagnosticSwitch"],
            3,
            true,
            |_, vm, a| {
                if !a[0].is_null() {
                    let _ = crate::native::text(vm, &a[0])?;
                }
                Ok(None)
            },
        );
    } else {
        // 0x818195, 0x73b515, 0x765bf4 call CreateNotSupportedException
        // unconditionally. 6000.7 (BuildID 5de4bbd7) maps the getter at
        // 0x30e72e0 + 0x7f80 to 0x2cb88f0. Its call at 0x2cb893d loads
        // System / NotSupportedException at 0x3004ef5 and 0x3004efc.
        // The empty temporary vector never reaches managed code.
        super::on(
            vm,
            e,
            DEBUG,
            &["get_diagnosticSwitches"],
            0,
            true,
            |_, _, _| {
                Err(Error::Managed {
                    type_name: "System.NotSupportedException".into(),
                    message: MESSAGE.into(),
                    stack_trace: Vec::new(),
                })
            },
        );
    }
}

#[test]
#[ignore = "UNITY_FRAMEWORK_VERSION and UNITY_FRAMEWORK_DIR select original player"]
fn original_debug_switch_consumer() -> anyhow::Result<()> {
    use crysirror_dotnet::clr::Value;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let target = match std::env::var("UNITY_FRAMEWORK_TARGET").as_deref() {
        Ok("win64") => 19,
        Ok("linux64") | Err(std::env::VarError::NotPresent) => 24,
        _ => anyhow::bail!("expected win64 or linux64"),
    };
    let engine = |target| {
        crate::native::session::empty_engine_for_target(&version, [320, 240], Some(target))
    };
    let e = engine(target);
    let other = engine(if target == 19 { 24 } else { 19 });
    assert!(!win64_switch_consumer(&vm, &other));
    assert!(!profile(&vm, &other));
    super::install(&mut vm, &e);
    assert_eq!(profile(&vm, &e), target == 24);
    assert_eq!(win64_switch_consumer(&vm, &e), target == 19);
    let name = Value::Object(vm.string("missing-名前")?);
    let get = vm.find_method(asm, DEBUG, "GetDiagnosticSwitch", 1)?;
    if version == "2020.3.49f1" {
        let set = vm.find_method(asm, DEBUG, "SetDiagnosticSwitch", 3)?;
        for persistent in 0..=1 {
            assert_eq!(
                vm.invoke(
                    set.clone(),
                    &[name.clone(), name.clone(), Value::I32(persistent)]
                )?,
                None
            );
            assert_eq!(
                vm.invoke(get.clone(), std::slice::from_ref(&name))?,
                Some(Value::Null)
            );
        }
    } else {
        let all = vm.find_method(asm, DEBUG, "get_diagnosticSwitches", 0)?;
        assert!(vm.assembly(asm)?.method(get.token)?.body.is_some());
        assert!(vm.assembly(asm)?.method(all.token)?.body.is_none());
        for (m, args) in [(all, vec![]), (get, vec![name])] {
            let result = vm.invoke(m, &args);
            assert!(
                matches!(&result,Err(Error::Managed{type_name,message,..}) if type_name=="System.NotSupportedException" && message==MESSAGE),
                "{result:?}"
            );
        }
    }
    Ok(())
}
