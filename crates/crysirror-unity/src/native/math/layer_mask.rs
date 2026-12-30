// SPDX-License-Identifier: MPL-2.0
//! A serialized BitField maps to a single integer, not a vector component.
//! Converting masks through f32 would discard low layers when high layers are set.
use super::{FieldHandle, Layouts, R, Runtime, StructValue, TypeHandle, Value, host};
use crate::managed::Value as Field;
use crysirror_dotnet::clr::metadata::TypeSig;

fn bits(raw: &Field) -> R<i32> {
    let value = match raw {
        Field::Struct(fields) => fields.get("m_Bits"),
        other => Some(other),
    };
    match value {
        Some(Field::Int(n)) if (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(n) => {
            Ok(*n as i32)
        }
        _ => Err(host("expected integer LayerMask bits")),
    }
}

fn storage(ty: &TypeSig, value: i32) -> R<i32> {
    match ty {
        TypeSig::U2 => Ok(i32::from(value as u16)),
        TypeSig::I4 | TypeSig::U4 => Ok(value),
        _ => Err(host("unsupported LayerMask.m_Mask field type")),
    }
}

impl Layouts {
    fn mask_field(&self, vm: &mut Runtime) -> R<(TypeHandle, FieldHandle)> {
        let layout = self.get(vm, "UnityEngine.LayerMask")?;
        let [field] = layout.fields.as_slice() else {
            return Err(host("expected one LayerMask field"));
        };
        if vm.assembly(field.assembly)?.field(field.token)?.name != "m_Mask" {
            return Err(host("missing LayerMask.m_Mask"));
        }
        Ok((layout.ty, field.clone()))
    }

    pub(crate) fn layer_mask(&self, vm: &mut Runtime, raw: &Field) -> R<Value> {
        let (ty, field) = self.mask_field(vm)?;
        let sig = &vm.assembly(field.assembly)?.field(field.token)?.ty;
        let mut mask = StructValue::new(ty);
        mask.fields
            .insert(field, Value::I32(storage(sig, bits(raw)?)?));
        Ok(Value::Struct(Box::new(mask)))
    }

    pub(crate) fn layer_mask_bits(&self, vm: &mut Runtime, value: &Value) -> R<i32> {
        let (ty, field) = self.mask_field(vm)?;
        let Value::Struct(mask) = value else {
            return Err(host("expected LayerMask"));
        };
        if mask.ty != ty {
            return Err(host("wrong LayerMask type"));
        }
        let sig = &vm.assembly(field.assembly)?.field(field.token)?.ty;
        let slot = mask
            .fields
            .get(&field)
            .ok_or_else(|| host("LayerMask missing m_Mask"))?;
        storage(sig, slot.as_i32()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Fields;

    #[test]
    fn same_layer_bits_in_raw_and_wrapped_storage() {
        for n in [0x8100_0185u32, 0x7fff_ffff, 0xffff_ffff, 0x0000_8031] {
            let packed = Field::Int(i64::from(n));
            let wrapped = Field::Struct(Fields(vec![("m_Bits".into(), packed.clone())]));
            for raw in [packed, wrapped, Field::Int(i64::from(n as i32))] {
                let value = bits(&raw).unwrap();
                assert_eq!(storage(&TypeSig::I4, value).unwrap() as u32, n);
                assert_eq!(storage(&TypeSig::U2, value).unwrap(), (n & 0xffff) as i32);
            }
        }
        assert!(bits(&Field::Struct(Fields::default())).is_err());
        assert!(bits(&Field::Int(1 << 32)).is_err());
        assert!(storage(&TypeSig::R4, 1).is_err());
    }
}
