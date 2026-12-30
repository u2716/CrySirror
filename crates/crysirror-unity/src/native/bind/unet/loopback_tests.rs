// SPDX-License-Identifier: MPL-2.0
//! Invoke the original managed constructors, topology conversion and public
//! send/receive wrappers without a generated C# harness or a socket.
use super::super::*;
use Value::{ByRef, I32, Object};

const NET: &str = "UnityEngine.Networking.NetworkTransport";
const GLOBAL: &str = "UnityEngine.Networking.GlobalConfig";
const CONN: &str = "UnityEngine.Networking.ConnectionConfig";
const TOPO: &str = "UnityEngine.Networking.HostTopology";

#[test]
#[ignore = "original handle-based UnityEngine.UNETModule.dll"]
fn original_unet_loopback_events_and_lifetime() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.UNETModule.dll"))?)?;
    assert_eq!(abi::handle_module(&vm), Some(asm));
    install(&mut vm, &version);
    // These members came and went independently in 2018.3–2019.3.
    // Don't register a name in players which don't actually declare it.
    for (name, n) in [
        ("SetMulticastLock", 1), ("UnloadEncryptionLibraryInternal", 0),
        ("IsEncryptionActiveInternal", 0), ("GetEncryptionSafeMaxPacketSizeInternal", 1),
    ] {
        let declared = vm.find_method(asm, NET, name, n).is_ok();
        assert_eq!(vm.has_named_binding(NET, name, n, true), declared, "{name}");
    }
    assert!(!vm.has_named_binding(NET, "LoadEncryptionLibraryInternal", 1, true));
    for (name, n) in [("Init", 1), ("AddHost", 2), ("ReceiveFromHost", 7), ("Send", 6)] {
        let h = vm.find_method(asm, NET, name, n)?;
        assert!(vm.assembly(asm)?.method(h.token)?.body.is_some());
        assert!(!vm.has_named_binding(NET, name, n, true));
    }
    let make = |vm: &mut Runtime, ty: &str, args: &[Value]| -> R<_> {
        let o = vm.new_object(&vm.find_type(asm, ty)?)?;
        let root = vm.root(o)?;
        let ctor = vm.find_method(asm, ty, ".ctor", args.len())?;
        let mut a = vec![Object(o)];
        a.extend_from_slice(args);
        vm.invoke(ctor, &a)?;
        Ok(root)
    };
    let net = |vm: &mut Runtime, name: &str, a: &[Value]| -> R<Value> {
        Ok(vm.invoke_static(asm, NET, name, a)?.unwrap_or(Value::Null))
    };
    let g = make(&mut vm, GLOBAL, &[])?;
    vm.invoke(vm.find_method(asm, GLOBAL, "set_MaxHosts", 1)?, &[Object(g.object()), I32(2)])?;
    net(&mut vm, "Init", &[Object(g.object())])?;
    let c = make(&mut vm, CONN, &[])?;
    assert_eq!(vm.invoke(vm.find_method(asm, CONN, "AddChannel", 1)?, &[Object(c.object()), I32(3)])?, Some(I32(0)));
    let topo = make(&mut vm, TOPO, &[Object(c.object()), I32(1)])?;
    let add = |vm: &mut Runtime, port| net(vm, "AddHost", &[Object(topo.object()), I32(port)]);
    let left = add(&mut vm, 23200)?;
    let right = add(&mut vm, 23201)?;
    assert!(left.as_i32()? >= 0 && right.as_i32()? >= 0 && left != right);
    assert_eq!(add(&mut vm, 23202)?, I32(-1));

    let i32_ty = vm.builtin("System.Int32");
    let ints = vm.new_array(i32_ty, vec![I32(-1); 3])?;
    let errors = vm.new_byte_array(vec![255])?;
    let source = vm.new_byte_array(vec![0, 128, 255])?;
    let output = vm.new_byte_array(vec![85; 4])?;
    let _roots = [vm.root(ints)?, vm.root(errors)?, vm.root(source)?, vm.root(output)?];
    let byref = |array, index| ByRef(ManagedByRef::ArrayElement { array, index });
    let err = byref(errors, 0);
    let ip = Object(vm.string("127.0.0.1")?);
    let args = [left.clone(), ip, I32(23201), I32(0), err.clone()];
    let id = net(&mut vm, "Connect", &args)?;
    assert!(id.as_i32()? > 0);
    assert_eq!(vm.byte_array(errors)?, [0]);
    let receive = |vm: &mut Runtime, h: &Value| net(vm, "ReceiveFromHost", &[
        h.clone(), byref(ints, 0), byref(ints, 1), Object(output), I32(4), byref(ints, 2), err.clone(),
    ]);
    assert_eq!(receive(&mut vm, &left)?, I32(1));
    assert_eq!(vm.array_values(&Object(ints))?[0], id);
    assert_eq!(receive(&mut vm, &right)?, I32(1));
    let remote = vm.array_values(&Object(ints))?[0].clone();
    let send = |vm: &mut Runtime, name, channel| net(vm, name, &[
        left.clone(), id.clone(), I32(channel), Object(source), I32(3), err.clone(),
    ]);
    assert_eq!(send(&mut vm, "Send", 1)?, I32(0));
    assert_eq!(vm.byte_array(errors)?, [3]);
    assert_eq!(send(&mut vm, "QueueMessageForSending", 0)?, I32(1));
    assert_eq!(vm.byte_array(errors)?, [0]);
    vm.write_byref(&ManagedByRef::ArrayElement { array: source, index: 1 }, I32(9))?;
    assert_eq!(receive(&mut vm, &right)?, I32(3));
    let ep = [left.clone(), id, err.clone()];
    assert_eq!(net(&mut vm, "SendQueuedMessages", &ep)?, I32(1));
    assert_eq!(receive(&mut vm, &right)?, I32(0));
    assert_eq!(vm.array_values(&Object(ints))?, [remote, I32(0), I32(3)]);
    assert_eq!(vm.byte_array(output)?, [0, 128, 255, 85]);
    assert_eq!(net(&mut vm, "GetOutgoingUserBytesCount", &[])?, I32(3));
    assert_eq!(net(&mut vm, "Disconnect", &ep)?, I32(1));
    assert_eq!(receive(&mut vm, &right)?, I32(2));
    assert_eq!(net(&mut vm, "SendQueuedMessages", &ep)?, I32(0));
    assert_eq!(vm.byte_array(errors)?, [2]);
    net(&mut vm, "Shutdown", &[])?;
    assert_eq!(net(&mut vm, "get_IsStarted", &[])?, I32(0));
    net(&mut vm, "Init", &[])?;
    assert_eq!(receive(&mut vm, &right)?, I32(3));
    assert_eq!(vm.byte_array(errors)?, [1]);
    assert_eq!(net(&mut vm, "GetOutgoingUserBytesCount", &[])?, I32(0));
    net(&mut vm, "Shutdown", &[])?;
    super::private_entries(&mut vm, asm, 2)?;
    Ok(())
}

#[test]
fn unet_payload_type_and_short_copy_boundaries() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let int = vm.builtin("System.Int32");
    let array = Object(vm.new_array(int, vec![I32(513), I32(-1)])?);
    assert!(read(&vm, &array, 2).is_err());
    assert!(write(&mut vm, &array, 2, &[2, 3]).is_err());
    assert_eq!(vm.array_values(&array)?, [I32(513), I32(-1)]);
    let byte = vm.builtin("System.Byte");
    let grid = Object(vm.new_md_array(byte, &[1, 2], vec![I32(0), I32(1)])?);
    assert!(read(&vm, &grid, 2).is_err());
    let buffer = Object(vm.new_byte_array(vec![128, 255, 99])?);
    assert_eq!(read(&vm, &buffer, 2)?, [128, 255]);
    assert!(read(&vm, &buffer, -1).is_err());
    assert!(read(&vm, &buffer, 4).is_err());
    assert!(!write(&mut vm, &buffer, 1, &[1, 2])?);
    assert!(!write(&mut vm, &buffer, 8, &[1, 2, 3, 4])?);
    assert_eq!(read(&vm, &buffer, 3)?, [128, 255, 99]);
    Ok(())
}
