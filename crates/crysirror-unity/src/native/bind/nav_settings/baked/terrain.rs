// SPDX-License-Identifier: MPL-2.0
//! HeightmapData stores a TerrainData reference and origin in surface space.
//! UnityPlayer Linux x64 0xe4600b -> Terrain at 0x16fb180 -> 0x1775730.
//! Inclusive normalized bounds, triangle interpolation, no clamping beyond
//! the terrain edge. A changed TerrainData supersedes its serialized source.
use super::{Fields, R, Vec3, host};
use crate::{
    managed::Value,
    native::{Engine, assets::Source, bind::terrain},
};
use std::sync::{Arc, OnceLock};

pub(super) struct TerrainHeights {
    climb: f32,
    maps: Vec<Map>,
}

struct Map {
    position: Vec3,
    file: usize,
    ptr: crate::PPtr,
    resolved: OnceLock<Source>,
    original: OnceLock<terrain::Data>,
}

impl Map {
    fn source(&self, e: &Engine) -> R<Source> {
        if let Some(&source) = self.resolved.get() {
            return Ok(source);
        }
        let mut files = e.files()?;
        let file = files
            .resolve(self.file, self.ptr.file_id)
            .map_err(super::anyhow_err)?
            .ok_or_else(|| host("NavMeshData missing terrain dependency"))?;
        let source = Source {
            file,
            path_id: self.ptr.path_id,
        };
        if files.info(source).map_err(super::anyhow_err)?.class_id != 156 {
            return Err(host("NavMeshData heightmap reference is not TerrainData"));
        }
        let _ = self.resolved.set(source);
        Ok(source)
    }

    fn height(&self, e: &Engine, p: Vec3) -> R<Option<f32>> {
        let src = self.source(e)?;
        let local = p - self.position;
        let id = e
            .loaded
            .lock()
            .map_err(|_| host("loaded objects"))?
            .get(&src)
            .copied();
        if let Some(id) = id
            && let Some(data) = e.gfx()?.terrain_data.get(&id)
        {
            return Ok(data.sample_local(local).map(|y| y + self.position.y));
        }
        let data = match self.original.get() {
            Some(data) => data,
            None => {
                let fields = e.files()?.decode(src).map_err(super::anyhow_err)?;
                let decoded = terrain::navigation_heightmap(&fields)?;
                self.original.get_or_init(|| decoded)
            }
        };
        Ok(data.sample_local(local).map(|y| y + self.position.y))
    }
}

impl TerrainHeights {
    pub(super) fn read(f: &Fields, file: Option<usize>) -> R<Option<Arc<Self>>> {
        let Some(raw) = f.get("m_Heightmaps") else {
            return Ok(None);
        };
        let Value::Array(entries) = raw else {
            return Err(host("NavMeshData.m_Heightmaps array"));
        };
        let mut maps = Vec::new();
        for entry in entries {
            let Value::Struct(entry) = entry else {
                return Err(host("HeightmapData structure"));
            };
            let ptr = entry
                .pptr("terrainData")
                .ok_or_else(|| host("HeightmapData.terrainData"))?;
            if ptr.path_id == 0 {
                continue;
            }
            let position = entry
                .get("position")
                .and_then(super::height::vertex)
                .ok_or_else(|| host("HeightmapData.position"))?;
            let file = file.ok_or_else(|| host("HeightmapData missing source file"))?;
            maps.push(Map {
                position,
                file,
                ptr,
                resolved: OnceLock::new(),
                original: OnceLock::new(),
            });
        }
        if maps.is_empty() {
            return Ok(None);
        }
        let climb = f
            .fields("m_NavMeshBuildSettings")
            .and_then(|s| s.float("agentClimb"))
            .map(|v| v as f32)
            .filter(|v| v.is_finite() && *v >= 0.)
            .ok_or_else(|| host("HeightmapData.agentClimb"))?;
        Ok(Some(Arc::new(Self { climb, maps })))
    }

    pub(super) fn sample(&self, e: &Engine, p: Vec3) -> R<Option<f32>> {
        let mut best = None;
        for map in &self.maps {
            if let Some(y) = map.height(e, p)?
                && y < p.y + self.climb
                && best.is_none_or(|other| y > other)
            {
                best = Some(y);
            }
        }
        Ok(best)
    }
}

#[test]
fn terrain_uses_cell_diagonal_inclusive_edges_and_live_edits() -> anyhow::Result<()> {
    use crate::native::session;
    let e = session::empty_engine_for_target("2019.4.9f1", [800, 600], Some(24));
    let terrain_data = |heights: [i16; 4]| {
        let hm = Fields(vec![
            ("m_Resolution".into(), Value::Int(2)),
            (
                "m_Heights".into(),
                Value::Bytes(heights.into_iter().flat_map(i16::to_le_bytes).collect()),
            ),
            ("m_Scale".into(), Value::Floats(vec![2., 1., 4.])),
        ]);
        terrain::navigation_heightmap(&Fields(vec![("m_Heightmap".into(), Value::Struct(hm))]))
    };
    let origin = Vec3::new(3., 0.25, -5.);
    let entry = |path_id| {
        Value::Struct(Fields(vec![
            ("position".into(), Value::Floats(origin.to_array().to_vec())),
            (
                "terrainData".into(),
                Value::PPtr(crate::PPtr {
                    file_id: 0,
                    path_id,
                }),
            ),
        ]))
    };
    let f = Fields(vec![
        (
            "m_Heightmaps".into(),
            Value::Array(vec![entry(0), entry(1), entry(2)]),
        ),
        (
            "m_NavMeshBuildSettings".into(),
            Value::Struct(Fields(vec![("agentClimb".into(), Value::Float(1.))])),
        ),
    ]);
    let terrain = TerrainHeights::read(&f, Some(0))?.unwrap();
    assert_eq!(terrain.maps.len(), 2);
    let source = Source {
        file: 0,
        path_id: 1,
    };
    for (i, map) in terrain.maps.iter().enumerate() {
        let _ = map.resolved.set(Source {
            file: 0,
            path_id: 1 + i as i64,
        });
        let data = terrain_data(if i == 0 {
            [0, 0, 0, 32766]
        } else {
            [-16383; 4]
        })?;
        assert!(map.original.set(data).is_ok());
    }
    let query = |x, y, z| terrain.sample(&e, origin + Vec3::new(x, y, z));
    assert_eq!(query(1., 0., 2.)?, Some(0.75));
    assert_eq!(query(1.5, 0., 1.)?, Some(0.5));
    assert_eq!(query(2., 0., 4.)?, Some(-0.25)); // upper layer equals the ceiling
    assert_eq!(query(2., 0.25, 4.)?, Some(1.25));
    assert_eq!(query(2.001, 0.25, 4.)?, None);
    assert_eq!(query(1., -2., 2.)?, None);
    e.loaded.lock().unwrap().insert(source, 11);
    e.gfx()?.terrain_data.insert(11, terrain_data([0; 4])?);
    assert_eq!(query(1., 0., 2.)?, Some(0.25));
    Ok(())
}
