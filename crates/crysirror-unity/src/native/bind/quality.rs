// SPDX-License-Identifier: MPL-2.0
use super::{on, props};
use crate::{
    managed::{Fields, Value as Field},
    native::{
        R, Shared,
        assets::{Files, Source},
        host,
    },
};
use anyhow::{Context, Result};
use crysirror_dotnet::clr::{Runtime, Value};

pub(super) const OWNER: &str = "UnityEngine.QualitySettings";

pub(super) fn mipmap_key(fields: &Fields, property: &str) -> &'static str {
    if fields.get("globalTextureMipmapLimit").is_some()
        || (fields.get("textureQuality").is_none() && property == "globalTextureMipmapLimit")
    {
        "globalTextureMipmapLimit"
    } else {
        "textureQuality"
    }
}

#[derive(Default, Debug, Clone)]
pub(crate) struct Quality {
    source: Option<Source>,
    levels: Vec<Fields>,
    pub(super) active: Fields,
    current: usize,
    stripped_maximum_lod_level: Option<i32>,
    texture_mip_limit: Option<i32>,
    pub(crate) color_space: i32,
    queued_frames: i32,
}
impl Quality {
    pub(crate) fn from_player(files: &Files, file: usize) -> Result<Self> {
        let mut quality = Self {
            queued_frames: -1,
            ..Self::default()
        };
        let manager = |class| -> Result<Option<(Source, Fields)>> {
            let Some(o) = files.files[file]
                .file
                .objects
                .iter()
                .find(|o| o.class_id == class)
            else {
                return Ok(None);
            };
            let src = Source {
                file,
                path_id: o.path_id,
            };
            if files.tree(src).is_none() {
                return Ok(None);
            }
            Ok(Some((src, files.decode(src)?)))
        };
        if let Some((source, f)) = manager(47)? {
            quality.source = Some(source);
            quality.load_profiles(&f)?;
        }
        if let Some((_, f)) = manager(129)? {
            quality.color_space = f.int("m_ActiveColorSpace").unwrap_or(0) as i32;
        }
        Ok(quality)
    }
    pub(super) fn file(&self) -> Option<usize> {
        self.source.map(|src| src.file)
    }
    pub(super) fn load_profiles(&mut self, f: &Fields) -> Result<()> {
        // Stripping belongs to the player, outside the per-level array.
        let stripped = match f.get("m_StrippedMaximumLODLevel") {
            Some(Field::Int(n)) => Some(i32::try_from(*n)?),
            Some(_) => anyhow::bail!("invalid stripped maximum LOD level"),
            None => None,
        };
        let raw = f.array("m_QualitySettings").context("QualitySettings levels")?;
        let mut levels = Vec::with_capacity(raw.len());
        for level in raw {
            let Field::Struct(fields) = level else {
                anyhow::bail!("invalid quality level")
            };
            // The enum-based currentLevel, IncreaseLevel and DecreaseLevel
            // address array positions. Only the names API needs labels.
            if fields.get("name").is_some() {
                fields.string("name").context("invalid quality level name")?;
            }
            levels.push(fields.clone());
        }
        let current = usize::try_from(f.int("m_CurrentQuality").context("current quality level")?)?;
        anyhow::ensure!(current < levels.len(), "invalid current quality level {current}");
        self.stripped_maximum_lod_level = stripped;
        self.levels = levels;
        self.select(current)?;
        Ok(())
    }
    fn current_level(&self) -> R<i32> {
        self.levels.get(self.current)
            .and_then(|_| i32::try_from(self.current).ok())
            .ok_or_else(|| host("no active QualitySettings level"))
    }
    fn names(&self) -> R<Vec<String>> {
        // Compacting missing names changes the indices used by
        // GetRenderPipelineAssetAt and SetQualityLevel.
        self.levels.iter().enumerate().map(|(index, fields)| {
            fields.string("name").map(str::to_owned)
                .ok_or_else(|| host(format!("missing name at quality level {index}")))
        }).collect()
    }
    fn request_level(&mut self, index: i64) -> R<()> {
        let last = self.levels.len().checked_sub(1)
            .ok_or_else(|| host("no QualitySettings levels to select"))?;
        let next = index.clamp(0, last as i64) as usize;
        if next != self.current {
            self.select(next)?;
        }
        Ok(())
    }
    fn select(&mut self, index: usize) -> R<()> {
        let selected = self
            .levels
            .get(index)
            .ok_or_else(|| host(format!("quality level {index} is out of range")))?;
        self.active = selected.clone();
        self.current = index;
        self.texture_mip_limit = None;
        Ok(())
    }
    fn active_mip_limit(&self) -> R<i32> {
        if let Some(limit) = self.texture_mip_limit {
            return Ok(limit);
        }
        let key = mipmap_key(&self.active, "masterTextureLimit");
        self.active.int(key).and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| host("missing texture limit in active quality settings"))
    }
    pub(crate) fn skin_weights(&self) -> Option<i64> {
        ["skinWeights", "blendWeights", "m_SkinWeights", "m_skinWeights"]
            .iter()
            .find_map(|key| self.active.int(key))
    }

    /// `QualitySettings.shadows` of the active level (0 disables shadows).
    pub(crate) fn shadows(&self) -> i64 {
        self.active.int("shadows").unwrap_or(2)
    }
    fn pipeline_at(&self, index: i32) -> R<Option<crate::PPtr>> {
        // Index the original slots, including those without an override.
        // GetRenderPipelineAssetAt validates against names.Length in IL.
        let (i, level) = usize::try_from(index)
            .ok()
            .and_then(|i| self.levels.get(i).map(|level| (i, level)))
            .ok_or_else(|| crysirror_dotnet::clr::Error::Managed {
                type_name: "System.IndexOutOfRangeException".into(),
                message: format!("index is out of range [0..{}[", self.levels.len()),
                stack_trace: Vec::new(),
            })?;
        let fields = if i == self.current { &self.active } else { level };
        Ok(fields.pptr("customRenderPipeline"))
    }
    // The 2019 configured list is default first, then every quality
    // slot by index. Equal asset references are not deduplicated.
    pub(super) fn pipelines(&self) -> (Option<usize>, Vec<crate::PPtr>) {
        let mut all = Vec::new();
        if self.levels.is_empty() {
            all.extend(self.active.pptr("customRenderPipeline"));
        } else {
            for (i, level) in self.levels.iter().enumerate() {
                let f = if i == self.current { &self.active } else { level };
                all.extend(f.pptr("customRenderPipeline"));
            }
        }
        (self.file(), all)
    }
    pub(crate) fn real_time_probes(&self) -> bool {
        self.active.bool("realtimeReflectionProbes").unwrap_or(true)
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    // Texture exposes ActiveGlobalMipmapLimit. QualitySettings configures
    // GlobalTextureMipmapLimit and selecting a profile reapplies its limit.
    const TEXTURE: &str = "UnityEngine.Texture";
    on(vm, e, TEXTURE, &["get_masterTextureLimit", "get_globalMipmapLimit"], 0, true, |e, _, _| {
        Ok(Some(Value::I32(e.settings()?.quality.active_mip_limit()?)))
    });
    on(vm, e, TEXTURE, &["set_masterTextureLimit", "set_globalMipmapLimit"], 1, true, |e, _, a| {
        e.settings()?.quality.texture_mip_limit = Some(a[0].as_i32()?);
        Ok(None)
    });
    on(vm, e, TEXTURE, &["get_anisotropicFiltering"], 0, true, |e, _, _| {
        let mode = e.settings()?.quality.active.int("anisotropicTextures")
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| host("missing anisotropic filtering mode in active quality settings"))?;
        Ok(Some(Value::I32(mode)))
    });
    on(vm, e, TEXTURE, &["set_anisotropicFiltering"], 1, true, |e, _, a| {
        let mode = Field::Int(i64::from(a[0].as_i32()?));
        set(&mut e.settings()?.quality, "anisotropicTextures", mode);
        Ok(None)
    });
    on(vm, e, OWNER, &["GetQualitySettings"], 0, true, |e, vm, _| {
        let source = e.settings()?.quality.source
            .ok_or_else(|| host("missing player QualitySettings object"))?;
        // Use the same wrapper as a serialized reference to class 47.
        let id = crate::native::loader::load(e, vm, source)?
            .ok_or_else(|| host("unresolved player QualitySettings object"))?;
        Ok(Some(e.world()?.wrapper(id)?))
    });
    on(vm, e, OWNER, &["GetStrippedMaximumLODLevel"], 0, true, |e, _, _| {
        let level = e.settings()?.quality.stripped_maximum_lod_level
            .ok_or_else(|| host("missing QualitySettings.m_StrippedMaximumLODLevel"))?;
        Ok(Some(Value::I32(level)))
    });
    on(vm, e, OWNER, &["SetStrippedMaximumLODLevel"], 1, true, |e, _, a| {
        e.settings()?.quality.stripped_maximum_lod_level = Some(a[0].as_i32()?);
        Ok(None)
    });
    on(vm, e, OWNER, &["InternalGetRenderPipelineAssetAt"], 1, true, |e, vm, a| {
        let (file, ptr) = {
            let settings = e.settings()?;
            let q = &settings.quality;
            (q.file(), q.pipeline_at(a[0].as_i32()?)?)
        };
        Ok(Some(props::resolve_pointer(e, vm, file, ptr)?))
    });
    on(vm, e, OWNER, &["GetQualityLevel"], 0, true, |e, _, _| {
        Ok(Some(Value::I32(e.settings()?.quality.current_level()?)))
    });
    on(vm, e, OWNER, &["SetQualityLevel"], 2, true, |e, _, a| {
        e.settings()?.quality.request_level(i64::from(a[0].as_i32()?))?;
        Ok(None)
    });
    for (name, step) in [("IncreaseLevel", 1i64), ("DecreaseLevel", -1)] {
        on(vm, e, OWNER, &[name], 1, true, move |e, _, _| {
            let mut settings = e.settings()?;
            let q = &mut settings.quality;
            q.request_level(i64::from(q.current_level()?) + step)?;
            Ok(None)
        });
    }
    on(vm, e, OWNER, &["get_names"], 0, true, |e, vm, _| {
        let names = e.settings()?.quality.names()?;
        Ok(Some(crate::player_bindings::string_array(
            vm,
            names.into_iter(),
        )?))
    });
    on(
        vm,
        e,
        OWNER,
        &["get_activeColorSpace", "get_desiredColorSpace"],
        0,
        true,
        |e, _, _| Ok(Some(Value::I32(e.settings()?.quality.color_space))),
    );
    on(
        vm,
        e,
        OWNER,
        &["get_maxQueuedFrames"],
        0,
        true,
        |e, _, _| Ok(Some(Value::I32(e.settings()?.quality.queued_frames))),
    );
    on(
        vm,
        e,
        OWNER,
        &["set_maxQueuedFrames"],
        1,
        true,
        |e, _, a| {
            e.settings()?.quality.queued_frames = a[0].as_i32()?;
            Ok(None)
        },
    );
}

