// SPDX-License-Identifier: MPL-2.0
//! Unity static renderers share the lightmap list, but carry independent
//! atlas transforms. Resolve serialized and script-set textures lazily.
use super::{Engine, Result, Runtime, props};
use crate::{
    PPtr,
    managed::{Fields, Value},
    native::{bind::auto, loader},
    world6::TexEnv,
};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Receiver {
    pub color: i32,
    pub direction: Option<i32>,
    pub shadowmask: Option<i32>,
    pub st: [f32; 4],
}

impl Receiver {
    pub fn texture(id: i32) -> TexEnv {
        TexEnv {
            texture: PPtr {
                file_id: props::INSTANCE_FILE,
                path_id: i64::from(id),
            },
            scale: [1.; 2],
            offset: [0.; 2],
        }
    }
}

#[derive(Default)]
pub(super) struct List {
    entries: Option<(Fields, Option<usize>)>,
    pub(super) warnings: Vec<String>,
    resolved: HashMap<usize, Option<(i32, Option<i32>, Option<i32>)>>,
}

pub(super) fn slot(e: &Engine, vm: &Runtime, fields: &Fields) -> Option<(usize, [f32; 4])> {
    let index = fields.int("m_LightmapIndex").filter(|i| (0..0xfffe).contains(i))?;
    Some((index as usize, crate::native::bind::renderer::baked_atlas_st(e, vm, fields)))
}

impl List {
    #[cfg(test)]
    pub fn receiver(
        &mut self,
        e: &Engine,
        vm: &mut Runtime,
        fields: &Fields,
    ) -> Result<Option<Receiver>> {
        self.resolve(e, vm, slot(e, vm, fields))
    }

    pub fn resolve(
        &mut self, e: &Engine, vm: &mut Runtime, slot: Option<(usize, [f32; 4])>,
    ) -> Result<Option<Receiver>> {
        let Some((index, st)) = slot else { return Ok(None) };
        if self.entries.is_none() {
            self.entries = Some(auto::static_fields(e, "UnityEngine.LightmapSettings")?);
        }
        let (entries, file) = self.entries.as_ref().unwrap();
        let Some(Value::Struct(entry)) = entries.array("m_Lightmaps").and_then(|v| v.get(index))
        else {
            return Ok(None);
        };
        let ids = match self.resolved.get(&index) {
            Some(pair) => *pair,
            None => {
                let direction_key = crate::native::bind::extras::lightmaps::direction_key(e, vm, entries, entry)?;
                let mut texture = |key: &str| -> Result<Option<i32>> {
                    let Some(Value::PPtr(p)) = entry.get(key) else {
                        return Ok(None);
                    };
                    if p.path_id == 0 {
                        return Ok(None);
                    }
                    if p.file_id == props::INSTANCE_FILE {
                        let id = i32::try_from(p.path_id)?;
                        return Ok(e.world()?.objects.contains_key(&id).then_some(id));
                    }
                    let Some(file) = *file else { return Ok(None) };
                    let v = loader::load_pptr(e, vm, file, *p)?;
                    Ok(e.world()?.try_id(&v))
                };
                let pair = match texture("m_Lightmap")? {
                    None => None,
                    Some(color) => {
                        let direction = direction_key.map(&mut texture).transpose()?.flatten();
                        let mask = match texture("m_ShadowMask") {
                            Ok(v) => v,
                            Err(err) => {
                                self.warnings.push(format!("Lightmap {index} shadow mask: {err:#}"));
                                None
                            }
                        };
                        Some((color, direction, mask))
                    }
                };
                self.resolved.insert(index, pair);
                pair
            }
        };
        Ok(ids.map(|(color, direction, shadowmask)| Receiver {
            color,
            direction,
            shadowmask,
            st,
        }))
    }
}
