// SPDX-License-Identifier: MPL-2.0
//! Renderer.useLightProbes reads any nonzero usage as true. Its setter
//! selects Off or BlendProbes, as in the original forwarding CIL. A host
//! without proxy textures evaluates UseProxyVolume as an ordinary probe.
use super::{Engine, Fields, R, Runtime, Shared, Value, boolean, host, on, props};
use crate::managed::Value as Field;
use crate::native::{bind::defaults, math::bool_arg};

const OWNER: &str = "UnityEngine.Renderer";
const USAGE: &str = "m_LightProbeUsage";
const ENABLED: &str = "m_UseLightProbes";
const ANCHOR: &str = "m_ProbeAnchor";
const LEGACY_ANCHOR: &str = "m_LightProbeAnchor";

fn usage(f: &Fields) -> R<Option<i64>> {
    if f.get(USAGE).is_some() {
        return f
            .int(USAGE)
            .map(Some)
            .ok_or_else(|| host("invalid light probe usage"));
    }
    if f.get(ENABLED).is_some() {
        return f
            .bool(ENABLED)
            .map(|b| Some(i64::from(b)))
            .ok_or_else(|| host("invalid light probe flag"));
    }
    Ok(None)
}

fn set_enabled(f: &mut Fields, enabled: bool, enum_api: bool) {
    if f.get(USAGE).is_some() || (enum_api && f.get(ENABLED).is_none()) {
        props::set_field(f, USAGE, Field::Int(i64::from(enabled)));
    } else {
        props::set_field(f, ENABLED, Field::Bool(enabled));
    }
}

fn anchor(f: &Fields) -> &'static str {
    if f.get(ANCHOR).is_none() && f.get(LEGACY_ANCHOR).is_some() {
        LEGACY_ANCHOR
    } else {
        ANCHOR
    }
}

fn renderer(e: &Engine, id: i32) -> R<(Option<i64>, &'static str)> {
    let (mode, anchor) = props::with_fields(e, id, |f, _| (usage(f), anchor(f)))?;
    if let Some(mode) = mode? {
        return Ok((Some(mode), anchor));
    }
    // Components created in CIL initially hold only explicitly written fields.
    let class = e.world()?.obj(id)?.class;
    let mode = match defaults::value(class, USAGE) {
        Some(props::P::Int(value)) => Some(i64::from(value)),
        _ => None,
    };
    Ok((mode, anchor))
}

fn point_sample(mode: Option<i64>) -> bool {
    // LightProbeProxyVolume.isFeatureSupported is false on this host.
    // Keep Off and CustomProvided out of the automatic sampling path.
    matches!(mode, Some(1 | 2))
}

pub(super) fn blend_anchor(e: &Engine, id: i32) -> R<Option<&'static str>> {
    let (mode, anchor) = renderer(e, id)?;
    Ok(point_sample(mode).then_some(anchor))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let enum_api = e.managed_type(vm, OWNER).is_ok_and(|t| {
        vm.find_method(t.assembly, OWNER, "get_lightProbeUsage", 0)
            .is_ok()
    });
    on(
        vm,
        e,
        OWNER,
        &["get_useLightProbes"],
        0,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(boolean(renderer(e, id)?.0.is_some_and(|mode| mode != 0)))
        },
    );
    on(
        vm,
        e,
        OWNER,
        &["set_useLightProbes"],
        1,
        false,
        move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let enabled = bool_arg(&a[1])?;
            props::update_fields(e, id, |f| set_enabled(f, enabled, enum_api))?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        OWNER,
        &["get_lightProbeAnchor"],
        0,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let key = props::with_fields(e, id, |f, _| anchor(f))?;
            Ok(Some(props::get_object(e, vm, id, key)?))
        },
    );
    on(
        vm,
        e,
        OWNER,
        &["set_lightProbeAnchor"],
        1,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let key = props::with_fields(e, id, |f, _| anchor(f))?;
            props::set_object(e, id, key, &a[1])?;
            Ok(None)
        },
    );
    // The serialized PPtr omits "Proxy" in the property name.
    props::table(
        vm,
        e,
        OWNER,
        &[(
            "lightProbeProxyVolumeOverride",
            "m_LightProbeVolumeOverride",
            props::P::Object,
        )],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_mask_channels_keep_minus_one_and_short_probe_rows_fail() -> anyhow::Result<()> {
        let occlusion = Field::Struct(Fields(vec![
            ("m_Occlusion".into(), Field::Floats(vec![0.5, 0.25, 1., 1.])),
            (
                "m_ShadowMaskChannel".into(),
                Field::Bytes(vec![3, 1, 255, 255]),
            ),
        ]));
        let mut f = Fields(vec![(
            "m_BakedLightOcclusion".into(),
            Field::Array(vec![occlusion]),
        )]);
        let probes = super::super::try_parse(&f)?;
        assert_eq!(
            probes.occlusion[0],
            [(0.5, 3), (0.25, 1), (1., -1), (1., -1)]
        );
        props::set_field(
            &mut f,
            "m_Data.m_Positions",
            Field::Array(vec![Field::Floats(vec![1., 2.])]),
        );
        assert!(super::super::try_parse(&f).is_err());
        props::set_field(
            &mut f,
            "m_Data.m_Positions",
            Field::Array(vec![Field::Floats(vec![1., 2., 3.])]),
        );
        props::set_field(
            &mut f,
            "m_BakedCoefficients",
            Field::Array(vec![Field::Floats(vec![0.; 26])]),
        );
        assert!(super::super::try_parse(&f).is_err());
        Ok(())
    }

    #[test]
    fn legacy_flags_and_enum_accessors_share_the_authored_slot() -> anyhow::Result<()> {
        let mut old = Fields(vec![(ENABLED.into(), Field::Bool(false))]);
        assert_eq!(usage(&old)?, Some(0));
        set_enabled(&mut old, true, false);
        assert_eq!(usage(&old)?, Some(1));
        assert!(old.get(USAGE).is_none());
        let mut modern = Fields(vec![(USAGE.into(), Field::Int(2))]);
        assert_eq!(usage(&modern)?, Some(2));
        assert!(point_sample(usage(&modern)?));
        assert!(!point_sample(Some(4)));
        set_enabled(&mut modern, false, true);
        assert_eq!(usage(&modern)?, Some(0));
        assert!(!point_sample(usage(&modern)?));
        set_enabled(&mut modern, true, true);
        assert_eq!(usage(&modern)?, Some(1));
        assert!(modern.get(ENABLED).is_none());
        props::set_field(&mut modern, USAGE, Field::Float(1.));
        assert!(usage(&modern).is_err());
        Ok(())
    }
}
