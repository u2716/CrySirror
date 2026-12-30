// SPDX-License-Identifier: MPL-2.0
//! One UnityFS volume can contain several serialized files and stream nodes.
//! Keep only one volume and serialized file live, including during export.
use super::discovery::{Provider, Reader};

use super::*;
use crysirror_unity::{SerializedFile, bundle::Bundle, class_id, unity6};
use std::sync::Mutex;

pub(super) fn candidate(path: &str, name: &str, ext: &str) -> bool {
    matches!(
        ext,
        "unity3d" | "unty3d" | "bundle" | "assets" | "assetbundle"
    ) || name == "globalgamemanagers"
        || name
            .strip_prefix("level")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        || (ext.is_empty()
            && (path.starts_with("abdata/")
                || path.starts_with("lib/")
                || path.contains("streamingassets/")))
}

struct Volume {
    path: String,
    file: Reader,
    bundle: Option<Bundle>,
    serialized: Option<(String, SerializedFile)>,
}
impl Volume {
    fn load(path: &str, file: Reader) -> Result<Option<Self>> {
        let mut first = [0; 8];
        if file.len()? < 8 {
            return Ok(None);
        }
        crysirror_resource::read_exact_at(file.as_ref(), 0, &mut first)?;
        let bundle = if &first == b"UnityFS\0" {
            Some(Bundle::open(file.clone())?)
        } else if extension(path).is_empty()
            && !path.ends_with("globalgamemanagers")
            && !path.rsplit('/').next().unwrap_or("").starts_with("level")
        {
            return Ok(None);
        } else {
            None
        };
        Ok(Some(Self {
            path: path.into(),
            file,
            bundle,
            serialized: None,
        }))
    }
    fn reader(&self, node: &str) -> Result<Reader> {
        if let Some(b) = &self.bundle {
            return Ok(b.reader(b.node(node).context("missing UnityFS node")?));
        }
        ensure!(node.is_empty(), "unexpected stream node");
        Ok(self.file.clone())
    }
    fn objects(&mut self, node: &str) -> Result<&SerializedFile> {
        if self.serialized.as_ref().is_none_or(|(n, _)| n != node) {
            self.serialized = Some((node.to_owned(), SerializedFile::open(self.reader(node)?)?));
        }
        Ok(&self.serialized.as_ref().unwrap().1)
    }
}

#[derive(Default, Clone)]
pub(super) struct Cache(Arc<Mutex<Option<Volume>>>);
impl Cache {
    fn with<T>(
        &self,
        root: &Arc<dyn ClientStorage>,
        path: &str,
        f: impl FnOnce(&mut Volume) -> Result<T>,
    ) -> Result<T> {
        let mut v = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Unity volume lock"))?;
        if v.as_ref().is_none_or(|v| v.path != path) {
            let reader = root.open_read(&VfsPath::new(Mount::Asset, path)?)?;
            *v = Volume::load(path, reader)?;
        }
        f(v.as_mut().context("Unity volume unavailable")?)
    }
    pub(super) fn clear(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }
    pub(super) fn texture(
        &self,
        root: &Arc<dyn ClientStorage>,
        path: &str,
        member: &str,
    ) -> Result<crysirror_image::ImageSurface> {
        let (node, object) = member.rsplit_once('/').unwrap_or(("", member));
        let id = object
            .strip_suffix(".texture2d")
            .context("invalid Texture2D name")?
            .parse()?;
        self.with(root, path, |vol| {
            let file = vol.objects(node)?;
            let info = file.object(id).context("missing Texture2D")?;
            ensure!(info.class_id == class_id::TEXTURE_2D, "expected Texture2D");
            let tree = file.tree(info).map(|_| file.decode(info)).transpose()?;
            let bytes = if tree.is_none() {
                Some(file.bytes(info)?)
            } else {
                None
            };
            let stream = |name: &str| -> Option<Reader> {
                let leaf = unity6::stream_node(name);
                if let Some(b) = &vol.bundle {
                    return Some(b.reader(b.node(leaf)?));
                }
                if !leaf.to_ascii_lowercase().ends_with(".ress") {
                    return None;
                }
                let source = path
                    .rsplit_once('/')
                    .map_or_else(|| leaf.to_string(), |(d, _)| format!("{d}/{leaf}"));
                root.open_read(&VfsPath::new(Mount::Asset, &source).ok()?)
                    .ok()
            };
            if let Some(fields) = tree {
                return unity6::texture_2d(&fields, &stream);
            }
            let bytes = bytes.context("missing texture data")?;
            crysirror_unity::texture::decode_56(&bytes, |name| {
                stream(name).context("texture stream missing")
            })
            .or_else(|_| {
                crysirror_unity::texture::decode(&crysirror_unity::classes::Texture2D::read(
                    &bytes,
                )?)
            })
        })
    }
}

