// SPDX-License-Identifier: MPL-2.0
//! Classic Physics2DSettings (class 19). These modes are independent of
//! the per-world PhysicsCore2D/LowLevelPhysics2D schedule.
use super::*;
use crate::native::bind::native_entry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
enum Mode {
    Fixed = 0,
    Update = 1,
    Script = 2,
}

impl Mode {
    fn from_value(raw: i64) -> R<Self> {
        match raw {
            0 => Ok(Self::Fixed),
            1 => Ok(Self::Update),
            2 => Ok(Self::Script),
            _ => Err(host("unknown SimulationMode2D")),
        }
    }

    fn read(fields: &managed::Fields) -> R<Self> {
        // release.tsv: class 19 changed from bool m_AutoSimulation to
        // int m_SimulationMode at 2020.1.0a3. Older settings and new,
        // unconfigured worlds default to automatic fixed-step simulation.
        match fields.int("m_SimulationMode") {
            Some(value) => Self::from_value(value),
            None if fields.bool("m_AutoSimulation") == Some(false) => Ok(Self::Script),
            None => Ok(Self::Fixed),
        }
    }
}

fn current(e: &Engine) -> R<Mode> {
    Mode::read(&auto::static_fields(e, P2)?.0)
}

pub(crate) fn fixed(e: &Engine, vm: &mut Runtime) -> R<()> {
    if e.world()?.physics_2d.is_empty() || current(e)? != Mode::Fixed {
        return Ok(());
    }
    simulate(e, vm, e.clock()?.fixed_delta)
}

pub(crate) fn update(e: &Engine, vm: &mut Runtime) -> R<()> {
    if !e.since(2020, 1) || e.world()?.physics_2d.is_empty() || current(e)? != Mode::Update {
        return Ok(());
    }
    // Scaled frame delta, not the fixed clock. A paused frame must not
    // consume pending script forces or issue another set of contacts.
    let dt = e.clock()?.delta;
    if dt == 0. { return Ok(()); }
    simulate(e, vm, dt)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Some(module) = vm.assemblies()
        .find(|(_, a)| a.name == "UnityEngine.Physics2DModule")
        .map(|(id, _)| id)
    else { return };
    // Keep the original autoSimulation IL wrappers present in 2022.2+.
    // Only the 2017–2019 pair is a boolean InternalCall. The enum in
    // later signatures moved from Physics2DModule to CoreModule in 6000.5.
    let modern = e.since(2020, 1);
    let (get, set) = if modern {
        ("get_simulationMode", "set_simulationMode")
    } else {
        ("get_autoSimulation", "set_autoSimulation")
    };
    let Some(read) = native_entry(vm, module, P2, get, 0) else { return };
    let Some(write) = native_entry(vm, module, P2, set, 1) else { return };
    if read.has_this || write.has_this || write.return_type != TypeSig::Void
        || write.params[0] != read.return_type
    {
        return;
    }
    if modern {
        let Ok(ty) = vm.signature_type(module, &read.return_type, &[], &[]) else { return };
        if !vm.type_name(&ty).is_ok_and(|n| n == "UnityEngine.SimulationMode2D") { return; }
    } else if read.return_type != TypeSig::Bool {
        return;
    }
    on(vm, e, P2, &[get], 0, true, move |e, _, _| {
        let mode = current(e)?;
        Ok(if modern { Some(Value::I32(mode as i32)) } else { boolean(mode != Mode::Script) })
    });
    on(vm, e, P2, &[set], 1, true, move |e, _, a| {
        if modern {
            let raw = i64::from(a[0].as_i32()?);
            Mode::from_value(raw)?;
            auto::store(e, P2, None, "m_SimulationMode", managed::Value::Int(raw))?;
        } else {
            auto::store(e, P2, None, "m_AutoSimulation", managed::Value::Bool(bool_arg(&a[0])?))?;
        }
        Ok(None)
    });
}

#[test]
fn physics2d_simulation_mode_reads_both_settings_layouts() {
    use managed::{Fields, Value as Field};
    let mut fields = Fields::default();
    assert_eq!(Mode::read(&fields).unwrap(), Mode::Fixed);
    fields.0.push(("m_AutoSimulation".into(), Field::Bool(false)));
    assert_eq!(Mode::read(&fields).unwrap(), Mode::Script);
    for (n, expected) in [(1, Mode::Update), (2, Mode::Script), (0, Mode::Fixed)] {
        crate::native::bind::props::set_field(&mut fields, "m_SimulationMode", Field::Int(n));
        assert_eq!(Mode::read(&fields).unwrap(), expected);
    }
    assert!(Mode::from_value(-1).is_err() && Mode::from_value(3).is_err());
}
