// SPDX-License-Identifier: MPL-2.0
//! Static Visual Studio Compiled Mesh Objects for a BasicEffect-style pipeline.
//! Format and UV rules: Microsoft DirectXTK, Src/{CMO.h,ModelLoadCMO.cpp}
//! <https://github.com/microsoft/DirectXTK/tree/main/Src>. Names are metadata
//! only. Resolving textures belongs to the caller's asset namespace.
use anyhow::{Context, Result, ensure};
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct Mesh {
    pub name: String,
    pub materials: Vec<Material>,
    pub parts: Vec<Part>,
    pub index_buffers: Vec<Vec<u16>>,
    pub vertex_buffers: Vec<Vec<Vertex>>,
    /// Bounding sphere (x, y, z, radius), then box minimum and maximum.
    pub extents: [f32; 10],
}

#[derive(Clone, Debug)]
pub struct Part {
    pub material: usize,
    pub index_buffer: usize,
    pub vertex_buffer: usize,
    /// Triangle list, in index units within the selected buffer.
    pub indices: Range<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    /// R8G8B8A8, with no material tint or premultiplication applied.
    pub color: [u8; 4],
    /// Already transformed for the first material referencing this vertex.
    pub uv: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct Material {
    pub name: String,
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub specular_power: f32,
    pub emissive: [f32; 4],
    pub uv_transform: [f32; 16],
    pub pixel_shader: String,
    /// Slot zero names the diffuse texture. Empty slots have no texture.
    pub textures: [String; 8],
}

impl Default for Material {
    fn default() -> Self {
        Self {
            name: "Default".into(),
            ambient: [0.2, 0.2, 0.2, 1.0],
            diffuse: [0.8, 0.8, 0.8, 1.0],
            specular: [0.0, 0.0, 0.0, 1.0],
            specular_power: 1.0,
            emissive: [0.0, 0.0, 0.0, 1.0],
            uv_transform: std::array::from_fn(|i| if i % 5 == 0 { 1.0 } else { 0.0 }),
            pixel_shader: String::new(),
            textures: Default::default(),
        }
    }
}

/// Decode an entire little-endian static CMO. Skeletal animation, skinning
/// and trailing extensions are rejected. Custom shader names are retained as
/// metadata, not executed. Input, expanded tables and index visits are bounded.
pub fn decode(bytes: &[u8]) -> Result<Vec<Mesh>> {
    ensure!(bytes.len() <= 64 << 20, "CMO too large");
    let mut reader = Reader {
        bytes,
        allocation_left: 128 << 20,
        visits_left: 32 << 20,
    };
    let meshes = reader.table(4, 1..=TABLE_LIMIT, Reader::mesh)?;
    ensure!(reader.bytes.is_empty(), "trailing CMO data");
    Ok(meshes)
}

const TABLE_LIMIT: usize = u16::MAX as usize;

struct Reader<'a> {
    bytes: &'a [u8],
    allocation_left: usize,
    visits_left: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (data, rest) = self
            .bytes
            .split_at_checked(len)
            .context("short CMO stream")?;
        self.bytes = rest;
        Ok(data)
    }

    fn num(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?) as usize)
    }

    fn floats<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut values = [0.0; N];
        for v in &mut values {
            *v = f32::from_le_bytes(self.take(4)?.try_into()?);
            ensure!(v.is_finite(), "invalid CMO float");
        }
        Ok(values)
    }

    fn charge(&mut self, size: usize) -> Result<()> {
        self.allocation_left = self
            .allocation_left
            .checked_sub(size)
            .context("CMO allocation limit")?;
        Ok(())
    }

    fn name(&mut self) -> Result<String> {
        let n = self.num()?;
        ensure!(n <= TABLE_LIMIT, "CMO name too long");
        let data = self.take(n * 2)?;
        self.charge(n * 3)?;
        let units = data
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]));
        let mut name = String::with_capacity(n * 3);
        for ch in char::decode_utf16(units) {
            name.push(ch.context("invalid UTF-16 in CMO name")?);
        }
        Ok(name)
    }

    fn table<T>(
        &mut self,
        min_bytes: usize,
        allowed: std::ops::RangeInclusive<usize>,
        mut read: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let n = self.num()?;
        ensure!(
            allowed.contains(&n) && n <= self.bytes.len() / min_bytes,
            "invalid CMO table size {n}"
        );
        self.charge(
            n.checked_mul(size_of::<T>())
                .context("CMO table overflow")?,
        )?;
        let mut table = Vec::new();
        table.try_reserve_exact(n)?;
        for _ in 0..n {
            table.push(read(self)?);
        }
        Ok(table)
    }

    fn material(&mut self) -> Result<Material> {
        let mut material = Material {
            name: self.name()?,
            ambient: self.floats()?,
            diffuse: self.floats()?,
            specular: self.floats()?,
            specular_power: self.floats::<1>()?[0],
            emissive: self.floats()?,
            uv_transform: self.floats()?,
            pixel_shader: self.name()?,
            textures: Default::default(),
        };
        for slot in &mut material.textures {
            *slot = self.name()?;
        }
        Ok(material)
    }

    fn part(&mut self) -> Result<Part> {
        let material = self.num()?;
        let index_buffer = self.num()?;
        let vertex_buffer = self.num()?;
        let start = self.num()?;
        let end = self
            .num()?
            .checked_mul(3)
            .and_then(|n| start.checked_add(n))
            .context("CMO index range overflow")?;
        Ok(Part {
            material,
            index_buffer,
            vertex_buffer,
            indices: start..end,
        })
    }

    fn vertex(&mut self) -> Result<Vertex> {
        Ok(Vertex {
            position: self.floats()?,
            normal: self.floats()?,
            tangent: self.floats()?,
            color: self.take(4)?.try_into()?,
            uv: self.floats()?,
        })
    }

    fn mesh(&mut self) -> Result<Mesh> {
        let name = self.name()?;
        let mut materials = self.table(172, 0..=TABLE_LIMIT, Self::material)?;
        if materials.is_empty() {
            self.charge(size_of::<Material>() + "Default".len())?;
            materials.push(Material::default());
        }
        ensure!(self.take(1)?[0] == 0, "unsupported CMO skeleton");
        let parts = self.table(20, 1..=TABLE_LIMIT, Self::part)?;
        let index_buffers = self.table(6, 1..=TABLE_LIMIT, |r| {
            r.table(2, 1..=usize::MAX, |r| {
                Ok(u16::from_le_bytes(r.take(2)?.try_into()?))
            })
        })?;
        let vertex_buffers = self.table(56, 1..=TABLE_LIMIT, |r| {
            r.table(52, 1..=usize::MAX, Self::vertex)
        })?;
        ensure!(self.num()? == 0, "unsupported CMO skinning buffers");
        let extents = self.floats()?;
        let mut mesh = Mesh {
            name,
            materials,
            parts,
            index_buffers,
            vertex_buffers,
            extents,
        };
        mesh.prepare(&mut self.visits_left)?;
        Ok(mesh)
    }
}

