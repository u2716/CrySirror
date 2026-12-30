// SPDX-License-Identifier: MPL-2.0
//! Temporary index for projecting v27 and v29 integer enum defaults into reflected CLR
//! fields. Native TypeIndex, global field row and projected token are distinct.
use super::{Metadata, row_range, u16_at, u32_at};
use anyhow::{Context, Result, ensure};
use crate::clr::metadata::{Constant, FieldDef, TypeSig};
use std::collections::{HashMap, HashSet};

struct Definition<'a> {
    backing: TypeSig,
    values: HashMap<&'a str, Constant>,
}

pub struct EnumLiterals<'a> {
    images: HashMap<&'a str, HashMap<String, Definition<'a>>>,
}

impl EnumLiterals<'_> {
    /// Apply a complete declaration or leave the existing fields untouched.
    /// The caller supplies the reflected enum's own TypeDef and declared fields,
    /// before synthesizing any missing value__ field.
    pub fn project(&self, image: &str, name: &str, owner: u32, fields: &mut [FieldDef]) -> bool {
        let Some(def) = self.images.get(image).and_then(|types| types.get(name)) else {
            return false;
        };
        if fields.len() != def.values.len() + 1 {
            return false;
        }
        let mut names = HashSet::with_capacity(fields.len());
        for f in fields.iter() {
            if f.owner != owner || f.constant.is_some() || !names.insert(f.name.as_str()) {
                return false;
            }
            if f.name == "value__" {
                if f.flags & 0x50 != 0 || f.ty != def.backing {
                    return false;
                }
            } else if f.flags & 0x50 != 0x50 || f.ty != TypeSig::ValueType(owner)
                || !def.values.contains_key(f.name.as_str())
            {
                return false;
            }
        }
        for f in fields {
            f.constant = def.values.get(f.name.as_str()).cloned();
        }
        true
    }
}