struct UnityProvider {
    root: Arc<dyn ClientStorage>,
    path: String,
    cache: Cache,
    cancel: Cancellation,
}

pub(super) fn provider(
    root: &Arc<dyn ClientStorage>,
    path: &str,
    cache: &Cache,
    cancel: &Cancellation,
) -> Provider {
    Arc::new(UnityProvider {
        root: root.clone(),
        path: path.into(),
        cache: cache.clone(),
        cancel: cancel.clone(),
    })
}

fn object_ext(class: i32) -> &'static str {
    match class {
        class_id::TEXTURE_2D => "texture2d",
        class_id::AUDIO_CLIP => "audioclip",
        class_id::TEXT_ASSET => "textasset",
        class_id::MESH => "mesh",
        class_id::SPRITE => "sprite",
        class_id::MATERIAL => "material",
        class_id::MONO_BEHAVIOUR => "monobehaviour",
        _ => "object",
    }
}

impl UnityProvider {
    fn listing(&self) -> Result<Vec<String>> {
        let file = self
            .root
            .open_read(&VfsPath::new(Mount::Asset, &self.path)?)?;
        let Some(mut volume) = Volume::load(&self.path, file)? else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::new();
        let mut bytes = 0usize;
        let nodes = volume
            .bundle
            .as_ref()
            .map(|b| {
                b.nodes
                    .iter()
                    .map(|n| (n.path.clone(), n.flags & 4 != 0))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec![(String::new(), true)]);
        for (node, serialized) in nodes {
            self.cancel.check()?;
            if !node.is_empty() {
                canonical(&node)?;
            }
            if !serialized {
                entries.push(node);
                continue;
            }
            let f = volume.objects(&node)?;
            let prefix = if node.is_empty() {
                String::new()
            } else {
                format!("{node}/")
            };
            for object in &f.objects {
                self.cancel.check()?;
                bytes = bytes.saturating_add(prefix.len() + 64);
                ensure!(
                    entries.len() < 1_000_000 && bytes <= 128 << 20,
                    "Unity volume listing limit"
                );
                entries.push(format!(
                    "{prefix}{}.{}",
                    object.path_id,
                    object_ext(object.class_id)
                ));
            }
        }
        entries.sort_unstable();
        ensure!(
            !entries.windows(2).any(|p| p[0] == p[1]),
            "duplicate Unity member"
        );
        Ok(entries)
    }
}

fn provider_error(e: anyhow::Error) -> crysirror_core::Error {
    crysirror_core::Error::Io(format!("{e:#}"))
}
impl VfsProvider for UnityProvider {
    fn kind(&self) -> &'static str {
        "unity-volume"
    }
    fn container_source(&self) -> Option<&str> {
        Some(&self.path)
    }
    fn list(&self) -> crysirror_core::Result<Vec<String>> {
        self.listing().map_err(provider_error)
    }
    fn read(&self, path: &str) -> crysirror_core::Result<Vec<u8>> {
        crysirror_resource::read_all(self.open(path)?.as_ref(), MAX_DECODED_BYTES as u64)
            .map_err(provider_error)
    }
    fn open(&self, path: &str) -> crysirror_core::Result<Reader> {
        self.cache
            .with(&self.root, &self.path, |v| {
                if let Some(b) = &v.bundle
                    && let Some(n) = b.node(path)
                    && n.flags & 4 == 0
                {
                    return Ok(b.reader(n));
                }
                let (node, object) = path.rsplit_once('/').unwrap_or(("", path));
                let (id, ext) = object
                    .rsplit_once('.')
                    .context("invalid Unity object path")?;
                let info = *v
                    .objects(node)?
                    .object(id.parse()?)
                    .context("missing Unity object")?;
                ensure!(
                    object_ext(info.class_id) == ext,
                    "changed Unity object type"
                );
                crysirror_resource::subrange(v.reader(node)?, info.offset, info.size.into())
            })
            .map_err(provider_error)
    }
}
