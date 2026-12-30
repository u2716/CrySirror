// SPDX-License-Identifier: MPL-2.0
//! Player-only texture decoding. Keep the ordinary TypeTree reader (and
//! tools using it) lossless. Record a bounded range for large inline texture
//! payloads while still decoding aligned fields following the image.
use super::*;
use std::ops::Range;

impl TypeTree {
    /// Only a leading serialized string can be read without walking the
    /// remainder. Other layouts (including PropertyName) use full decoding.
    pub(crate) fn has_leading_name(&self) -> bool {
        self.nodes.get(1).is_some_and(|n| {
            n.level == 1 && n.name == "m_Name" && n.type_name == "string"
                && !n.is_array && self.children(1).iter().all(|&i| self.nodes[i].is_array)
        })
    }

    /// Mesh count can be read before touching any vertex/index buffers only
    /// when the second field is a fixed-stride SubMesh vector after m_Name.
    pub(crate) fn leading_submesh_stride(&self) -> Option<usize> {
        let root = self.nodes.first()?;
        if root.type_name != "Mesh" || root.is_array || !self.has_leading_name() {
            return None;
        }
        let i = self.end(1);
        let field = self.nodes.get(i)?;
        if field.level != 1 || field.name != "m_SubMeshes" || field.is_array {
            return None;
        }
        let [array] = self.children(i)[..] else { return None };
        let [size, data] = self.children(array)[..] else { return None };
        let item = &self.nodes[data];
        (self.nodes[array].is_array && self.nodes[size].byte_size == 4
            && item.type_name == "SubMesh" && !item.is_array && item.byte_size > 0)
            .then_some(item.byte_size as usize)
    }

    /// Sampling needs the actual keyframes and generic bindings, but no
    /// editor curves, retargeting deltas or event objects. Leave the full
    /// tree available for script queries. Stream words go straight into
    /// their numeric buffer instead of staging a Value for every 32 bits.
    pub(crate) fn motion_clip(&self, bytes: &[u8], refs: &[RefType]) -> Result<crate::animator::Clip> {
        let root = self.nodes.first().context("missing clip tree")?;
        ensure!(root.type_name == "AnimationClip" && !root.is_array, "not an AnimationClip");
        let mut r = Reader::new(bytes);
        let mut words = None;
        let Value::Struct(fields) = self.motion_field(0, &mut r, refs, &mut words)? else {
            bail!("missing motion fields");
        };
        ensure!(r.remaining() == 0, "trailing AnimationClip bytes");
        ensure!(fields.bool("m_Legacy") == Some(false), "legacy animation");
        crate::animator::Clip::decode_motion(&fields, words)
    }

    fn motion_field(&self, i: usize, r: &mut Reader, refs: &[RefType], words: &mut Option<Vec<u32>>) -> Result<Value> {
        let n = &self.nodes[i];
        ensure!(!n.is_array && n.level < 12, "unexpected motion container");
        let mut fields = Fields::default();
        for child in self.children(i) {
            let field = &self.nodes[child];
            let name = field.name.as_str();
            match (n.type_name.as_str(), name) {
                ("AnimationClip", "m_Name" | "m_Legacy" | "m_ClipBindingConstant") => {}
                ("AnimationClip", "m_MuscleClip") | ("ClipMuscleConstant", "m_Clip")
                | ("OffsetPtr", "data") | ("Clip", "m_StreamedClip") => {
                    fields.0.push((field.name.clone(), self.motion_field(child, r, refs, words)?));
                    continue;
                }
                ("AnimationClip", _) | ("ClipMuscleConstant",
                    "m_IndexArray" | "m_ValueArrayDelta" | "m_ValueArrayReferencePose"
                    | "m_DeltaPose" | "m_StopX" | "m_LeftFootStartX" | "m_RightFootStartX") => {
                    shader_name::skip_field(self, child, r)?;
                    continue;
                }
                ("StreamedClip", "data") if field.type_name == "vector" && !field.is_array => {
                    let [array] = self.children(child)[..] else { bail!("streamed vector layout") };
                    let [size, data] = self.children(array)[..] else { bail!("streamed array layout") };
                    let elem = &self.nodes[data];
                    ensure!(self.nodes[array].is_array && self.nodes[size].byte_size == 4
                        && !elem.is_array && matches!(elem.type_name.as_str(), "UInt32" | "unsigned int")
                        && elem.byte_size == 4 && elem.meta_flag & 0x4000 == 0
                        && self.end(data) == data + 1 && words.is_none(), "unexpected streamed words");
                    let count = r.count(4)?;
                    ensure!(count <= MAX_ELEMENTS, "excessive streamed word count");
                    let packed = r.take(count * 4)?;
                    *words = Some(packed.chunks_exact(4)
                        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect());
                    if (self.nodes[array].meta_flag | field.meta_flag) & 0x4000 != 0 {
                        r.align()?;
                    }
                    continue;
                }
                _ => {}
            }
            fields.0.push((field.name.clone(), self.value(r, child, refs, false)?));
        }
        if n.meta_flag & 0x4000 != 0 {
            r.align()?;
        }
        Ok(Value::Struct(fields))
    }

