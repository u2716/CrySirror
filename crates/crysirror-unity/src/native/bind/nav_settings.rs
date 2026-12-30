// SPDX-License-Identifier: MPL-2.0
//! Native NavMesh project settings from player class 126.
mod agent;
mod obstacle;
mod asset;
mod baked;
mod builder;
mod validation;
mod query;
/// Test access to runtime building and queries.
#[cfg(test)]
pub(crate) mod test_hooks {
    use crate::native::{Engine, R};
    use glam::Vec3;
    pub(crate) use super::builder::build_scene;
    pub(crate) fn agent_dimensions(e: &Engine, id: i32) -> R<Option<(f32, f32)>> {
        super::agent::measured_body(e, id)
    }
    pub(crate) fn polygon_keys(e: &Engine) -> R<Vec<u32>> {
        Ok(super::baked::query_surfaces(e)?.into_iter().map(|s| s.key).collect())
    }
    pub(crate) fn replace_surface(e: &Engine, id: i32, surface: crate::navmesh::Surface) -> R<()> {
        super::baked::install_built(e, id, surface, Vec3::ZERO, Vec3::splat(5.), &crate::navmesh::build::Settings { radius: 0.5, height: 2., slope_degrees: 45., climb: 0.4, cell: 0.1, min_region_area: 0. })
    }
    pub(crate) fn project(e: &Engine, at: Vec3, radius: f32, agent: Option<i32>, areas: u32) -> R<Option<Vec3>> {
        super::baked::project(e, at, radius, agent, areas)
    }
    pub(crate) fn plan(e: &Engine, from: Vec3, to: Vec3, agent: Option<i32>, areas: u32, snap: f32) -> R<Option<(Vec<Vec3>, bool)>> {
        Ok(super::baked::plan(e, from, to, agent, areas, snap, &[1.; 32])?.map(|path| (path.corners,path.complete)))
    }
}
pub(crate) use agent::{AGENT_CLASS, agent_activation, frame as agent_frame, hierarchy_activation};

/// Run the engine's own multicast callback before simulation, including
/// frames where a callback installs the first surface or creates an agent.
pub(crate) fn pre_update(e: &Engine, vm: &mut Runtime) -> R<()> {
    const CALLBACK: &str = "Internal_CallOnNavMeshPreUpdate";
    if let Some(ty) = e.managed_type_if_loaded(vm, NAV)? {
        let asm = vm.assembly(ty.assembly)?;
        let def = asm.type_def(ty.token)?;
        if let Some(&token) = def.methods.iter().find(|&&token| {
            asm.method(token).is_ok_and(|m| m.name == CALLBACK && !m.signature.has_this
                && m.signature.params.is_empty())
        }) {
            let method = crysirror_dotnet::clr::MethodHandle::new(ty.assembly, token);
            crate::native::lifecycle::guarded(e, vm, CALLBACK, |vm| vm.invoke(method, &[]))?;
        }
    }
    baked::refresh_scene_links(e, vm, false)?;
    let delta = e.clock()?.delta;
    agent_frame(e, delta)
}
use super::on;
use crate::{
    managed::{Fields, Value as Field},
    native::{
        Engine, R, Shared,
        assets::{Files, Source},
        host,
        math::{f32_arg, put},
        text,
    },
};
use anyhow::{Context, Result};
use crysirror_dotnet::clr::{Runtime, Value};

