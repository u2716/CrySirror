// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    managed::{Fields, Value as Field},
    native::{bind, gfx::Pixels, session, world::Asset},
};
use crysirror_core::{
    Error, Result as HostResult,
    image_processing::{ImageResource, RgbaImage},
    path::{Mount, VfsPath},
    service::{FileSystem, HostServices},
    state::{ClientId, Command},
};
use std::{collections::HashMap, sync::Arc};

#[test]
fn ui_upload_deduplicates_bytes_and_retires_only_cold_leases() {
    let mut g = Gfx::default();
    let bytes: Arc<[u8]> = vec![33; 1 << 20].into();
    let weak = Arc::downgrade(&bytes);
    g.uploads.insert(3, (0, "a.png".into()));
    g.ui_uploads.insert(3, Lease { frame: 5, object_revision: 6, rgba: weak.clone() });
    let mut p = Pixels { width: 512, height: 512, revision: 7, rgba: vec![33; 1 << 20].into() };
    Arc::make_mut(&mut p.rgba)[1001] = 0;
    g.share_image(&mut p);
    assert!(!Arc::ptr_eq(&p.rgba, &bytes));
    Arc::make_mut(&mut p.rgba)[1001] = 33;
    g.share_image(&mut p);
    assert!(Arc::ptr_eq(&p.rgba, &bytes));
    assert_eq!(p.revision, 7);
    g.textures.insert(4, p);
    g.uploads.insert(4, (7, "b.png".into()));
    expire(&mut g, 4 + IDLE_FRAMES);
    assert!(g.retired_uploads.is_empty());
    expire(&mut g, 5 + IDLE_FRAMES);
    assert!(g.retired_uploads.contains("a.png"));
    assert!(!g.uploads.contains_key(&3) && g.ui_uploads.is_empty());
    assert_eq!(g.uploads[&4].0, 7);
    drop(bytes);
    assert_eq!(weak.strong_count(), 1);
    g.forget_asset(4, material::CLASS_TEXTURE_2D);
    assert!(weak.upgrade().is_none());
}

#[test]
fn ui_upload_excludes_surfaces_with_staged_or_published_writes() {
    let mut g = Gfx::default();
    assert!(standalone(&g, 1));
    g.texture_edits.insert(1, Pixels {
        width: 1, height: 1, rgba: vec![0; 4].into(), revision: 0,
    });
    assert!(!standalone(&g, 1));
    g.mip_chains.entry(2).or_default();
    assert!(!standalone(&g, 2));
    g.texture_updated(3);
    assert!(!standalone(&g, 3));
    // Resize can replace the surface without bumping updateCount.
    g.textures.insert(4, g.texture_edits[&1].clone());
    assert!(!standalone(&g, 4));
}

