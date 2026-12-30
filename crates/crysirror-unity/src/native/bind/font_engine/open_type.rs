// SPDX-License-Identifier: MPL-2.0
//! Font collections, variation selectors and the OpenType layout records of
//! the 2021.3 FontEngine. A `Populate…` call selects the records which the
//! following `Get…FromMarshallingArray` copies into the caller's array.
use super::*;
use crysirror_text::font_face::layout::{LayoutKind, MarkAttachment, Substitution};
use std::collections::BTreeSet;

const NS: &str = "UnityEngine.TextCore.LowLevel.";

/// Records selected by the last `Populate…` call.
#[derive(Clone, Debug, Default)]
pub(super) struct Records {
    substitutions: Vec<Substitution>,
    marks: Vec<MarkAttachment>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Single,
    Multiple,
    Alternate,
    Ligature,
}

const KINDS: [(Kind, &str); 4] = [(Kind::Single, "Single"), (Kind::Multiple, "Multiple"), (Kind::Alternate, "Alternate"), (Kind::Ligature, "Ligature")];

fn of(kind: Kind, s: &Substitution) -> bool {
    kind == match s {
        Substitution::Single { .. } => Kind::Single,
        Substitution::Multiple { .. } => Kind::Multiple,
        Substitution::Alternate { .. } => Kind::Alternate,
        Substitution::Ligature { .. } => Kind::Ligature,
    }
}

pub(super) fn array(e: &Engine, vm: &mut Runtime, ty: &str, values: Vec<Value>) -> R<Value> {
    let ty = e.managed_type(vm, ty)?;
    Ok(Value::Object(vm.new_array(ty, values)?))
}

pub(super) fn ids(vm: &mut Runtime, glyphs: &[u16]) -> R<Value> {
    let ty = vm.builtin("System.UInt32");
    let values = glyphs.iter().map(|&g| Value::I32(i32::from(g))).collect();
    Ok(Value::Object(vm.new_array(ty, values)?))
}

fn substitution_value(e: &Engine, vm: &mut Runtime, s: &Substitution) -> R<Value> {
    let glyph = |g: u16| Value::I32(i32::from(g));
    match s {
        Substitution::Single { target, substitute } => {
            make_struct(e, vm, &format!("{NS}SingleSubstitutionRecord"), &[("m_TargetGlyphID", glyph(*target)), ("m_SubstituteGlyphID", glyph(*substitute))])
        }
        Substitution::Multiple { target, substitutes } | Substitution::Alternate { target, substitutes } => {
            let name = if matches!(s, Substitution::Multiple { .. }) { "Multiple" } else { "Alternate" };
            let list = ids(vm, substitutes)?;
            make_struct(e, vm, &format!("{NS}{name}SubstitutionRecord"), &[("m_TargetGlyphID", glyph(*target)), ("m_SubstituteGlyphIDs", list)])
        }
        Substitution::Ligature { components, ligature } => {
            let list = ids(vm, components)?;
            make_struct(e, vm, &format!("{NS}LigatureSubstitutionRecord"), &[("m_ComponentGlyphIDs", list), ("m_LigatureGlyphID", glyph(*ligature))])
        }
    }
}

fn mark_value(e: &Engine, vm: &mut Runtime, m: &MarkAttachment, to_marks: bool) -> R<Value> {
    let anchor = make_struct(e, vm, &format!("{NS}GlyphAnchorPoint"), &[("m_XCoordinate", Value::F32(m.base_anchor[0])), ("m_YCoordinate", Value::F32(m.base_anchor[1]))])?;
    let position = make_struct(e, vm, &format!("{NS}MarkPositionAdjustment"), &[("m_XPositionAdjustment", Value::F32(m.mark_anchor[0])), ("m_YPositionAdjustment", Value::F32(m.mark_anchor[1]))])?;
    let (base, mark) = (Value::I32(i32::from(m.base)), Value::I32(i32::from(m.mark)));
    if to_marks {
        make_struct(e, vm, &format!("{NS}MarkToMarkAdjustmentRecord"), &[("m_BaseMarkGlyphID", base), ("m_BaseMarkGlyphAnchorPoint", anchor), ("m_CombiningMarkGlyphID", mark), ("m_CombiningMarkPositionAdjustment", position)])
    } else {
        make_struct(e, vm, &format!("{NS}MarkToBaseAdjustmentRecord"), &[("m_BaseGlyphID", base), ("m_BaseGlyphAnchorPoint", anchor), ("m_MarkGlyphID", mark), ("m_MarkPositionAdjustment", position)])
    }
}

