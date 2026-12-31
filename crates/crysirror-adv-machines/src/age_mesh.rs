// SPDX-License-Identifier: MPL-2.0
//! DirectX meshes. A corner's position and normal have separate indices.
use super::*;
use crysirror_scene::milkshape::{DirectXToken as Token, with_directx_tokens};
use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use std::borrow::Cow;

#[path = "age_cmo.rs"]
mod cmo;

#[path = "age_model_anim.rs"]
mod anim;

#[derive(Clone)]
pub(super) struct Group {
    pub(super) frame: usize,
    pub(super) material: usize,
    pub(super) faces: std::ops::Range<usize>,
}
#[derive(Default)]
pub(crate) struct Mesh {
    pub(super) local: Vec<(Vec3, Vec3, Vec2)>,
    pub(super) groups: Vec<Group>,
    pub(super) colors: Vec<[u8; 4]>,
    pub(super) animation: anim::Animation,
    pub(super) names: BTreeMap<usize, String>,
    pub(super) texture_ids: BTreeMap<usize, u32>,
    pub(super) images: BTreeMap<u32, crate::agf::Bitmap>,
    pub(super) vertices: Vec<(Vec3, Vec3, usize)>,
    pub(super) triangles: Vec<[usize; 3]>,
    pub(super) materials: Vec<(Vec4, Vec3)>,
}
const MAX: usize = 262144;
struct Material {
    colors: (Vec4, Vec3),
    texture: Option<String>,
}