    /// Read a non-legacy clip header without allocating a Value per key.
    /// Read every other field normally, including trailing animation events.
    /// The caller retries the ordinary decoder for unrecognized layouts.
    pub(crate) fn clip_header(&self, bytes: &[u8], refs: &[RefType]) -> Result<Option<Fields>> {
        let Some(root) = self.nodes.first() else { return Ok(None) };
        if root.type_name != "AnimationClip" || root.is_array {
            return Ok(None);
        }
        let has_record = |index: usize| !self.nodes[index].is_array && self.children(index).len() > 1;
        let mut r = Reader::new(bytes);
        let mut header = Fields::default();
        let (mut curves, mut bindings) = (false, false);
        for i in self.children(0) {
            let n = &self.nodes[i];
            let value = match n.name.as_str() {
                "m_ClipBindingConstant" if has_record(i) => {
                    shader_name::skip_field(self, i, &mut r)?;
                    bindings = true;
                    continue;
                }
                "m_MuscleClip" if has_record(i) => {
                    let mut motion = Fields::default();
                    for j in self.children(i) {
                        let field = &self.nodes[j];
                        if crate::animator::curve_payload(&field.name) {
                            if field.name == "m_Clip" {
                                if field.is_array || self.children(j).is_empty() { return Ok(None); }
                                curves = true;
                            }
                            if field.name == "m_IndexArray" {
                                let index = self.value(&mut r, j, refs, false)?;
                                if let Some(bits) = crate::animator::index_flags(&index) {
                                    motion.0.push((crate::animator::INDEX_FLAGS.into(), Value::Int(bits)));
                                }
                            } else {
                                shader_name::skip_field(self, j, &mut r)?;
                            }
                        } else {
                            motion.0.push((field.name.clone(), self.value(&mut r, j, refs, false)?));
                        }
                    }
                    if n.meta_flag & 0x4000 != 0 { r.align()?; }
                    Value::Struct(motion)
                }
                _ => self.value(&mut r, i, refs, false)?,
            };
            header.0.push((n.name.clone(), value));
        }
        if root.meta_flag & 0x4000 != 0 { r.align()?; }
        ensure!(r.remaining() == 0, "trailing AnimationClip bytes");
        Ok((curves && bindings && header.bool("m_Legacy") == Some(false)).then_some(header))
    }

    pub(crate) fn texture_fields(
        &self,
        bytes: &[u8],
        refs: &[RefType],
    ) -> Result<(Fields, Option<Range<usize>>)> {
        let mut r = Reader::new(bytes);
        let mut range = None;
        let mut fields = Fields::default();
        for i in self.children(0) {
            let node = &self.nodes[i];
            let byte_array = node.is_array
                && matches!(self.children(i).as_slice(), [_, data]
                if self.end(*data) == *data + 1
                    && self.nodes[*data].meta_flag & 0x4000 == 0
                    && matches!(self.nodes[*data].type_name.as_str(), "UInt8" | "SInt8" | "char"));
            let value = if node.name == "image data"
                && (byte_array || (!node.is_array && node.type_name == "TypelessData"))
            {
                let size = r.count(1)?;
                ensure!(
                    !byte_array || size <= MAX_ELEMENTS,
                    "texture array size {size}"
                );
                let offset = r.position();
                let pixels = r.take(size)?;
                if node.meta_flag & 0x4000 != 0 {
                    r.align()?;
                }
                if size >= 256 * 1024 {
                    ensure!(range.is_none(), "duplicate inline texture payload");
                    range = Some(offset..offset + size);
                    Value::Bytes(Vec::new())
                } else {
                    Value::Bytes(pixels.to_vec())
                }
            } else {
                self.value(&mut r, i, refs, false)?
            };
            fields.0.push((node.name.clone(), value));
        }
        if self.nodes[0].meta_flag & 0x4000 != 0 {
            r.align()?;
        }
        ensure!(r.remaining() == 0, "trailing texture bytes");
        if fields
            .fields("m_StreamData")
            .and_then(|s| s.int("size"))
            .unwrap_or(0)
            != 0
            && let Some(span) = range.take()
        {
            // A native sidecar takes precedence. Preserve both payloads.
            fields.set("image data", Value::Bytes(bytes[span].to_vec()));
        }
        Ok((fields, range))
    }
}

#[test]
fn inline_range_excludes_count_padding_and_following_fields() -> Result<()> {
    let node = |ty: &str, name: &str, level| TypeNode {
        name: name.into(),
        type_name: ty.into(),
        is_array: false,
        byte_size: -1,
        level,
        meta_flag: 0x4000,
    };
    let tree = TypeTree {
        nodes: vec![
            node("Texture2D", "Base", 0),
            node("TypelessData", "image data", 1),
            node("int", "tail", 1),
        ],
    };
    for len in [3usize, 262145] {
        let mut raw = (len as i32).to_le_bytes().to_vec();
        raw.extend((0..len).map(|x| x as u8));
        raw.resize(raw.len().next_multiple_of(4), 0);
        raw.extend(1234i32.to_le_bytes());
        let (mut fields, range) = tree.texture_fields(&raw, &[])?;
        assert_eq!(fields.int("tail"), Some(1234));
        if len > 3 {
            let range = range.unwrap();
            assert_eq!(range, 4..4 + len);
            assert!(fields.set("image data", Value::Bytes(raw[range].to_vec())));
        } else {
            assert!(range.is_none());
        }
        assert_eq!(fields, tree.decode(&raw)?);
        assert!(tree.texture_fields(&raw[..len], &[]).is_err());
    }
    Ok(())
}