fn marks_name(to_marks: bool) -> &'static str {
    if to_marks { "MarkToMark" } else { "MarkToBase" }
}

fn glyph_set(vm: &Runtime, a: &Value) -> R<BTreeSet<u16>> {
    Ok(indexes(vm, a)?.into_iter().collect())
}

/// `(glyphs, out count)` or `(glyphs, lookup, out count)`.
fn lookup(a: &[Value]) -> R<Option<u16>> {
    if a.len() < 3 {
        return Ok(None);
    }
    Ok(Some(u16::try_from(a[1].as_i32()?).unwrap_or(u16::MAX)))
}

fn copy(vm: &mut Runtime, target: &Value, values: &[Value]) -> R<Option<Value>> {
    if !target.is_null() {
        write_elements(vm, target, values)?;
    }
    Ok(Some(Value::I32(SUCCESS)))
}

fn substitutions(vm: &mut Runtime, e: &Shared) {
    for (kind, name) in KINDS {
        let record = format!("{NS}{name}SubstitutionRecord");
        on(vm, e, OWNER, &[&format!("GetAll{name}SubstitutionRecords")], 0, true, move |e, vm, _| {
            let f = face(e)?;
            let mut all = f.substitutions(None, &f.all_glyphs());
            all.retain(|s| of(kind, s));
            let values = all.iter().map(|s| substitution_value(e, vm, s)).collect::<R<Vec<_>>>()?;
            Ok(Some(array(e, vm, &record, values)?))
        });
        for (form, arity) in [("", 2), ("_for_LookupIndex", 3), ("_from_GlyphIndexes", 3)] {
            on(vm, e, OWNER, &[&format!("Populate{name}SubstitutionRecordMarshallingArray{form}")], arity, true, move |e, vm, a| {
                let Some(f) = state(e)?.face.clone() else { return Ok(Some(Value::I32(INVALID_FACE))) };
                let mut found = f.substitutions(lookup(a)?, &glyph_set(vm, &a[0])?);
                found.retain(|s| of(kind, s));
                put(vm, &a[a.len() - 1], Value::I32(found.len() as i32))?;
                state(e)?.records.substitutions = found;
                Ok(Some(Value::I32(SUCCESS)))
            });
        }
        on(vm, e, OWNER, &[&format!("Get{name}SubstitutionRecordsFromMarshallingArray")], 1, true, |e, vm, a| {
            let records = state(e)?.records.substitutions.clone();
            let values = records.iter().map(|s| substitution_value(e, vm, s)).collect::<R<Vec<_>>>()?;
            copy(vm, &a[0], &values)
        });
    }
}

