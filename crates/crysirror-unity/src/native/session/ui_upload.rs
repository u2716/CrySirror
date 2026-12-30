// SPDX-License-Identifier: MPL-2.0
//! A canvas can use an immutable imported texture directly from the host
//! image lease. Never evict an existing CPU surface or assign a synthetic
//! texture revision to the unmodified serialized source.
use crate::native::{Engine, R, assets, bind::material, gfx::Gfx, world::Kind};
use std::sync::Weak;

pub(in crate::native) struct Lease {
    pub frame: i32,
    pub object_revision: u64,
    pub rgba: Weak<[u8]>,
}

pub(super) enum Lookup {
    Ordinary,
    Decode(u64),
    Hit(String),
}

fn standalone(g: &Gfx, id: i32) -> bool {
    !g.textures.contains_key(&id)
        && !g.texture_updates.contains_key(&id)
        && !g.texture_edits.contains_key(&id)
        && !g.mip_chains.contains_key(&id)
        && !g.alpha_pages.contains_key(&id)
        && g.pages.standalone(id)
}

pub(super) fn lookup(e: &Engine, id: i32, frame: i32) -> R<Lookup> {
    if !standalone(&*e.gfx()?, id) {
        return Ok(Lookup::Ordinary);
    }
    let (revision, source, stream) = {
        let world = e.world()?;
        let obj = world.obj(id)?;
        if obj.class != material::CLASS_TEXTURE_2D {
            return Ok(Lookup::Ordinary);
        }
        let Kind::Asset(asset) = &obj.kind else { return Ok(Lookup::Ordinary) };
        let (Some(source), Some(f)) = (asset.source, &asset.fields) else {
            return Ok(Lookup::Ordinary);
        };
        let (Some(w), Some(h)) = (f.int("m_Width"), f.int("m_Height")) else {
            return Ok(Lookup::Ordinary);
        };
        // The alpha page packer handles Alpha8. Limit admission to the
        // large, single-image RGB(A) and DXT sources decoded by model_pixels.
        if f.bool("m_IsReadable") != Some(false)
            || !matches!(f.int("m_TextureFormat"), Some(3 | 4 | 10 | 12))
            || f.int("m_ImageCount").unwrap_or(1) != 1
            || f.int("m_TextureDimension").unwrap_or(2) != 2
            || !(1..=16384).contains(&w) || !(1..=16384).contains(&h)
            || w * h < 512 * 512 || e.unity_version.starts_with("1.")
        {
            return Ok(Lookup::Ordinary);
        }
        let stream = match f.fields("m_StreamData").filter(|s| s.int("size").unwrap_or(0) != 0) {
            Some(s) => {
                let Some(path) = s.string("path").filter(|p| !p.is_empty()) else {
                    return Ok(Lookup::Ordinary);
                };
                Some(path.to_owned())
            }
            None if matches!(f.get("image data"), Some(crate::managed::Value::Bytes(bytes)) if !bytes.is_empty()) => None,
            None => return Ok(Lookup::Ordinary),
        };
        (obj.rev, source, stream)
    };
    {
        let mut g = e.gfx()?;
        if let Some(lease) = g.ui_uploads.get_mut(&id)
            && lease.object_revision == revision
        {
            lease.frame = frame;
            if let Some((0, path)) = g.uploads.get(&id) {
                return Ok(Lookup::Hit(path.clone()));
            }
        }
    }
    // A coincidentally matching name in a different bundle does not make
    // the asset recoverable. TextureLevel validates the actual byte range
    // and decode before a lease is registered.
    if let Some(path) = stream {
        let name = assets::key(&path);
        let short = name.rsplit('/').next().unwrap_or(&name);
        if !e.files()?.files.get(source.file).is_some_and(|f| {
            f.streams.contains_key(&name) || f.streams.contains_key(short)
        }) {
            return Ok(Lookup::Ordinary);
        }
    }
    Ok(Lookup::Decode(revision))
}

const IDLE_FRAMES: i32 = 180;

/// Retire at most one cold upload per frame. The host checks retained
/// layers, pins and frozen frames before releasing the immutable surface.
pub(super) fn expire(g: &mut Gfx, frame: i32) {
    let cold = g.ui_uploads.iter()
        .filter(|(_, lease)| frame.saturating_sub(lease.frame) >= IDLE_FRAMES)
        .map(|(&id, lease)| (lease.frame, id))
        .min();
    if let Some((_, id)) = cold {
        g.ui_uploads.remove(&id);
        if matches!(g.uploads.get(&id), Some((0, _)))
            && let Some((_, path)) = g.uploads.remove(&id)
            && !g.uploads.values().any(|(_, other)| *other == path)
        {
            g.retired_uploads.insert(path);
        }
    }
}

#[cfg(test)]
mod tests;