impl<'a> Metadata<'a> {
    /// Project defaults only for the verified encodings. v29 scalar
    /// defaults use a variable number of bytes, including sign folding
    /// for signed 32-bit values. v31's directory alone does not establish
    /// which encoding the original player uses.
    pub fn enum_literals(&self) -> Result<EnumLiterals<'a>> {
        ensure!(matches!(self.version, 27 | 29), "unsupported enum default encoding v{}", self.version);
        let mut byval = HashMap::with_capacity(self.types.len());
        let mut occupied = vec![false; self.fields.len()];
        for (i, ty) in self.types.iter().enumerate() {
            ensure!(byval.insert(u32_at(ty, 8), i).is_none(), "duplicate type index");
            let range = row_range(u32_at(ty, 32), u16_at(ty, 68).into(), self.fields.len())?;
            for in_use in &mut occupied[range] {
                ensure!(!*in_use, "overlapping field owners");
                *in_use = true;
            }
        }
        let core = self.image_types("mscorlib")?;
        let mut last = None;
        let mut ends = HashMap::new();
        let mut end = self.field_default_bytes.len();
        for row in self.field_defaults.iter().rev() {
            let field = u32_at(row, 0) as usize;
            ensure!(field < self.fields.len() && last.is_none_or(|n| n > field),
                "invalid field default order");
            last = Some(field);
            let offset = u32_at(row, 8);
            if offset != u32::MAX {
                ensure!((offset as usize) < end, "invalid field default offset");
                ends.insert(field, end - offset as usize);
                end = offset as usize;
            }
        }
        let mut images = HashMap::new();
        for (i, image) in self.images.iter().enumerate() {
            let asm = self.assemblies.get(u32_at(image, 4) as usize).context("enum assembly")?;
            let stem = self.string(u32_at(asm, 16))?;
            let file = self.string(u32_at(image, 0))?;
            ensure!(u32_at(asm, 0) as usize == i && file.strip_suffix(".dll")
                .or_else(|| file.strip_suffix(".DLL")).unwrap_or(file) == stem,
                "enum image identity mismatch");
            let range = row_range(u32_at(image, 8), u32_at(image, 12), self.types.len())?;
            let mut types = HashMap::new();
            for owner in range.clone() {
                let ty = &self.types[owner];
                if u32_at(ty, 80) & 3 != 3 {
                    continue;
                }
                // declaringTypeIndex and elementTypeIndex are Il2CppType
                // indices, including for nested classes with an empty namespace.
                let mut names = vec![self.string(u32_at(ty, 0))?];
                let mut outer = ty;
                while u32_at(outer, 12) != u32::MAX {
                    let parent = *byval.get(&u32_at(outer, 12)).context("enum enclosing type")?;
                    ensure!(range.contains(&parent) && names.len() < 32, "invalid enum nesting");
                    outer = &self.types[parent];
                    names.push(self.string(u32_at(outer, 0))?);
                }
                let ns = self.string(u32_at(outer, 4))?;
                names.reverse();
                let mut name = names.join("+");
                if !ns.is_empty() {
                    name = format!("{ns}.{name}");
                }
                let element = u32_at(ty, 20);
                let base = *byval.get(&element).context("missing enum element")?;
                let primitive = &self.types[base];
                ensure!(core.contains(&base) && self.string(u32_at(primitive, 4))? == "System"
                    && u32_at(primitive, 12) == u32::MAX, "invalid enum element");
                let backing = match self.string(u32_at(primitive, 0))? {
                    "SByte" => TypeSig::I1,
                    "Byte" => TypeSig::U1,
                    "Int16" => TypeSig::I2,
                    "UInt16" => TypeSig::U2,
                    "Int32" => TypeSig::I4,
                    "UInt32" => TypeSig::U4,
                    "Int64" => TypeSig::I8,
                    "UInt64" => TypeSig::U8,
                    _ => continue,
                };
                if self.version == 29 && !matches!(backing, TypeSig::I4 | TypeSig::U4) {
                    continue;
                }
                let fields = row_range(u32_at(ty, 32), u16_at(ty, 68).into(), self.fields.len())?;
                let mut values = HashMap::new();
                let mut has_backing = false;
                for row in fields {
                    let (field, _, _) = self.layout_field(row)?;
                    let entry = self.field_default(row)?;
                    if field == "value__" {
                        ensure!(!has_backing && entry.is_none(), "invalid enum backing field");
                        has_backing = true;
                        continue;
                    }
                    let (stored, bytes) = entry.context("missing enum default")?;
                    ensure!(stored == element, "enum default storage type mismatch");
                    let length = *ends.get(&row).context("missing enum default boundary")?;
                    let bytes = bytes.get(..length).context("invalid enum default boundary")?;
                    let value = if self.version == 29 {
                        let word = compressed_enum_word(bytes)?;
                        match backing {
                            TypeSig::I4 => Constant::I4(((word >> 1) ^ 0u32.wrapping_sub(word & 1)) as i32),
                            TypeSig::U4 => Constant::U4(word),
                            _ => anyhow::bail!("unverified enum storage type"),
                        }
                    } else {
                        integer(&backing, bytes).context("truncated enum default")?
                    };
                    ensure!(values.insert(field, value).is_none(), "ambiguous enum literal");
                }
                ensure!(has_backing, "missing enum backing field");
                ensure!(types.insert(name, Definition { backing, values }).is_none(),
                    "ambiguous enum declaration");
            }
            ensure!(images.insert(stem, types).is_none(), "ambiguous enum image");
        }
        Ok(EnumLiterals { images })
    }
}

/// Exact signed default representation of the installed v29 enum reader. The
/// host rejects invalid markers and truncated values before reading past data.
pub(crate) fn compressed_enum_word(bytes: &[u8]) -> Result<u32> {
    let lead = *bytes.first().context("truncated enum constant")?;
    let read = |n: usize| {
        bytes
            .get(1..1 + n)
            .context("truncated enum constant payload")
    };
    Ok(match lead {
        0..=0x7f => u32::from(lead),
        0x80..=0xbf => u32::from(lead & 0x3f) << 8 | u32::from(read(1)?[0]),
        0xc0..=0xdf => {
            let tail = read(3)?;
            u32::from_be_bytes([lead & 0x1f, tail[0], tail[1], tail[2]])
        }
        0xf0 => u32::from_le_bytes(read(4)?.try_into()?),
        0xfe => u32::MAX - 1,
        0xff => u32::MAX,
        _ => anyhow::bail!("invalid v29 enum constant marker {lead:#x}"),
    })
}