#[derive(Default)]
struct Tokens<'a> {
    input: &'a [Token<'a>],
    named: BTreeMap<String, Arc<Material>>,
    slots: Vec<MaterialSlot>,
}
enum MaterialSlot {
    Inline(Arc<Material>),
    Reference(String),
}
impl<'a> Tokens<'a> {
    fn raw(&mut self) -> Result<Token<'a>> {
        let (&value, tail) = self
            .input
            .split_first()
            .context("unexpected end of X data")?;
        self.input = tail;
        Ok(value)
    }
    fn take(&mut self) -> Result<Cow<'a, str>> {
        match self.raw()? {
            Token::Open => Ok("{".into()),
            Token::Close => Ok("}".into()),
            Token::Word(word) => {
                ensure!(word.len() <= 65536, "oversized X identifier");
                encoding_rs::SHIFT_JIS
                    .decode_without_bom_handling_and_without_replacement(word)
                    .context("invalid CP932 X identifier")
            }
            _ => bail!("expected X identifier"),
        }
    }
    fn number(&mut self) -> Result<f64> {
        let value = match self.raw()? {
            Token::Number(n) => n,
            Token::Word(word) if word.len() <= 64 => std::str::from_utf8(word)?.parse::<f64>()?,
            _ => bail!("expected X number"),
        };
        ensure!(value.is_finite(), "nonfinite mesh value");
        Ok(value)
    }
    fn num<T: TryFrom<u32>>(&mut self) -> Result<T> {
        let n = self.number()?;
        ensure!(
            (0.0..=u32::MAX as f64).contains(&n) && n.fract() == 0.,
            "invalid X integer"
        );
        T::try_from(n as u32).ok().context("invalid X integer size")
    }
    fn scalar(&mut self) -> Result<f32> {
        let v = self.number()? as f32;
        ensure!(v.is_finite(), "nonfinite mesh value");
        Ok(v)
    }
    fn vector(&mut self) -> Result<Vec3> {
        Ok(Vec3::new(self.scalar()?, self.scalar()?, self.scalar()?))
    }
    fn size(&mut self) -> Result<usize> {
        let n = self.num()?;
        ensure!(n <= MAX, "X array limit");
        Ok(n)
    }
    fn vecs(&mut self) -> Result<Vec<Vec3>> {
        (0..self.size()?).map(|_| self.vector()).collect()
    }
    fn faces(&mut self, len: usize) -> Result<Vec<Vec<usize>>> {
        let mut budget = MAX * 3;
        (0..self.size()?)
            .map(|_| {
                let n = self.size()?;
                ensure!(n >= 3 && n <= budget, "invalid face size");
                budget -= n;
                (0..n)
                    .map(|_| {
                        let i = self.num()?;
                        ensure!(i < len, "invalid corner index");
                        Ok(i)
                    })
                    .collect()
            })
            .collect()
    }
    fn open(&mut self) -> Result<()> {
        if self.take()? != "{" {
            ensure!(self.take()? == "{", "expected X block");
        }
        Ok(())
    }
    fn end(&mut self) -> Result<()> {
        let mut depth = 1;
        while depth > 0 {
            match self.raw()? {
                Token::Open => depth += 1,
                Token::Close => depth -= 1,
                _ => (),
            }
        }
        Ok(())
    }
    fn frame(&mut self, m: &mut Mesh, mut world: Mat4, depth: usize, frame: usize) -> Result<()> {
        ensure!(depth < 64, "X frame nesting limit");
        while !self.input.is_empty() {
            match self.take()?.as_ref() {
                "}" if depth > 0 => return Ok(()),
                "Frame" => {
                    let name = self.take()?;
                    let name = if name == "{" {
                        Cow::Borrowed("")
                    } else {
                        ensure!(self.take()? == "{", "expected X frame");
                        name
                    };
                    let child = m.animation.frame(frame, &name)?;
                    self.frame(m, world, depth + 1, child)?;
                }
                "FrameTransformMatrix" => {
                    self.open()?;
                    let mut a = [0.; 16];
                    for v in &mut a {
                        *v = self.scalar()?;
                    }
                    let transform = Mat4::from_cols_array(&a);
                    m.animation.matrix(frame, transform);
                    world *= transform;
                    self.end()?;
                }
                "Material" => {
                    self.material()?;
                }
                "Mesh" => {
                    self.open()?;
                    let first = m.groups.len();
                    self.geometry(m, world, frame)?;
                    m.animation.container(frame, first..m.groups.len());
                }
                "AnimTicksPerSecond" => {
                    self.open()?;
                    m.animation.rate(self.num()?)?;
                    self.end()?;
                }
                "AnimationSet" => m.animation.set(self)?,

                _ => {
                    while self.raw()? != Token::Open {}
                    self.end()?;
                }
            }
        }
        ensure!(depth == 0, "unterminated frame");
        Ok(())
    }
    fn material(&mut self) -> Result<Arc<Material>> {
        let name = self.take()?;
        if name != "{" {
            ensure!(self.raw()? == Token::Open, "expected X material block");
        }
        let diffuse = self.vector()?.extend(self.scalar()?);
        let _power = self.scalar()?;
        let _spec = self.vector()?;
        let emissive = self.vector()?;
        let mut texture = None;
        loop {
            match self.take()?.as_ref() {
                "}" => break,
                "TextureFilename" | "TextureFileName" => {
                    self.open()?;
                    let path = self.take()?;
                    ensure!(
                        !path.is_empty() && path.len() <= 1024,
                        "invalid X texture filename"
                    );
                    texture = Some(path.into_owned());
                    self.end()?;
                }
                _ => {
                    self.open()?;
                    self.end()?;
                }
            }
        }
        let material = Arc::new(Material {
            colors: (diffuse, emissive),
            texture,
        });
        if name != "{" {
            ensure!(self.named.len() < MAX, "X material dictionary limit");
            self.named.insert(name.into_owned(), material.clone());
        }
        Ok(material)
    }

    // X permits references to named materials. Bind after reading the
    // whole file so forward declarations work and unresolved names fail.
    fn resolve(self, mesh: &mut Mesh) -> Result<()> {
        for (i, slot) in self.slots.into_iter().enumerate() {
            let value = match slot {
                MaterialSlot::Inline(value) => value,
                MaterialSlot::Reference(name) => self
                    .named
                    .get(&name)
                    .with_context(|| format!("unknown X material {name}"))?
                    .clone(),
            };
            mesh.materials.push(value.colors);
            if let Some(path) = &value.texture {
                mesh.names.insert(i, path.clone());
            }
        }
        Ok(())
    }
    fn geometry(&mut self, m: &mut Mesh, world: Mat4, frame: usize) -> Result<()> {
        let pos = self.vecs()?;
        let faces = self.faces(pos.len())?;
        let mut norm = Vec::new();
        let mut uv = Vec::new();
        let mut corners = Vec::new();
        let mut slots = Vec::new();
        let base = self.slots.len();
        loop {
            let k = self.take()?;
            if k == "}" {
                break;
            }
            self.open()?;
            match k.as_ref() {
                "MeshTextureCoords" => {
                    ensure!(
                        self.size()? == pos.len(),
                        "X texture coordinate count mismatch"
                    );
                    for _ in &pos {
                        uv.push(Vec2::new(self.scalar()?, self.scalar()?));
                    }
                }
                "SkinWeights" => bail!("AGE skinned X meshes not supported"),
                "MeshNormals" => {
                    norm = self.vecs()?;
                    corners = self.faces(norm.len())?;
                }
                "MeshMaterialList" => {
                    let count = self.size()?;
                    ensure!(count + base <= MAX, "X material limit");
                    let n = self.size()?;
                    ensure!(
                        count > 0 && (n == faces.len() || n <= 1),
                        "X material count mismatch"
                    );
                    for _ in 0..n {
                        let idx: usize = self.num()?;
                        ensure!(idx < count, "unknown X material");
                        slots.push(base + idx);
                    }
                    // As in the shared X reader, zero or one material
                    // indices may cover an entire multi-face mesh.
                    let last = slots.last().copied().unwrap_or(base);
                    slots.resize(faces.len(), last);
                    for _ in 0..count {
                        let slot = match self.take()?.as_ref() {
                            "Material" => MaterialSlot::Inline(self.material()?),
                            "{" => {
                                let name = self.take()?.into_owned();
                                ensure!(
                                    self.raw()? == Token::Close,
                                    "invalid X material reference"
                                );
                                MaterialSlot::Reference(name)
                            }
                            _ => bail!("expected X material"),
                        };
                        self.slots.push(slot);
                    }
                }
                _ => (),
            }
            self.end()?;
        }
        if norm.is_empty() && corners.is_empty() {
            // D3DX's generated normals weight the adjacent triangles by area.
            norm.resize(pos.len(), Vec3::ZERO);
            for face in &faces {
                for j in 2..face.len() {
                    let [a, b, c] = [face[0], face[j - 1], face[j]];
                    let normal = (pos[b] - pos[a]).cross(pos[c] - pos[a]);
                    for i in [a, b, c] {
                        norm[i] += normal;
                    }
                }
            }
            for n in &mut norm {
                *n = n.normalize_or_zero();
            }
            corners = faces.clone();
        }
        ensure!(
            faces.len() == corners.len() && faces.len() == slots.len(),
            "missing mesh normals or materials"
        );
        let normals = Mat3::from_mat4(world).inverse().transpose();
        let mut ids = BTreeMap::new();
        let mut grouped: Vec<_> = faces.iter().zip(corners).zip(slots).collect();
        grouped.sort_by_key(|(_, mat)| *mat);
        let mut last = None;
        for ((f, c), mat) in grouped {
            if last != Some(mat) {
                m.groups.push(Group {
                    frame,
                    material: mat,
                    faces: m.triangles.len()..m.triangles.len(),
                });
                last = Some(mat);
            }
            ensure!(
                f.len() == c.len() && m.triangles.len() + f.len() - 2 <= MAX,
                "invalid normal face or mesh too large"
            );
            let mut polygon = Vec::with_capacity(f.len());
            for (&i, j) in f.iter().zip(c) {
                let idx = if let Some(&idx) = ids.get(&(i, j, mat)) {
                    idx
                } else {
                    let p = world.transform_point3(pos[i]);
                    let n = (normals * norm[j]).normalize_or_zero();
                    ensure!(p.is_finite() && n.is_finite(), "invalid X transform");
                    let idx = m.vertices.len();
                    m.local
                        .push((pos[i], norm[j], uv.get(i).copied().unwrap_or(Vec2::ZERO)));
                    m.vertices.push((p, n, mat));
                    ids.insert((i, j, mat), idx);
                    idx
                };
                polygon.push(idx);
            }
            for i in 2..polygon.len() {
                m.triangles.push([polygon[0], polygon[i - 1], polygon[i]]);
            }
            m.groups.last_mut().unwrap().faces.end = m.triangles.len();
        }
        Ok(())
    }
}
impl Mesh {
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        ensure!(data.len() <= 16 * 1024 * 1024, "X byte budget");
        with_directx_tokens(data, 4_000_000, |items| {
            let mut m = Self::default();
            let mut tokens = Tokens {
                input: items,
                ..Default::default()
            };
            tokens.frame(&mut m, Mat4::IDENTITY, 0, 0)?;
            tokens.resolve(&mut m)?;
            m.animation.finish(&mut m.groups)?;
            ensure!(!m.triangles.is_empty(), "empty X mesh");
            Ok(m)
        })
    }
}

