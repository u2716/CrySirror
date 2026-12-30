// SPDX-License-Identifier: MPL-2.0
//! Light.bakingOutput is flat in managed code. The player serializes its
//! two enum fields inside LightmapBakeMode (class 108, 2017.3.0b1 onward).
//! Older lightmappingMask layouts don't carry these two enum fields.
use crate::managed::Fields;

pub(super) fn path(ty: &str, key: &str) -> Option<&'static str> {
    if ty != "UnityEngine.LightBakingOutput" {
        return None;
    }
    Some(match key {
        "probeocclusionlightindex" => "probeOcclusionLightIndex",
        "occlusionmaskchannel" => "occlusionMaskChannel",
        "lightmapbaketype" => "lightmapBakeMode.lightmapBakeType",
        "mixedlightingmode" => "lightmapBakeMode.mixedLightingMode",
        "isbaked" => "isBaked",
        _ => return None,
    })
}

// UnityEngine.LightmapBakeType: Mixed=1, Baked=2, Realtime=4.
// A Mixed light may fall back to a fully baked contribution when the
// shadow mask runs out of channels. isBaked alone includes indirect GI.
pub(crate) fn fully_baked(fields: &Fields) -> bool {
    if fields.int("m_Lightmapping") == Some(2) {
        return true;
    }
    fields.fields("m_BakingOutput").is_some_and(|output| {
        output.bool("isBaked") == Some(true)
            && output.fields("lightmapBakeMode").and_then(|m| m.int("lightmapBakeType")) == Some(2)
    })
}

/// HDRP LightLoop.IsBakedShadowMaskLight uses the *output* mode and the
/// assigned channel. The probe light index is not the RGBA selector.
pub(crate) fn shadowmask_channel(fields: &Fields) -> Option<usize> {
    let output = fields.fields("m_BakingOutput")?;
    let mode = output.fields("lightmapBakeMode")?;
    if fields.int("m_Lightmapping") == Some(2)
        || mode.int("lightmapBakeType") != Some(1)
        || mode.int("mixedLightingMode") != Some(2)
    {
        return None;
    }
    let channel = output.int("occlusionMaskChannel")?;
    (0..4).contains(&channel).then_some(channel as usize)
}

#[cfg(test)]
mod tests;