fn integer(ty: &TypeSig, bytes: &[u8]) -> Option<Constant> {
    Some(match ty {
        TypeSig::I1 => Constant::I1(*bytes.first()? as i8),
        TypeSig::U1 => Constant::U1(*bytes.first()?),
        TypeSig::I2 => Constant::I2(i16::from_le_bytes(bytes.get(..2)?.try_into().ok()?)),
        TypeSig::U2 => Constant::U2(u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?)),
        TypeSig::I4 => Constant::I4(i32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)),
        TypeSig::U4 => Constant::U4(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)),
        TypeSig::I8 => Constant::I8(i64::from_le_bytes(bytes.get(..8)?.try_into().ok()?)),
        TypeSig::U8 => Constant::U8(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(row: &mut [u8], at: usize, value: u32) {
        row[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn fixture() -> Vec<u8> {
        fixture_with("Int32")
    }

    fn fixture_with(primitive: &str) -> Vec<u8> {
        let mut strings = vec![0];
        let mut string = |s: &str| {
            let start = strings.len() as u32;
            strings.extend(s.bytes());
            strings.push(0);
            start
        };
        let mut types = [[0; 88]; 3];
        for (i, (ns, name)) in [("System", primitive), ("NS", "Container"), ("", "Choice")]
            .into_iter().enumerate()
        {
            put(&mut types[i], 0, string(name));
            put(&mut types[i], 4, string(ns));
            put(&mut types[i], 8, 500 + i as u32);
            put(&mut types[i], 12, if i == 2 { 501 } else { u32::MAX });
        }
        put(&mut types[2], 20, 500);
        put(&mut types[2], 68, 3);
        put(&mut types[2], 80, 3);
        let mut fields = [[0; 12]; 3];
        for (i, name) in ["value__", "Low", "High"].into_iter().enumerate() {
            put(&mut fields[i], 0, string(name));
            put(&mut fields[i], 4, if i == 0 { 600 } else { 601 });
            put(&mut fields[i], 8, 0x0400_0031 + i as u32);
        }
        let mut defaults = [[0; 12]; 2];
        for (i, d) in defaults.iter_mut().enumerate() {
            put(d, 0, i as u32 + 1);
            put(d, 4, 500);
            put(d, 8, 4 * i as u32);
        }
        let mut images = [[0; 40]; 2];
        let mut assemblies = [[0; 64]; 2];
        for (i, name) in ["mscorlib", "Game"].into_iter().enumerate() {
            put(&mut images[i], 0, string(&format!("{name}.dll")));
            put(&mut images[i], 4, i as u32);
            put(&mut images[i], 8, i as u32);
            put(&mut images[i], 12, i as u32 + 1);
            put(&mut assemblies[i], 0, i as u32);
            put(&mut assemblies[i], 16, string(name));
        }
        let mut bytes = vec![0; 256];
        put(&mut bytes, 0, 0xfab1_1baf);
        put(&mut bytes, 4, 27);
        put(&mut bytes, 8, 256);
        let mut table = |index: usize, data: &[u8]| {
            let start = bytes.len() as u32;
            put(&mut bytes, 8 + index * 8, start);
            put(&mut bytes, 12 + index * 8, data.len() as u32);
            bytes.extend_from_slice(data);
        };
        table(2, &strings);
        table(7, defaults.as_flattened());
        table(8, &[0xff, 0xff, 0xff, 0xff, 0x34, 0x12, 0, 0]);
        table(11, fields.as_flattened());
        table(19, types.as_flattened());
        table(20, images.as_flattened());
        table(21, assemblies.as_flattened());
        bytes
    }

    #[test]
    fn v27_enum_projection_uses_declaring_type_and_names_not_tokens_or_order() -> Result<()> {
        let bytes = fixture();
        let index = Metadata::parse(&bytes)?.enum_literals()?;
        let owner = 0x0200_0042;
        let mut fields = ["High", "Low", "value__"].map(|name| FieldDef {
            name: name.to_owned(), token: 0, owner, constant: None, rva: None,
            flags: if name == "value__" { 0x606 } else { 0x8056 },
            ty: if name == "value__" { TypeSig::I4 } else { TypeSig::ValueType(owner) },
        });
        for (i, f) in fields.iter_mut().enumerate() {
            f.token = 0x0400_0001 + i as u32;
        }
        let name = "NS.Container+Choice";
        assert!(!index.project("Other", name, owner, &mut fields));
        assert!(!index.project("Game", "NS.Choice", owner, &mut fields));
        assert!(!index.project("Game", name, owner, &mut fields[..2]));
        for mismatch in 0..5 {
            let mut wrong = fields.clone();
            match mismatch {
                0 => wrong[1].flags &= !0x40,
                1 => wrong[1].name = "High".into(),
                2 => wrong[1].ty = TypeSig::ValueType(owner + 1),
                3 => wrong[2].ty = TypeSig::U4,
                _ => wrong[1].owner += 1,
            }
            assert!(!index.project("Game", name, owner, &mut wrong));
            assert!(wrong.iter().all(|f| f.constant.is_none()));
        }
        assert!(index.project("Game", name, owner, &mut fields));
        assert_eq!(fields[0].constant, Some(Constant::I4(0x1234)));
        assert_eq!(fields[1].constant, Some(Constant::I4(-1)));
        assert_eq!(fields[2].constant, None);
        Ok(())
    }

    #[test]
    fn v27_enum_rejects_other_abi_type_and_truncated_or_overlapping_rows() -> Result<()> {
        let bytes = fixture();
        let defaults = u32_at(&bytes, 8 + 7 * 8) as usize;
        let ty = u32_at(&bytes, 8 + 19 * 8) as usize + 2 * 88;
        for (at, value) in [
            (4, 31), (defaults + 4, 501), (defaults + 8, u32::MAX),
            (defaults + 12, 1), (defaults + 20, 3), (defaults + 20, 8),
            (12 + 8 * 8, 7), (ty + 12, 502), (ty + 32, 1),
        ] {
            let mut invalid = bytes.clone();
            put(&mut invalid, at, value);
            assert!(Metadata::parse(&invalid)?.enum_literals().is_err(), "{at}={value}");
        }
        Ok(())
    }

    #[test]
    fn v29_enum_defaults_obey_width_signedness_and_row_boundary() -> Result<()> {
        let compressed = |ty| {
            let mut data = fixture_with(ty);
            put(&mut data, 4, 29);
            let defaults = u32_at(&data, 8 + 7 * 8) as usize;
            let blob = u32_at(&data, 8 + 8 * 8) as usize;
            put(&mut data, defaults + 20, 2);
            data[blob..blob + 7].copy_from_slice(&[0x80, 0x81, 0xf0, 0xff, 0xff, 0xff, 0xff]);
            (data, blob)
        };
        let (data, _) = compressed("Int32");
        let fields = |ty: TypeSig| ["Low", "High", "value__"].map(|name| FieldDef {
            name: name.to_string(), owner: 5, token: 0, constant: None, rva: None,
            flags: if name == "value__" { 0x606 } else { 0x8056 },
            ty: if name == "value__" { ty.clone() } else { TypeSig::ValueType(5) },
        });
        let project = |bytes: &[u8], ty: TypeSig| -> Result<_> {
            let mut dst = fields(ty);
            let index = Metadata::parse(bytes)?.enum_literals()?;
            assert!(index.project("Game", "NS.Container+Choice", 5, &mut dst));
            Ok(dst.map(|f| f.constant))
        };
        assert_eq!(project(&data, TypeSig::I4)?,
            [Some(Constant::I4(-65)), Some(Constant::I4(i32::MIN)), None]);
        let (data, _) = compressed("Int16");
        let index = Metadata::parse(&data)?.enum_literals()?;
        let mut narrow = fields(TypeSig::I2);
        assert!(!index.project("Game", "NS.Container+Choice", 5, &mut narrow));
        assert!(narrow.iter().all(|f| f.constant.is_none()));
        let (mut data, blob) = compressed("UInt32");
        assert_eq!(project(&data, TypeSig::U4)?,
            [Some(Constant::U4(129)), Some(Constant::U4(u32::MAX)), None]);
        data[blob] = 0xc0;
        assert!(Metadata::parse(&data)?.enum_literals().is_err());
        data[blob] = 0xe1;
        assert!(Metadata::parse(&data)?.enum_literals().is_err());
        Ok(())
    }

    #[test]
    fn v27_enum_signed_and_unsigned_widths_preserve_bits() {
        for (ty, width, expected) in [
            (TypeSig::I1, 1, Constant::I1(-1)), (TypeSig::U1, 1, Constant::U1(u8::MAX)),
            (TypeSig::I2, 2, Constant::I2(-1)), (TypeSig::U2, 2, Constant::U2(u16::MAX)),
            (TypeSig::I4, 4, Constant::I4(-1)), (TypeSig::U4, 4, Constant::U4(u32::MAX)),
            (TypeSig::I8, 8, Constant::I8(-1)), (TypeSig::U8, 8, Constant::U8(u64::MAX)),
        ] {
            assert_eq!(integer(&ty, &[0xff; 8][..width]), Some(expected));
            assert_eq!(integer(&ty, &[0xff; 8][..width - 1]), None);
        }
    }
}