impl Mesh {
    fn prepare(&mut self, visits_left: &mut usize) -> Result<()> {
        let mut visited: Vec<_> = self
            .vertex_buffers
            .iter()
            .map(|v| vec![false; v.len()])
            .collect();
        for part in &self.parts {
            let m = &self
                .materials
                .get(part.material)
                .context("bad CMO material")?
                .uv_transform;
            let ib = self
                .index_buffers
                .get(part.index_buffer)
                .context("bad CMO index buffer")?;
            let vb = self
                .vertex_buffers
                .get_mut(part.vertex_buffer)
                .context("bad CMO vertex buffer")?;
            ensure!(
                part.indices.end <= ib.len(),
                "CMO draw outside index buffer"
            );
            // DirectXTK's non-DGSL UV pass walks the entire IB, even for
            // a partial draw. Bound the work of repeatedly shared buffers.
            *visits_left = visits_left
                .checked_sub(ib.len())
                .context("CMO index visit limit")?;
            let seen = &mut visited[part.vertex_buffer];
            for &index in ib {
                let i = usize::from(index);
                let vertex = vb.get_mut(i).context("CMO index outside vertex buffer")?;
                if !seen[i] {
                    seen[i] = true;
                    let [u, v] = vertex.uv;
                    vertex.uv = [u * m[0] + v * m[4] + m[12], u * m[1] + v * m[5] + m[13]];
                    ensure!(vertex.uv.iter().all(|c| c.is_finite()), "CMO UV overflow");
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(data: &mut Vec<u8>, words: &[u32]) {
        data.extend(words.iter().flat_map(|v| v.to_le_bytes()));
    }

    fn text(data: &mut Vec<u8>, name: &str) {
        words(data, &[name.encode_utf16().count() as u32]);
        data.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    }

    fn floats(data: &mut Vec<u8>, values: &[f32]) {
        data.extend(values.iter().flat_map(|v| v.to_le_bytes()));
    }

    fn material(data: &mut Vec<u8>, offset: f32) {
        text(data, "葉");
        floats(data, &[0.1, 0.2, 0.3, 1., 0.4, 0.5, 0.6, 0.7]);
        floats(data, &[0., 0., 0., 1., 16., 0.1, 0., 0., 1.]);
        floats(
            data,
            &[
                2., 0., 0., 0., 0.5, -1., 0., 0., 0., 0., 1., 0., offset, 0., 0., 1.,
            ],
        );
        text(data, "basic");
        text(data, "Leaf.dds");
        words(data, &[0; 6]);
        text(data, "last");
    }

    fn geometry(data: &mut Vec<u8>, parts: &[[u32; 5]]) {
        data.push(0);
        words(data, &[parts.len() as u32]);
        for part in parts {
            words(data, part);
        }
        words(data, &[2, 6]);
        data.extend([0u16, 1, 2, 2, 1, 3].into_iter().flat_map(u16::to_le_bytes));
        words(data, &[3]);
        data.extend([3u16, 4, 0].into_iter().flat_map(u16::to_le_bytes));
        words(data, &[2]);
        for x in [1., 2.] {
            words(data, &[5]);
            for i in 0..5 {
                floats(data, &[x, 0., i as f32, 0., 1., 0., 1., 0., 0., -1.]);
                data.extend([1, 3, 7, 255]);
                floats(data, &[0.25, 0.5]);
            }
        }
        words(data, &[0]);
        floats(data, &[1., 0., 2., 4., 1., 0., 0., 2., 0., 4.]);
    }

    fn simple() -> Vec<u8> {
        let mut data = Vec::new();
        words(&mut data, &[1, 0, 0]);
        geometry(&mut data, &[[0, 0, 0, 3, 1]]);
        data
    }

    #[test]
    fn materialless_mesh_has_default_lighting_and_exact_draw_range() {
        let meshes = decode(&simple()).unwrap();
        let mesh = &meshes[0];
        assert_eq!(mesh.materials.len(), 1);
        let m = &mesh.materials[0];
        assert_eq!(m.ambient, [0.2, 0.2, 0.2, 1.]);
        assert_eq!(m.diffuse, [0.8, 0.8, 0.8, 1.]);
        assert_eq!(m.specular_power, 1.);
        assert!(m.textures.iter().all(String::is_empty));
        let part = &mesh.parts[0];
        assert_eq!(
            &mesh.index_buffers[part.index_buffer][part.indices.clone()],
            &[2, 1, 3]
        );
        let v = mesh.vertex_buffers[part.vertex_buffer][3];
        assert_eq!(v.position, [1., 0., 3.]);
        assert_eq!(v.normal, [0., 1., 0.]);
        assert_eq!(v.tangent, [1., 0., 0., -1.]);
        assert_eq!(v.color, [1, 3, 7, 255]);
        assert_eq!(v.uv, [0.25, 0.5]);
        assert_eq!(mesh.extents[3], 4.);
    }

    #[test]
    fn first_material_wins_across_entire_shared_ib_per_vertex_buffer() {
        let mut data = Vec::new();
        words(&mut data, &[2]);
        text(&mut data, "🌿");
        words(&mut data, &[2]);
        material(&mut data, 1.);
        material(&mut data, 2.);
        geometry(
            &mut data,
            &[[0, 0, 0, 3, 1], [1, 1, 0, 0, 1], [1, 0, 1, 0, 2]],
        );
        data.extend_from_slice(&simple()[4..]);
        let meshes = decode(&data).unwrap();
        assert_eq!(meshes.len(), 2);
        assert_eq!(meshes[0].name, "🌿");
        assert_eq!(meshes[1].vertex_buffers[0][0].uv, [0.25, 0.5]);
        let m = &meshes[0].materials[0];
        assert_eq!(m.name, "葉");
        assert_eq!(m.pixel_shader, "basic");
        assert_eq!(m.diffuse, [0.4, 0.5, 0.6, 0.7]);
        assert_eq!(m.specular_power, 16.);
        assert_eq!(m.emissive, [0.1, 0., 0., 1.]);
        assert_eq!(m.textures[0], "Leaf.dds");
        assert_eq!(m.textures[7], "last");
        let vb = &meshes[0].vertex_buffers;
        assert_eq!(vb[0][0].uv, [1.75, -0.5]); // first IB, outside its draw
        assert_eq!(vb[0][2].uv, [1.75, -0.5]); // repeated index
        assert_eq!(vb[0][4].uv, [2.75, -0.5]); // only in second IB
        assert_eq!(vb[1][0].uv, [2.75, -0.5]); // separate VB
        assert_eq!(vb[1][4].uv, [0.25, 0.5]); // never referenced
    }

    #[test]
    fn malformed_counts_references_and_nonfinite_data_fail() {
        // simple: header (12), skeleton (1), part count (4), part (20),
        // IB count (4), first index count (4), indices (12), second IB
        // (10), VB count (4), first vertex count (4), first vertex (52).
        for offset in [
            0, 4, 8, 13, 17, 21, 25, 29, 33, 37, 41, 45, 57, 67, 71, 75, 119,
        ] {
            let mut data = simple();
            data[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(decode(&data).is_err(), "accepted corrupt field at {offset}");
        }
        let mut bad_name = simple();
        bad_name[4] = 1;
        bad_name.splice(8..8, 0xd800u16.to_le_bytes());
        assert!(
            decode(&bad_name)
                .unwrap_err()
                .to_string()
                .contains("UTF-16")
        );
    }

    #[test]
    fn truncated_streams_skins_and_extra_data_fail_closed() {
        let mut data = simple();
        for n in 0..data.len() {
            assert!(decode(&data[..n]).is_err(), "accepted prefix {n}");
        }
        data[12] = 1;
        assert!(decode(&data).unwrap_err().to_string().contains("skeleton"));
        data[12] = 0;
        let skin = data.len() - 44;
        data[skin] = 1;
        assert!(decode(&data).unwrap_err().to_string().contains("skinning"));
        data[skin] = 0;
        data.push(0);
        assert!(decode(&data).is_err());
    }

    #[test]
    fn repeated_buffer_work_is_bounded_even_for_small_draws() {
        let mut mesh = decode(&simple()).unwrap().remove(0);
        mesh.parts.push(mesh.parts[0].clone());
        let mut visits = 11;
        assert!(
            mesh.prepare(&mut visits)
                .unwrap_err()
                .to_string()
                .contains("index visit")
        );
        assert_eq!(visits, 5);
    }
}