fn marks(vm: &mut Runtime, e: &Shared) {
    for to_marks in [false, true] {
        let name = marks_name(to_marks);
        let record = format!("{NS}{name}AdjustmentRecord");
        let ty = record.clone();
        on(vm, e, OWNER, &[&format!("GetAll{name}AdjustmentRecords")], 0, true, move |e, vm, _| {
            let f = face(e)?;
            let all = f.mark_attachments(None, to_marks, &f.all_glyphs());
            let values = all.iter().map(|m| mark_value(e, vm, m, to_marks)).collect::<R<Vec<_>>>()?;
            Ok(Some(array(e, vm, &ty, values)?))
        });
        // Every attachment on one base glyph.
        on(vm, e, OWNER, &[&format!("Get{name}AdjustmentRecords")], 1, true, move |e, vm, a| {
            let f = face(e)?;
            let base = a[0].as_i32()? as u32;
            let mut all = f.mark_attachments(None, to_marks, &f.all_glyphs());
            all.retain(|m| u32::from(m.base) == base);
            let values = all.iter().map(|m| mark_value(e, vm, m, to_marks)).collect::<R<Vec<_>>>()?;
            Ok(Some(array(e, vm, &record, values)?))
        });
        on(vm, e, OWNER, &[&format!("Get{name}AdjustmentRecord_Injected")], 3, true, move |e, vm, a| {
            let pair = [a[0].as_i32()? as u16, a[1].as_i32()? as u16];
            let found = face(e)?.mark_attachments(None, to_marks, &pair.into_iter().collect());
            if let Some(m) = found.iter().find(|m| [m.base, m.mark] == pair) {
                let v = mark_value(e, vm, m, to_marks)?;
                put(vm, &a[2], v)?;
            }
            Ok(None)
        });
        for (form, arity) in [("", 2), ("_for_LookupIndex", 3)] {
            on(vm, e, OWNER, &[&format!("Populate{name}AdjustmentRecordMarshallingArray{form}")], arity, true, move |e, vm, a| {
                let Some(f) = state(e)?.face.clone() else { return Ok(Some(Value::I32(INVALID_FACE))) };
                let found = f.mark_attachments(lookup(a)?, to_marks, &glyph_set(vm, &a[0])?);
                put(vm, &a[a.len() - 1], Value::I32(found.len() as i32))?;
                state(e)?.records.marks = found;
                Ok(Some(Value::I32(SUCCESS)))
            });
        }
        on(vm, e, OWNER, &[&format!("Get{name}AdjustmentRecordsFromMarshallingArray")], 1, true, move |e, vm, a| {
            let records = state(e)?.records.marks.clone();
            let values = records.iter().map(|m| mark_value(e, vm, m, to_marks)).collect::<R<Vec<_>>>()?;
            copy(vm, &a[0], &values)
        });
    }
}

fn pairs(vm: &mut Runtime, e: &Shared) {
    on(vm, e, OWNER, &["GetPairAdjustmentRecord_Injected"], 3, true, |e, vm, a| {
        let (first, second) = (a[0].as_i32()? as u16, a[1].as_i32()? as u16);
        let p = face(e)?.pair_adjustment(first, second).unwrap_or_default();
        let v = pair_value(e, vm, first, second, &p)?;
        put(vm, &a[2], v)?;
        Ok(None)
    });
    for (name, arity) in [("GetAllPairAdjustmentRecords", 0), ("GetPairAdjustmentRecords", 1)] {
        on(vm, e, OWNER, &[name], arity, true, move |e, vm, a| {
            let f = face(e)?;
            let first = if arity == 0 { None } else { Some(a[0].as_i32()? as u32) };
            let mut values = Vec::new();
            for x in f.all_glyphs().into_iter().filter(|x| first.is_none_or(|g| g == u32::from(*x))) {
                for y in 0..f.glyph_count() {
                    if let Some(p) = f.pair_adjustment(x, y) {
                        values.push(pair_value(e, vm, x, y, &p)?);
                    }
                }
            }
            Ok(Some(array(e, vm, &format!("{NS}GlyphPairAdjustmentRecord"), values)?))
        });
    }
    for (name, arity) in [
        ("PopulatePairAdjustmentRecordMarshallingArray", 2),
        ("PopulatePairAdjustmentRecordMarshallingArray_from_KernTable", 2),
        ("PopulatePairAdjustmentRecordMarshallingArray_for_LookupIndex", 3),
    ] {
        on(vm, e, OWNER, &[name], arity, true, |e, vm, a| {
            let Some(f) = state(e)?.face.clone() else { return Ok(Some(Value::I32(INVALID_FACE))) };
            let glyphs = indexes(vm, &a[0])?;
            set_pairs(e, vm, f.pairs_among(&glyphs), &a[a.len() - 1])
        });
    }
    on(vm, e, OWNER, &["GetPairAdjustmentRecordsFromMarshallingArray"], 1, true, |e, vm, a| {
        let pairs = state(e)?.pairs.clone();
        let values = pairs.iter().map(|(x, y, p)| pair_value(e, vm, *x, *y, p)).collect::<R<Vec<_>>>()?;
        copy(vm, &a[0], &values)
    });
}