#[derive(Default)]
struct Host {
    live: HashMap<String, Arc<dyn ImageResource>>,
    uploads: u32,
}
impl FileSystem for Host {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> HostResult<Vec<u8>> {
        Err(Error::NotFound)
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> HostResult<()> {
        Err(Error::ReadOnly)
    }
}
impl HostServices for Host {
    fn now_ms(&self) -> u64 { 0 }
    fn submit(&mut self, _: ClientId, _: &[Command]) -> HostResult<()> { unreachable!() }
    fn upload_rgba_lease(
        &mut self, client: ClientId, id: u32, w: u32, h: u32, pixels: Arc<[u8]>,
    ) -> HostResult<VfsPath> {
        self.uploads += 1;
        let path = format!("ui/{id}-{}.png", self.uploads);
        self.live.insert(path.clone(), Arc::new(RgbaImage::new(client, [w, h], pixels)?));
        VfsPath::new(Mount::Asset, &path)
    }
    fn published_image_resource(
        &mut self, _: ClientId, path: &str,
    ) -> HostResult<Option<Arc<dyn ImageResource>>> {
        Ok(self.live.get(path).cloned())
    }
    fn release_image_resource(&mut self, _: ClientId, path: &str) -> HostResult<()> {
        self.live.remove(path).ok_or(Error::NotFound)?;
        Ok(())
    }
}

#[test]
#[ignore = "Unity CoreModule via UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION"]
fn installed_ui_upload_redecodes_import_and_preserves_frozen_frame() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = crysirror_dotnet::clr::Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, "UnityEngine.Texture2D")?;
    let object = vm.new_object(&ty)?;
    let mut bytes = vec![0; 512 * 512 * 4];
    bytes[..4].copy_from_slice(&[21, 32, 43, 54]);
    bytes[511 * 512 * 4..][..4].copy_from_slice(&[99, 22, 55, 66]);
    let id = material::new_asset(&e, &mut vm, object, 28, "fixture", Fields(vec![
        ("m_Width".into(), Field::Int(512)), ("m_Height".into(), Field::Int(512)),
        ("m_TextureFormat".into(), Field::Int(4)), ("m_MipCount".into(), Field::Int(1)),
        ("image data".into(), Field::Bytes(bytes)),
    ]))?;
    let set = |name: &str, value: Field| {
        bind::props::update_fields(&e, id, |f| bind::props::set_field(f, name, value))
    };
    assert!(matches!(lookup(&e, id, 0)?, Lookup::Ordinary));
    {
        let mut w = e.world()?;
        let Kind::Asset(Asset { source, .. }) = &mut w.obj_mut(id)?.kind else { unreachable!() };
        *source = Some(assets::Source { file: 0, path_id: 100 });
    }
    assert!(matches!(lookup(&e, id, 0)?, Lookup::Ordinary));
    set("m_IsReadable", Field::Bool(false))?;
    let mut host = Host::default();
    let client = ClientId(1);
    let draw = |h: &mut Host, frame| session::upload_path(&e, h, client, id, Some(frame));
    let next_revision = e.gfx()?.next_revision;
    let first = draw(&mut host, 1)?.unwrap();
    let frozen = host.live[&first].clone();
    assert_eq!(&frozen.rgba()[..4], &[99, 22, 55, 66]);
    assert_eq!(draw(&mut host, 10)?.unwrap(), first);
    assert_eq!(host.uploads, 1);
    assert!(!e.gfx()?.textures.contains_key(&id));
    assert!(material::cpu_pixels(&e, id).is_err());
    expire(&mut *e.gfx()?, 1 + IDLE_FRAMES);
    session::release_uploads(&e, &mut host, client)?;
    assert!(host.live.contains_key(&first));
    expire(&mut *e.gfx()?, 10 + IDLE_FRAMES);
    session::release_uploads(&e, &mut host, client)?;
    assert!(host.live.is_empty());
    let restored = draw(&mut host, 11 + IDLE_FRAMES)?.unwrap();
    assert_eq!(host.uploads, 2);
    assert_eq!(e.gfx()?.next_revision, next_revision);
    assert_eq!(host.live[&restored].rgba(), frozen.rgba());
    assert!(!Arc::ptr_eq(&host.live[&restored].rgba(), &frozen.rgba()));
    // Public CPU access now requires the regular surface. A later write
    // must publish the new revision without modifying the old lease.
    set("m_IsReadable", Field::Bool(true))?;
    let ordinary = draw(&mut host, 12 + IDLE_FRAMES)?.unwrap();
    let mut p = material::cpu_pixels(&e, id)?;
    assert_eq!(p.rgba, frozen.rgba());
    assert!(!e.gfx()?.ui_uploads.contains_key(&id));
    Arc::make_mut(&mut p.rgba)[0] = 77;
    {
        let mut g = e.gfx()?;
        p.revision = g.revision();
        g.textures.insert(id, p);
        g.texture_updated(id);
    }
    let changed = draw(&mut host, 13 + IDLE_FRAMES)?.unwrap();
    assert_ne!(changed, ordinary);
    assert_eq!(host.live[&changed].rgba()[0], 77);
    assert_eq!(frozen.rgba()[0], 99);
    Ok(())
}