impl Mesh {
    // SYS4443 mesh_texture_load_agf: a material's .BMP refers to the
    // catalog's .AGF. Never resolve X strings as host filesystem paths.
    pub(crate) fn load(cat: &Catalog, fs: &dyn ClientStorage, file: u32) -> Result<Self> {
        if matches!(cat.save_header.get(..7), Some(b"S4IC482" | b"S4IC485")) {
            return cmo::load(cat, fs, file);
        }
        let mut m = Self::parse(&cat.read_member(fs, file)?)?;
        if m.names.is_empty() {
            return Ok(m);
        }
        let prefix = file & 0xff00_0000;
        let mut names = BTreeMap::new();
        for (&mat, name) in &m.names {
            let leaf = name.rsplit(['/', '\\']).next().unwrap_or_default();
            let (stem, ext) = leaf
                .rsplit_once('.')
                .context("X material texture extension")?;
            ensure!(
                ext.eq_ignore_ascii_case("BMP") || ext.eq_ignore_ascii_case("AGF"),
                "unsupported AGE material texture {name}"
            );
            names
                .entry(format!("{}.AGF", stem.to_ascii_uppercase()))
                .or_insert_with(Vec::new)
                .push(mat);
        }
        let mut bytes = 0usize;
        for key in [Some(prefix), (prefix != 0).then_some(0)]
            .into_iter()
            .flatten()
        {
            let records = if key == 0 {
                cat
            } else {
                cat.appends
                    .get(&(key >> 24))
                    .context("missing mesh append")?
            };
            for id in 0..records.count {
                if names.is_empty() {
                    return Ok(m);
                }
                let name = records.member_name(id)?.to_ascii_uppercase();
                let Some(indices) = names.remove(&name) else {
                    continue;
                };
                let id = key | id;
                let mut bitmap = crate::agf::decode(&cat.read_member(fs, id)?)?;
                bytes += bitmap.rgba.len();
                ensure!(bytes <= 128 << 20, "AGE mesh texture budget");
                for pixel in Arc::make_mut(&mut bitmap.rgba).chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
                for index in indices {
                    m.texture_ids.insert(index, id);
                }
                m.images.insert(id, bitmap);
            }
        }
        ensure!(
            names.is_empty(),
            "missing AGE model textures {:?}",
            names.keys()
        );
        Ok(m)
    }
}