pub(super) fn set(q: &mut Quality, path: &str, v: Field) {
    if matches!(path, "textureQuality" | "globalTextureMipmapLimit") {
        q.texture_mip_limit = None;
    }
    if path == "customRenderPipeline" && let Some(level) = q.levels.get_mut(q.current) {
        // Managed writes to this slot survive switching away and back.
        props::set_field(level, path, v.clone());
    }
    props::set_field(&mut q.active, path, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_profile_selection_preserves_indices_and_live_changes() {
        let mut q = Quality::default();
        assert!(q.current_level().is_err());
        assert!(q.request_level(1).is_err());
        let rows = vec![
            Field::Struct(Fields(vec![
                ("pixelLightCount".into(), Field::Int(2)),
                ("shadowDistance".into(), Field::Float(25.)),
            ])),
            Field::Struct(Fields(vec![
                ("name".into(), Field::String("full".into())),
                ("pixelLightCount".into(), Field::Int(8)),
                ("shadowDistance".into(), Field::Float(125.)),
            ])),
        ];
        let manager = |index| Fields(vec![
            ("m_CurrentQuality".into(), Field::Int(index)),
            ("m_QualitySettings".into(), Field::Array(rows.clone())),
        ]);
        q.load_profiles(&manager(1)).unwrap();
        assert!(q.names().is_err());
        assert_eq!(q.current_level().unwrap(), 1);
        assert_eq!(q.active.int("pixelLightCount"), Some(8));
        set(&mut q, "shadowDistance", Field::Float(81.));
        q.request_level(2).unwrap();
        assert_eq!(q.active.float("shadowDistance"), Some(81.));
        q.request_level(0).unwrap();
        assert_eq!(q.active.int("pixelLightCount"), Some(2));
        assert_eq!(q.active.float("shadowDistance"), Some(25.));
        q.request_level(1).unwrap();
        assert_eq!(q.active.float("shadowDistance"), Some(125.));
        assert!(q.load_profiles(&manager(2)).is_err());
        assert_eq!(q.current_level().unwrap(), 1);
        assert_eq!(q.levels.len(), 2);
    }

    #[test]
    fn active_texture_limit_and_profile_keys_follow_selection() {
        let mut q = Quality {
            levels: vec![
                Fields(vec![("textureQuality".into(), Field::Int(2))]),
                Fields(vec![("globalTextureMipmapLimit".into(), Field::Int(1))]),
            ],
            ..Default::default()
        };
        q.select(0).unwrap();
        assert_eq!(q.active_mip_limit().unwrap(), 2);
        q.texture_mip_limit = Some(4);
        assert_eq!(q.active_mip_limit().unwrap(), 4);
        assert_eq!(q.active.int("textureQuality"), Some(2));
        q.select(1).unwrap();
        assert_eq!(q.active_mip_limit().unwrap(), 1);
        let path = super::super::auto::path_for(OWNER, "masterTextureLimit", &q.active);
        assert_eq!(path, "globalTextureMipmapLimit");
        q.texture_mip_limit = Some(4);
        set(&mut q, &path, Field::Int(3));
        assert_eq!(q.active_mip_limit().unwrap(), 3);
        q.select(0).unwrap();
        assert_eq!(q.active_mip_limit().unwrap(), 2);
    }
    #[test]
    #[ignore = "requires original CoreModule declaring GetQualitySettings and GetStrippedMaximumLODLevel"]
    fn original_quality_manager_identity_and_stripping_calls() -> anyhow::Result<()> {
        use crate::native::{bind, session};
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for name in ["mscorlib", "netstandard", "UnityEngine.SharedInternalsModule"] {
            let path = dir.join(format!("{name}.dll"));
            if path.is_file() {
                vm.load_assembly(&std::fs::read(path)?)?;
            }
        }
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = session::empty_engine(&version, [640, 480]);
        bind::install(&mut vm, &e);
        let source = Source { file: 2, path_id: 17 };
        let ty = vm.find_type(asm, OWNER)?;
        let wrapper = vm.new_object(&ty)?;
        let id = bind::material::new_asset(&e, &mut vm, wrapper, 47, "QualitySettings", Fields::default())?;
        e.loaded.lock().unwrap().insert(source, id);
        e.settings()?.quality.source = Some(source);
        for level in [3, 1] {
            assert_eq!(vm.invoke_static(asm, OWNER, "GetQualitySettings", &[])?, Some(Value::Object(wrapper)));
            vm.invoke_static(asm, OWNER, "SetStrippedMaximumLODLevel", &[Value::I32(level)])?;
            assert_eq!(vm.invoke_static(asm, OWNER, "GetStrippedMaximumLODLevel", &[])?, Some(Value::I32(level)));
        }
        Ok(())
    }
    #[test]
    fn stripped_lod_belongs_to_the_manager_across_level_changes() {
        let profile = |name: &str, lod| Field::Struct(Fields(vec![
            ("name".into(), Field::String(name.into())),
            ("maximumLODLevel".into(), Field::Int(lod)),
        ]));
        let manager = Fields(vec![
            ("m_CurrentQuality".into(), Field::Int(1)),
            ("m_QualitySettings".into(), Field::Array(vec![profile("low", 3), profile("high", 1)])),
            ("m_StrippedMaximumLODLevel".into(), Field::Int(2)),
        ]);
        let mut q = Quality::default();
        q.load_profiles(&manager).unwrap();
        assert_eq!(q.active.int("maximumLODLevel"), Some(1));
        assert_eq!(q.stripped_maximum_lod_level, Some(2));
        q.select(0).unwrap();
        assert_eq!(q.active.int("maximumLODLevel"), Some(3));
        assert_eq!(q.stripped_maximum_lod_level, Some(2));
    }
    #[test]
    fn pipeline_indices_preserve_empty_slots_and_live_overrides() {
        let pipeline = |path_id| crate::PPtr { file_id: props::INSTANCE_FILE, path_id };
        let mut q = Quality {
            levels: vec![
                Fields(vec![("customRenderPipeline".into(), Field::PPtr(pipeline(11)))]),
                Fields::default(),
                Fields::default(),
            ],
            ..Default::default()
        };
        q.select(2).unwrap();
        set(&mut q, "customRenderPipeline", Field::PPtr(pipeline(29)));
        assert_eq!(q.pipeline_at(0).unwrap(), Some(pipeline(11)));
        assert_eq!(q.pipeline_at(1).unwrap(), None);
        assert_eq!(q.pipeline_at(2).unwrap(), Some(pipeline(29)));
        q.select(0).unwrap();
        assert_eq!(q.pipeline_at(2).unwrap(), Some(pipeline(29)));
        assert!(q.pipeline_at(-1).is_err());
        assert!(q.pipeline_at(3).is_err());
    }
    #[test]
    fn first_write_reaches_quality_consumers_without_a_serialized_profile() {
        let mut q = Quality::default();
        for (prop, field) in [
            ("blendWeights", Field::Int(2)),
            ("realtimeReflectionProbes", Field::Bool(false)),
            ("lodBias", Field::Float(0.375)),
            ("maximumLODLevel", Field::Int(3)),
            ("shadows", Field::Int(0)),
        ] {
            let path = super::super::auto::path_for(OWNER, prop, &q.active);
            set(&mut q, &path, field);
        }
        assert_eq!(q.skin_weights(), Some(2));
        assert!(!q.real_time_probes());
        assert_eq!(q.active.float("lodBias"), Some(0.375));
        assert_eq!(q.active.int("maximumLODLevel"), Some(3));
        assert_eq!(q.shadows(), 0);
        let key = super::super::auto::path_for(OWNER, "skinWeights", &q.active);
        set(&mut q, &key, Field::Int(4));
        assert_eq!(q.active.int("blendWeights"), Some(4));
        assert_eq!(q.skin_weights(), Some(4));
    }
    #[test]
    #[ignore = "requires installed KKS Unity 2019 managed modules"]
    fn installed_kks_2019_configured_pipeline_order_matches_retail() -> anyhow::Result<()> {
        const GRAPHICS: &str = "UnityEngine.Rendering.GraphicsSettings";
        let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
        let mut vm = Runtime::with_game_config(Default::default());
        vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = crate::native::session::empty_engine("2019.4.9f1", [640, 480]);
        crate::native::bind::install(&mut vm, &e);
        {
            let mut settings = e.settings()?;
            settings.quality.levels = vec![Fields::default(); 6];
            settings.quality.select(4)?;
        }
        let ty = vm.find_type(asm, "UnityEngine.ScriptableObject")?;
        let a = vm.new_object(&ty)?;
        let b = vm.new_object(&ty)?;
        for (obj, name) in [(a, "alpha"), (b, "beta")] {
            crate::native::bind::material::new_asset(&e, &mut vm, obj, 114, name, Fields::default())?;
        }
        let default = |vm: &mut Runtime, value| vm.invoke_static(asm, GRAPHICS, "set_INTERNAL_defaultRenderPipeline", &[value]);
        let quality = |vm: &mut Runtime, value| vm.invoke_static(asm, OWNER, "set_INTERNAL_renderPipeline", &[value]);
        let level = |vm: &mut Runtime, i| vm.invoke_static(asm, OWNER, "SetQualityLevel", &[Value::I32(i), Value::I32(0)]);
        let expect = |vm: &mut Runtime, expected: &[_]| -> anyhow::Result<()> {
            let list = vm.invoke_static(asm, GRAPHICS, "GetAllConfiguredRenderPipelines", &[])?.expect("configured list");
            let actual = vm.array_values(&list)?.iter().map(Value::as_object).collect::<std::result::Result<Vec<_>, _>>()?;
            assert_eq!(actual, expected);
            Ok(())
        };
        expect(&mut vm, &[])?;
        default(&mut vm, Value::Object(a))?;
        expect(&mut vm, &[a])?;
        default(&mut vm, Value::Object(b))?;
        expect(&mut vm, &[b])?;
        default(&mut vm, Value::Null)?;
        expect(&mut vm, &[])?;
        quality(&mut vm, Value::Object(a))?;
        expect(&mut vm, &[a])?;
        default(&mut vm, Value::Object(a))?;
        expect(&mut vm, &[a, a])?;
        default(&mut vm, Value::Object(b))?;
        expect(&mut vm, &[b, a])?;
        level(&mut vm, 0)?;
        expect(&mut vm, &[b, a])?;
        quality(&mut vm, Value::Object(b))?;
        expect(&mut vm, &[b, b, a])?;
        level(&mut vm, 4)?;
        expect(&mut vm, &[b, b, a])?;
        quality(&mut vm, Value::Null)?;
        expect(&mut vm, &[b, b])?;
        level(&mut vm, 0)?;
        expect(&mut vm, &[b, b])?;
        quality(&mut vm, Value::Null)?;
        expect(&mut vm, &[b])?;
        Ok(())
    }
    #[test]
    fn selecting_quality_applies_original_profile_and_restores_previous_defaults() {
        let level = |name: &str, lit: bool| {
            Fields(vec![
                ("name".into(), Field::String(name.into())),
                ("realtimeReflectionProbes".into(), Field::Bool(lit)),
            ])
        };
        let mut q = Quality {
            levels: vec![level("fast", false), level("full", true)],
            ..Default::default()
        };
        q.select(1).unwrap();
        assert!(q.real_time_probes());
        set(&mut q, "realtimeReflectionProbes", Field::Bool(false));
        q.select(0).unwrap();
        assert!(!q.real_time_probes());
        q.select(1).unwrap();
        assert!(q.real_time_probes());
        assert!(q.select(2).is_err());
        assert_eq!(q.active.string("name"), Some("full"));
    }
}
