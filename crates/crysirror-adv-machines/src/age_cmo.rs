// SPDX-License-Identifier: MPL-2.0
//! AGE 4.82J gfx_mesh_load_cmo (4cdc80), cmo_collect_texture_names (50bbb0).
use super::*;
use std::collections::BTreeSet;

fn geometry(bytes: &[u8]) -> Result<(Mesh, BTreeSet<String>)> {
    let mut mesh = Mesh::default();
    let mut textures = BTreeSet::new();
    for src in crysirror_scene::cmo::decode(bytes)? {
        let base = mesh.materials.len();
        for m in src.materials {
            let id = mesh.materials.len();
            mesh.materials.push((
                Vec4::from_array(m.diffuse),
                Vec4::from_array(m.emissive).truncate(),
            ));
            // The factory preloads every slot. BasicEffect samples the diffuse map.
            for (slot, name) in m.textures.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
                let name = name.to_uppercase();
                if slot == 0 {
                    mesh.names.insert(id, name.clone());
                }
                textures.insert(name);
            }
        }
        let mut offsets = Vec::with_capacity(src.vertex_buffers.len());
        for buffer in src.vertex_buffers {
            offsets.push(mesh.local.len());
            ensure!(
                mesh.local.len() + buffer.len() <= MAX * 3,
                "AGE CMO vertex budget"
            );
            for v in buffer {
                mesh.local
                    .push((v.position.into(), v.normal.into(), v.uv.into()));
                mesh.colors.push(v.color);
            }
        }
        for part in src.parts {
            let first = mesh.triangles.len();
            let off = offsets[part.vertex_buffer];
            let indices = &src.index_buffers[part.index_buffer][part.indices];
            ensure!(first + indices.len() / 3 <= MAX, "AGE CMO face budget");
            for face in indices.chunks_exact(3) {
                mesh.triangles
                    .push([0, 1, 2].map(|k| off + usize::from(face[k])));
            }
            mesh.groups.push(Group {
                frame: 0,
                material: base + part.material,
                faces: first..mesh.triangles.len(),
            });
        }
    }
    ensure!(!mesh.triangles.is_empty(), "empty AGE CMO mesh");
    // Model::Draw iterates all opaque parts before the alpha pass.
    mesh.groups
        .sort_by_key(|g| mesh.materials[g.material].0.w < 1.);
    Ok((mesh, textures))
}

// Asset lookup starts in the base catalog, including for a model from an
// append. No material names become filesystem paths.
fn lookup(cat: &Catalog, mut names: BTreeSet<String>) -> Result<BTreeMap<String, u32>> {
    let mut found = BTreeMap::new();
    for (prefix, table) in
        std::iter::once((0, cat)).chain(cat.appends.iter().map(|(&n, a)| (n << 24, a)))
    {
        for index in 0..table.count {
            if names.is_empty() {
                return Ok(found);
            }
            let id = prefix | index;
            if id != 0 {
                let name = table.member_name(index)?.to_uppercase();
                if names.remove(&name) {
                    found.insert(name, id);
                }
            }
        }
    }
    ensure!(names.is_empty(), "missing AGE CMO textures {names:?}");
    Ok(found)
}

pub(super) fn load(cat: &Catalog, fs: &dyn ClientStorage, file: u32) -> Result<Mesh> {
    let name = cat.member_name(file)?;
    ensure!(
        name.to_ascii_uppercase().ends_with(".CMO"),
        "expected AGE .CMO mesh, got {name}"
    );
    let (mut mesh, names) = geometry(&cat.read_member(fs, file)?)?;
    let found = lookup(cat, names)?;
    let mut bytes = 0;
    for (name, &id) in &found {
        let data = cat.read_member(fs, id)?;
        if name.ends_with(".DDS") {
            ensure!(data.starts_with(b"DDS "), "invalid AGE DDS texture {name}");
        }
        let image = crysirror_image::decode_standard(&data)
            .with_context(|| format!("AGE CMO texture {name}"))?;
        image.validate()?;
        bytes += image.rgba.len();
        ensure!(bytes <= 128 << 20, "AGE mesh texture budget");
        mesh.images.insert(
            id,
            crate::agf::Bitmap {
                size: [image.width, image.height],
                rgba: image.rgba.into(),
            },
        );
    }
    for (&slot, name) in &mesh.names {
        mesh.texture_ids.insert(slot, found[name]);
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(names: &[&str]) -> Catalog {
        let mut bytes = vec![0; names.len() * 80];
        for (name, block) in names.iter().zip(bytes.chunks_exact_mut(80)) {
            block[..name.len()].copy_from_slice(name.as_bytes());
        }
        Catalog {
            bytes,
            count: names.len() as u32,
            records: 0,
            archives: 0,
            save_header: b"S4IC482 ".to_vec(),
            appends: Default::default(),
            opened: Default::default(),
        }
    }

    #[test]
    fn textures_use_base_then_append_and_never_accept_zero() -> Result<()> {
        let mut root = catalog(&["zero.dds", "Base.dds"]);
        root.appends.insert(2, catalog(&["base.dds", "Glow.DdS"]));
        root.appends.insert(7, catalog(&["Glow.dds"]));
        let names = BTreeSet::from(["BASE.DDS".into(), "GLOW.DDS".into()]);
        let ids = lookup(&root, names)?;
        assert_eq!(ids["BASE.DDS"], 1);
        assert_eq!(ids["GLOW.DDS"], 0x02000001);
        assert!(lookup(&root, BTreeSet::from(["ZERO.DDS".into()])).is_err());
        Ok(())
    }
}
