// SPDX-License-Identifier: MPL-2.0
//! Managed SH fields use RGB names. The serialized RenderSettings probe
//! uses a separate, channel-major array of 27 floats named sh[ 0]..sh[26].
use super::{Engine, R, Runtime, Value, host};
use crate::managed::{Fields, Value as Field};
use crate::native::bind::auto;
use crysirror_dotnet::clr::metadata::TypeSig;

const SH: &str = "UnityEngine.Rendering.SphericalHarmonicsL2";
const SETTINGS: &str = "UnityEngine.RenderSettings";

// Work on a single struct snapshot. A byref can point at an array element
// or an embedded value type. Publish once, after validating the full layout.
fn visit(vm: &Runtime, v: &Value, mut coefficient: impl FnMut(usize, &mut f32)) -> R<Value> {
    let mut value = match v {
        Value::ByRef(r) => vm.read_byref(r)?,
        v => v.clone(),
    };
    let Value::Struct(s) = &mut value else {
        return Err(host("expected a spherical harmonics struct"));
    };
    if vm.type_name(&s.ty)? != SH {
        return Err(host("wrong spherical harmonics type"));
    }
    let mut seen = [false; 27];
    for (key, value) in s.fields.iter_mut() {
        let field = vm.assembly(key.assembly)?.field(key.token)?;
        let [b's', b'h', channel, index @ b'0'..=b'8'] = field.name.as_bytes() else {
            return Err(host("unknown spherical harmonics field"));
        };
        let base = match channel {
            b'r' => 0,
            b'g' => 9,
            b'b' => 18,
            _ => return Err(host("unknown spherical harmonics channel")),
        };
        let i = base + usize::from(*index - b'0');
        if field.ty != TypeSig::R4 || std::mem::replace(&mut seen[i], true) {
            return Err(host("invalid spherical harmonics layout"));
        }
        let Value::F32(x) = value else {
            return Err(host("expected a Single spherical harmonics coefficient"));
        };
        coefficient(i, x);
    }
    if seen.contains(&false) {
        return Err(host("incomplete spherical harmonics layout"));
    }
    Ok(value)
}

/// Release type trees contain named floats. A managed edit stores a compact
/// float row. Neither form may shift subsequent probe indices on bad input.
pub(crate) fn baked_row(row: &Field) -> R<[f32; 27]> {
    match row {
        Field::Floats(values) => values
            .as_slice()
            .try_into()
            .map_err(|_| host("a baked probe needs 27 coefficients")),
        Field::Struct(fields) if fields.0.len() == 27 => {
            let mut sh = [0.; 27];
            let mut seen = [false; 27];
            for (key, value) in &fields.0 {
                let i = key
                    .strip_prefix("sh[")
                    .and_then(|key| key.strip_suffix(']'))
                    .and_then(|n| n.trim_start().parse::<usize>().ok())
                    .filter(|&n| n < 27)
                    .ok_or_else(|| host("unknown baked probe coefficient"))?;
                let Field::Float(x) = value else {
                    return Err(host("non-float baked probe coefficient"));
                };
                if std::mem::replace(&mut seen[i], true) {
                    return Err(host("duplicate baked probe coefficient"));
                }
                sh[i] = *x as f32;
            }
            Ok(sh)
        }
        _ => Err(host("invalid baked probe layout")),
    }
}

pub(crate) fn read(vm: &Runtime, v: &Value) -> R<[f32; 27]> {
    let mut sh = [0.; 27];
    visit(vm, v, |i, x| sh[i] = *x)?;
    Ok(sh)
}

pub(super) fn write(vm: &mut Runtime, out: &Value, sh: &[f32; 27]) -> R<()> {
    let Value::ByRef(r) = out else {
        return Err(host("expected a spherical harmonics reference"));
    };
    let value = visit(vm, out, |i, x| *x = sh[i])?;
    vm.write_byref(r, value)
}

pub(super) fn clear(_: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let [receiver] = a else {
        return Err(host("unexpected spherical harmonics clear signature"));
    };
    write(vm, receiver, &[0.; 27])?;
    Ok(None)
}

pub(super) fn set_ambient(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let [probe] = a else {
        return Err(host("expected an ambient probe"));
    };
    let fields = read(vm, probe)?
        .into_iter()
        .enumerate()
        .map(|(i, x)| (format!("sh[{i:2}]"), Field::Float(f64::from(x))))
        .collect();
    auto::store(
        e,
        SETTINGS,
        None,
        "m_AmbientProbe",
        Field::Struct(Fields(fields)),
    )?;
    // An older DynamicGI publication must not shadow a later explicit probe.
    let scene = e.world()?.active_scene;
    e.gfx()?.indirect.clear_environment(scene);
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind::extras::ambient_sh, session::empty_engine};
    use crysirror_dotnet::clr::value::ManagedByRef;

    #[test]
    fn baked_rows_use_explicit_indices_and_reject_truncated_or_duplicate_channels()
    -> anyhow::Result<()> {
        let mut fields = Fields(
            (0..27)
                .rev()
                .map(|i| (format!("sh[{i:2}]"), Field::Float(i as f64)))
                .collect(),
        );
        let decoded = baked_row(&Field::Struct(fields.clone()))?;
        assert_eq!(decoded, std::array::from_fn(|i| i as f32));
        assert_eq!(decoded, baked_row(&Field::Floats(decoded.to_vec()))?);
        fields.0[0].0 = "sh[ 0]".to_owned();
        assert!(baked_row(&Field::Struct(fields)).is_err());
        assert!(baked_row(&Field::Floats(vec![1.; 26])).is_err());
        Ok(())
    }

    #[test]
    fn clearing_a_reference_preserves_adjacent_probes_and_the_scene_copy() -> anyhow::Result<()> {
        let mut vm = Runtime::with_game_config(Default::default());
        vm.load_assembly(include_bytes!(
            "../../../../tests/fixtures/SphericalHarmonics.dll.bytes"
        ))?;
        let e = empty_engine("", [32, 32]);
        let first = e.world()?.new_scene("a", "", -1);
        let second = e.world()?.new_scene("b", "", -1);
        let data = std::array::from_fn::<_, 27, _>(|i| (i as f32 - 11.) / 8.);
        let sh = e.layouts.make(&mut vm, SH, &data)?;
        let ty = e.managed_type(&mut vm, SH)?;
        let array = vm.new_array(ty, vec![sh.clone(), sh])?;
        let at = |index| Value::ByRef(ManagedByRef::ArrayElement { array, index });
        e.world()?.active_scene = first;
        auto::store(&e, SETTINGS, None, "m_AmbientMode", Field::Int(4))?;
        set_ambient(&e, &mut vm, &[at(0)])?;
        clear(&e, &mut vm, &[at(0)])?;
        assert_eq!(read(&vm, &at(0))?, [0.; 27]);
        assert_eq!(read(&vm, &at(1))?, data);
        assert_eq!(ambient_sh(&e)?, data);
        e.world()?.active_scene = second;
        auto::store(&e, SETTINGS, None, "m_AmbientMode", Field::Int(4))?;
        set_ambient(&e, &mut vm, &[at(0)])?;
        assert_eq!(ambient_sh(&e)?, [0.; 27]);
        e.world()?.active_scene = first;
        assert_eq!(ambient_sh(&e)?, data);
        assert!(set_ambient(&e, &mut vm, &[Value::Null]).is_err());
        assert_eq!(ambient_sh(&e)?, data);
        Ok(())
    }
}