/// `OTL_TableType`: GPOS and GSUB are the tables with a layout directory.
fn table_kind(value: i32) -> R<LayoutKind> {
    match value {
        0x4000 => Ok(LayoutKind::Positioning),
        0x8000 => Ok(LayoutKind::Substitution),
        _ => Err(host(format!("OpenType table {value:#x} has no layout directory"))),
    }
}

fn layout_arrays(e: &Engine, vm: &mut Runtime, kind: LayoutKind) -> R<[Value; 3]> {
    let layout = face(e)?.layout(kind);
    let name = |e: &Engine, vm: &mut Runtime, s: &str| -> R<Value> { Ok(e.string(vm, s)?.unwrap_or(Value::Null)) };
    let mut scripts = Vec::new();
    for s in &layout.scripts {
        let mut languages = Vec::new();
        for l in &s.languages {
            let (tag, features) = (name(e, vm, &l.tag)?, ids(vm, &l.features)?);
            languages.push(make_struct(e, vm, &format!("{NS}OTL_Language"), &[("tag", tag), ("featureIndexes", features)])?);
        }
        let languages = array(e, vm, &format!("{NS}OTL_Language"), languages)?;
        let tag = name(e, vm, &s.tag)?;
        scripts.push(make_struct(e, vm, &format!("{NS}OTL_Script"), &[("tag", tag), ("languages", languages)])?);
    }
    let mut features = Vec::new();
    for (tag, lookups) in &layout.features {
        let (tag, lookups) = (name(e, vm, tag)?, ids(vm, lookups)?);
        features.push(make_struct(e, vm, &format!("{NS}OTL_Feature"), &[("tag", tag), ("lookupIndexes", lookups)])?);
    }
    let mut lookups = Vec::new();
    for (ty, flags, set) in &layout.lookups {
        lookups.push(make_struct(e, vm, &format!("{NS}OTL_Lookup"), &[
            ("lookupType", Value::I32(i32::from(*ty))),
            ("lookupFlag", Value::I32(i32::from(*flags))),
            ("markFilteringSet", Value::I32(i32::from(set.unwrap_or(0)))),
        ])?);
    }
    Ok([
        array(e, vm, &format!("{NS}OTL_Script"), scripts)?,
        array(e, vm, &format!("{NS}OTL_Feature"), features)?,
        array(e, vm, &format!("{NS}OTL_Lookup"), lookups)?,
    ])
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for name in ["UnloadFontFace_Internal", "UnloadAllFontFaces_Internal"] {
        on(vm, e, OWNER, &[name], 0, true, |e, _, _| {
            state(e)?.face = None;
            Ok(Some(Value::I32(SUCCESS)))
        });
    }
    on(vm, e, OWNER, &["GetFaceCount"], 0, true, |e, _, _| {
        Ok(Some(Value::I32(state(e)?.face.as_ref().map_or(0, |f| f.face_count() as i32))))
    });
    on(vm, e, OWNER, &["GetFontFaces_Internal"], 0, true, |e, vm, _| {
        let Some(f) = state(e)?.face.clone() else { return Ok(Some(Value::Null)) };
        let styles = (0..f.face_count()).map(|i| f.sibling(i).map(|f| f.metrics().style)).collect::<Result<Vec<_>, _>>().map_err(anyhow_err)?;
        Ok(Some(crate::player_bindings::string_array(vm, styles.into_iter())?))
    });
    // Earlier TextCore modules size a reusable string[] with GetFaceCount,
    // fill it, then copy exactly the live prefix to a fresh public array.
    // A smaller collection must not overwrite the unused scratch entries.
    use crysirror_dotnet::clr::metadata::TypeSig as T;
    if let Ok(ty) = e.managed_type(vm, OWNER)
        && crate::native::bind::native_entry(vm, ty.assembly, OWNER, "GetFontFaces_Internal", 1)
            .is_some_and(|sig| !sig.has_this && sig.return_type == T::I4
                && sig.params == [T::SzArray(Box::new(T::String))])
    {
        on(vm, e, OWNER, &["GetFontFaces_Internal"], 1, true, |e, vm, a| {
            let Some(face) = state(e)?.face.clone() else {
                return Ok(Some(Value::I32(INVALID_FACE)));
            };
            let n = face.face_count();
            if a[0].is_null() || array_len(vm, &a[0])? < n as usize {
                return Err(host("short font face marshalling array"));
            }
            let mut names = Vec::with_capacity(n as usize);
            for i in 0..n {
                let sibling = face.sibling(i).map_err(anyhow_err)?;
                names.push(Value::Object(vm.string(&sibling.metrics().style)?));
            }
            write_elements(vm, &a[0], &names)?;
            Ok(Some(Value::I32(SUCCESS)))
        });
    }
    system::install(vm, e);
    // Atlas texels are uploaded with the frame either way.
    on(vm, e, OWNER, &["SetTextureUploadMode"], 1, true, |_, _, _| Ok(None));
    on(vm, e, OWNER, &["GetVariantGlyphIndex"], 2, true, |e, _, a| {
        let (code, selector) = (a[0].as_i32()? as u32, a[1].as_i32()? as u32);
        let found = state(e)?.face.as_ref().and_then(|f| f.variant_glyph_index(code, selector));
        Ok(Some(Value::I32(i32::from(found.unwrap_or(0)))))
    });
    substitutions(vm, e);
    marks(vm, e);
    pairs(vm, e);
    on(vm, e, OWNER, &["GetOpenTypeLayoutTable_Injected"], 2, true, |e, vm, a| {
        let [scripts, features, lookups] = layout_arrays(e, vm, table_kind(a[0].as_i32()?)?)?;
        put_fields(vm, &a[1], &[("scripts", scripts), ("features", features), ("lookups", lookups)])?;
        Ok(None)
    });
    for (i, name) in ["GetOpenTypeLayoutScripts", "GetOpenTypeLayoutFeatures", "GetOpenTypeLayoutLookups"].into_iter().enumerate() {
        on(vm, e, OWNER, &[name], 0, true, move |e, vm, _| Ok(Some(layout_arrays(e, vm, LayoutKind::Substitution)?[i].clone())));
    }
}