const NAV: &str = "UnityEngine.AI.NavMesh";
const AGENT: &str = "UnityEngine.AI.NavMeshAgent";
#[derive(Default)]
pub(crate) struct Settings {
    baked: baked::Instances,
    queries: query::Store,
    areas: Vec<(String, f32)>,
    agents: Vec<(String, Fields)>,
    agent_runtime: agent::Runtime_,
}
impl Settings {
    pub(crate) fn load(files: &Files, file: usize) -> Result<Self> {
        let mut out = Self::default();
        let Some(info) = files.files[file]
            .file
            .objects
            .iter()
            .find(|o| o.class_id == 126)
        else {
            return Ok(out);
        };
        let src = Source {
            file,
            path_id: info.path_id,
        };
        if files.tree(src).is_none() {
            return Ok(out);
        }
        let f = files.decode(src)?;
        for a in f.array("areas").context("NavMeshProjectSettings.areas")? {
            let Field::Struct(area) = a else {
                anyhow::bail!("NavMesh area")
            };
            out.areas.push((
                area.string("name").unwrap_or("").to_owned(),
                area.float("cost").context("NavMesh area cost")? as f32,
            ));
        }
        let names = f.array("m_SettingNames").context("NavMesh agent names")?;
        for (i, a) in f
            .array("m_Settings")
            .context("NavMesh agents")?
            .iter()
            .enumerate()
        {
            let Field::Struct(agent) = a else {
                anyhow::bail!("NavMesh agent settings")
            };
            let Some(Field::String(n)) = names.get(i) else {
                anyhow::bail!("NavMesh agent {i} lacks name")
            };
            out.agents.push((n.clone(), agent.clone()));
        }
        Ok(out)
    }
    fn costs_for(&self, agent: Option<i32>) -> Option<&[f32; 32]> {
        self.agent_runtime.agents.get(&agent?)?.costs.as_deref()
    }
    fn cost(&self, agent: Option<i32>, idx: usize) -> R<f32> {
        let global = self.areas.get(idx)
            .ok_or_else(|| host("NavMesh area index out of bounds"))?.1;
        Ok(self.costs_for(agent).map_or(global, |filter| filter[idx]))
    }
    fn path_costs(&self, agent: Option<i32>) -> [f32; 32] {
        self.costs_for(agent).copied().unwrap_or_else(|| {
            std::array::from_fn(|i| self.areas.get(i).map_or(1., |area| area.1))
        })
    }
    fn set_cost(&mut self, agent: Option<i32>, idx: usize, value: f32) -> R<()> {
        if !value.is_finite() || value < 0. {
            return Err(host("negative or non-finite NavMesh area cost"));
        }
        if idx >= 32 || idx >= self.areas.len() {
            return Err(host("NavMesh area index out of bounds"));
        }
        let global = self.path_costs(None);
        self.agent_runtime.set_cost(agent, global, idx, value);
        if agent.is_none() {
            self.areas[idx].1 = value;
        }
        Ok(())
    }
}
fn data(e: &Engine) -> R<std::sync::MutexGuard<'_, Settings>> {
    e.nav_settings
        .lock()
        .map_err(|_| host("NavMesh settings lock"))
}
fn build_value(e: &Engine, vm: &mut Runtime, agent: Option<&Fields>) -> R<Value> {
    let layout = e.layouts.get(vm, "UnityEngine.AI.NavMeshBuildSettings")?;
    let Value::Struct(mut value) = vm.default_value(&layout.ty)? else {
        return Err(host("invalid NavMeshBuildSettings layout"));
    };
    for field in layout.fields {
        let name = vm
            .assembly(field.assembly)?
            .field(field.token)?
            .name
            .clone();
        let raw = match name.as_str() {
            "m_AgentTypeID" => "agentTypeID",
            "m_AgentRadius" => "agentRadius",
            "m_AgentHeight" => "agentHeight",
            "m_AgentSlope" => "agentSlope",
            "m_AgentClimb" => "agentClimb",
            "m_LedgeDropHeight" => "ledgeDropHeight",
            "m_MaxJumpAcrossDistance" => "maxJumpAcrossDistance",
            "m_MinRegionArea" => "minRegionArea",
            "m_OverrideVoxelSize" => "manualCellSize",
            "m_VoxelSize" => "cellSize",
            "m_OverrideTileSize" => "manualTileSize",
            "m_TileSize" => "tileSize",
            "m_AccuratePlacement" => "accuratePlacement",
            "m_BuildHeightMesh" => "buildHeightMesh",
            "m_MaxJobWorkers" => "maxJobWorkers",
            "m_PreserveTilesOutsideBounds" => "preserveTilesOutsideBounds",
            "m_Debug" => "debug",
            _ => return Err(host(format!("unknown NavMeshBuildSettings field {name}"))),
        };
        let v = match agent.and_then(|f| f.get(raw)) {
            Some(Field::Int(n)) => Value::I32(*n as i32),
            Some(Field::Bool(b)) => Value::I32(i32::from(*b)),
            Some(Field::Float(n)) => Value::F32(*n as f32),
            Some(Field::Struct(f)) if raw == "debug" => e.layouts.make(
                vm,
                "UnityEngine.AI.NavMeshBuildDebugSettings",
                &[f.int("m_Flags").unwrap_or(0) as f32],
            )?,
            None if raw == "agentTypeID" => Value::I32(-1),
            None => continue,
            _ => return Err(host(format!("wrong NavMeshBuildSettings field {name}"))),
        };
        value.fields.insert(field, v);
    }
    Ok(Value::Struct(value))
}
fn valid_area_cost(e: &Engine, owner: Option<i32>, index: usize) -> R<bool> {
    if index >= 32 { return Ok(false) }
    match owner {
        Some(id) => agent::registered(e, id),
        None => Ok(true),
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    asset::install(vm, e);
    baked::install(vm, e);
    query::install(vm, e);
    validation::install(vm, e);
    builder::install(vm, e);
    agent::install(vm, e);
    obstacle::install(vm, e);
    on(
        vm,
        e,
        NAV,
        &["GetAreaFromName", "GetNavMeshLayerFromName"],
        1,
        true,
        |e, vm, a| {
            let n = text(vm, &a[0])?;
            let i = data(e)?
                .areas
                .iter()
                .position(|(name, _)| !name.is_empty() && name == &n);
            Ok(Some(Value::I32(i.map_or(-1, |i| i as i32))))
        },
    );
    on(vm, e, NAV, &["GetAreaNames"], 0, true, |e, vm, _| {
        let names: Vec<String> = data(e)?.areas.iter().map(|(name, _)| name.clone()).filter(|n| !n.is_empty()).collect();
        let ty = vm.builtin("System.String");
        let mut values = Vec::with_capacity(names.len());
        for name in &names {
            values.push(e.string(vm, name)?.unwrap_or(Value::Null));
        }
        Ok(Some(Value::Object(vm.new_array(ty, values)?)))
    });
    for (owner, static_) in [(NAV, true), (AGENT, false)] {
        on(
            vm,
            e,
            owner,
            &["GetAreaCost", "GetLayerCost"],
            1,
            static_,
            move |e, _, a| {
                let agent = if static_ {
                    None
                } else {
                    Some(e.world()?.id(&a[0])?)
                };
                let index = a[usize::from(!static_)].as_i32()? as usize;
                // A09310 and A46C80 return zero on a missing crowd handle
                // or an index outside the 32-entry native filter.
                if !valid_area_cost(e, agent, index)? {
                    return Ok(Some(Value::F32(0.)));
                }
                Ok(Some(Value::F32(data(e)?.cost(agent, index)?)))
            },
        );
        on(
            vm,
            e,
            owner,
            &["SetAreaCost", "SetLayerCost"],
            2,
            static_,
            move |e, _, a| {
                let offset = usize::from(!static_);
                let agent = if static_ {
                    None
                } else {
                    Some(e.world()?.id(&a[0])?)
                };
                let index = a[offset].as_i32()? as usize;
                if !valid_area_cost(e, agent, index)? {
                    return Ok(None);
                }
                data(e)?.set_cost(agent, index, f32_arg(&a[offset + 1])?)?;
                Ok(None)
            },
        );
    }
    // Global query settings (defaults: 2 s prediction, 100 iterations).
    static TUNING: std::sync::Mutex<(f32, i32)> = std::sync::Mutex::new((2.0, 100));
    on(vm, e, NAV, &["get_avoidancePredictionTime", "GetAvoidancePredictionTime"], 0, true, |_, _, _| Ok(Some(Value::F32(TUNING.lock().map_err(|_| host("nav lock"))?.0))));
    on(vm, e, NAV, &["set_avoidancePredictionTime", "SetAvoidancePredictionTime"], 1, true, |_, _, a| { TUNING.lock().map_err(|_| host("nav lock"))?.0 = f32_arg(&a[0])?; Ok(None) });
    on(vm, e, NAV, &["get_pathfindingIterationsPerFrame", "GetPathfindingIterationsPerFrame"], 0, true, |_, _, _| Ok(Some(Value::I32(TUNING.lock().map_err(|_| host("nav lock"))?.1))));
    on(vm, e, NAV, &["set_pathfindingIterationsPerFrame", "SetPathfindingIterationsPerFrame"], 1, true, |_, _, a| { TUNING.lock().map_err(|_| host("nav lock"))?.1 = a[0].as_i32()?; Ok(None) });
    // CreateSettings adds an agent type with default build values and the
    // next unused id; RemoveSettings drops one.
    on(vm, e, NAV, &["CreateSettings_Injected", "INTERNAL_CALL_CreateSettings"], 1, true, |e, vm, a| {
        let fields = {
            let mut s = data(e)?;
            let id = s.agents.iter().filter_map(|(_, f)| f.int("agentTypeID")).max().map_or(0, |m| m + 1);
            let mut f = Fields::default();
            super::props::set_field(&mut f, "agentTypeID", crate::managed::Value::Int(id));
            s.agents.push((String::new(), f.clone()));
            f
        };
        let v = build_value(e, vm, Some(&fields))?;
        put(vm, &a[0], v)?;
        Ok(None)
    });
    on(vm, e, NAV, &["RemoveSettings"], 1, true, |e, _, a| {
        let id = i64::from(a[0].as_i32()?);
        data(e)?.agents.retain(|(_, f)| f.int("agentTypeID") != Some(id));
        Ok(None)
    });
    on(vm, e, NAV, &["GetSettingsCount"], 0, true, |e, _, _| {
        Ok(Some(Value::I32(data(e)?.agents.len() as i32)))
    });
    on(
        vm,
        e,
        NAV,
        &["GetSettingsNameFromID"],
        1,
        true,
        |e, vm, a| {
            let id = i64::from(a[0].as_i32()?);
            let n = data(e)?
                .agents
                .iter()
                .find(|(_, f)| f.int("agentTypeID") == Some(id))
                .map(|(n, _)| n.clone())
                .unwrap_or_default();
            e.string(vm, &n)
        },
    );
    for by_id in [false, true] {
        let names = if by_id {
            ["GetSettingsByID_Injected", "INTERNAL_CALL_GetSettingsByID"]
        } else {
            [
                "GetSettingsByIndex_Injected",
                "INTERNAL_CALL_GetSettingsByIndex",
            ]
        };
        on(vm, e, NAV, &names, 2, true, move |e, vm, a| {
            let i = a[0].as_i32()?;
            let s = data(e)?;
            let agent = if by_id {
                s.agents
                    .iter()
                    .find(|(_, f)| f.int("agentTypeID") == Some(i64::from(i)))
            } else {
                s.agents.get(i as usize)
            }
            .map(|(_, f)| f.clone());
            drop(s);
            let v = build_value(e, vm, agent.as_ref())?;
            put(vm, &a[1], v)?;
            Ok(None)
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn global_cost_replaces_only_the_assigned_area_on_existing_agents() {
        let mut s = Settings {
            areas: vec![("Walkable".into(), 1.0), ("Water".into(), 3.0)],
            ..Default::default()
        };
        s.set_cost(Some(7), 0, 5.).unwrap();
        s.set_cost(Some(7), 1, 8.).unwrap();
        assert_eq!(s.cost(Some(8), 1).unwrap(), 3.);
        s.set_cost(None, 1, 6.).unwrap();
        assert_eq!(s.cost(Some(7), 0).unwrap(), 5.);
        assert_eq!(s.cost(Some(7), 1).unwrap(), 6.);
    }
}