#[test]
#[ignore = "original TextCoreModule with GetFontFaces(string[]) and a local TTC"]
fn original_collection_face_scratch_buffer() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["mscorlib", "netstandard", "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule", "UnityEngine.TextRenderingModule"] {
        let file = dir.join(format!("{name}.dll"));
        if file.is_file() { vm.load_assembly(&fs::read(file)?)?; }
    }
    let module = vm.load_assembly(&fs::read(dir.join("UnityEngine.TextCoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(&env::var("UNITY_FRAMEWORK_VERSION")?,
        [320, 200], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let bytes = fs::read(env::var("UNITY_TEST_FONT")?)?;
    assert_eq!(load(&e, bytes, Some(24), 0)?, SUCCESS);
    let face = face(&e)?;
    let n = face.face_count() as usize;
    assert!(n > 1, "choose a font collection");
    let out = crate::player_bindings::string_array(&mut vm, vec!["tail".to_owned(); n + 1].into_iter())?;
    let get = vm.find_method(module, OWNER, "GetFontFaces_Internal", 1)?;
    assert_eq!(vm.invoke(get.clone(), std::slice::from_ref(&out))?, Some(Value::I32(SUCCESS)));
    let items = vm.array_values(&out)?;
    for (i, item) in items[..n].iter().enumerate() {
        assert_eq!(crate::native::text(&vm, item)?, face.sibling(i as u32)?.metrics().style);
    }
    assert_eq!(crate::native::text(&vm, &items[n])?, "tail");
    let short = crate::player_bindings::string_array(&mut vm, vec!["unchanged".to_owned(); n-1].into_iter())?;
    assert!(vm.invoke(get, std::slice::from_ref(&short)).is_err());
    assert_eq!(crate::native::text(&vm, &vm.array_values(&short)?[0])?, "unchanged");
    let array = vm.invoke_static(module, OWNER, "GetFontFaces", &[])?.unwrap();
    assert_eq!(array_len(&vm, &array)?, n);
    Ok(())
}
