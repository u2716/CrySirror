// SPDX-License-Identifier: MPL-2.0
//! Agent, surface and link queries through the installed managed wrappers.
use super::*;

pub(super) fn verify_agent_owner(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    instance: &Value,
    expected_owner: &Value,
    surface_data: Value,
) -> Result<()> {
    use crysirror_dotnet::clr::value::ManagedByRef;
    use glam::Vec3;
    let go = e.managed_type(vm, "UnityEngine.GameObject")?;
    let actor = vm.new_object(&go)?;
    let _actor = vm.root(actor)?;
    let ctor = vm.find_method(go.assembly, "UnityEngine.GameObject", ".ctor", 0)?;
    vm.invoke(ctor.clone(), &[Value::Object(actor)])?;
    let transform = vm.find_method(go.assembly, "UnityEngine.GameObject", "get_transform", 0)?;
    let tr = vm
        .invoke(transform.clone(), &[Value::Object(actor)])?
        .context("agent transform")?;
    let ty = e.managed_type(vm, "UnityEngine.Transform")?;
    let move_to = vm.find_method(ty.assembly, "UnityEngine.Transform", "set_position", 1)?;
    let pos = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 0.))?;
    vm.invoke(move_to.clone(), &[tr.clone(), pos])?;
    let ty = e.managed_type(vm, "UnityEngine.AI.NavMeshAgent")?;
    let add = vm.find_method(go.assembly, "UnityEngine.GameObject", "AddComponent", 1)?;
    let kind = vm.type_object(&ty)?;
    let agent = vm
        .invoke(add, &[Value::Object(actor), Value::Object(kind)])?
        .context("agent")?;
    let _agent = vm.root(agent.as_object()?)?;
    let owner = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshAgent",
        "get_navMeshOwner",
        0,
    )?;
    let on_surface = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshAgent",
        "get_isOnNavMesh",
        0,
    )?;
    let instance_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshDataInstance")?;
    let boxed = vm.box_value(instance.clone(), &instance_ty)?.as_object()?;
    let _instance = vm.root(boxed)?;
    let this = Value::ByRef(ManagedByRef::Boxed(boxed));
    let assign = vm.find_method(
        instance_ty.assembly,
        "UnityEngine.AI.NavMeshDataInstance",
        "set_owner",
        1,
    )?;
    let read = vm.find_method(
        instance_ty.assembly,
        "UnityEngine.AI.NavMeshDataInstance",
        "get_owner",
        0,
    )?;
    let active = vm.find_method(go.assembly, "UnityEngine.GameObject", "SetActive", 1)?;
    ensure!(vm.invoke(on_surface.clone(), std::slice::from_ref(&agent))? == Some(Value::I32(1)));
    for expected in [Value::Null, expected_owner.clone()] {
        vm.invoke(assign.clone(), &[this.clone(), expected.clone()])?;
        ensure!(vm.invoke(read.clone(), std::slice::from_ref(&this))? == Some(expected.clone()));
        ensure!(vm.invoke(owner.clone(), std::slice::from_ref(&agent))? == Some(expected));
    }
    for enabled in [false, true] {
        vm.invoke(
            active.clone(),
            &[Value::Object(actor), Value::I32(i32::from(enabled))],
        )?;
        ensure!(
            vm.invoke(on_surface.clone(), std::slice::from_ref(&agent))?
                == Some(Value::I32(i32::from(enabled)))
        );
        ensure!(
            vm.invoke(owner.clone(), std::slice::from_ref(&agent))?
                == Some(if enabled {
                    expected_owner.clone()
                } else {
                    Value::Null
                })
        );
    }
    // Invoke the actual player wrappers. A script can take ownership of the
    // transform while the simulated agent continues on the walkable floor.
    let invoke = |vm: &mut Runtime, name: &str, args: &[Value]| -> Result<Option<Value>> {
        let method = vm.find_method(ty.assembly, "UnityEngine.AI.NavMeshAgent", name, args.len())?;
        let mut params = vec![agent.clone()];
        params.extend_from_slice(args);
        Ok(vm.invoke(method, &params)?)
    };
    let get_pos = vm.find_method(go.assembly, "UnityEngine.Transform", "get_position", 0)?;
    let visual = |vm: &mut Runtime| -> Result<Vec3> {
        let v = vm.invoke(get_pos.clone(), std::slice::from_ref(&tr))?.context("position")?;
        Ok(e.layouts.vec3(vm, &v)?)
    };
    let simulated = |vm: &mut Runtime| -> Result<Vec3> {
        let v = invoke(vm, "get_nextPosition", &[])?.context("next position")?;
        Ok(e.layouts.vec3(vm, &v)?)
    };
    // Merely reading nextPosition must not activate surface constraint.
    // Use two new components with no prior velocity or path history.
    let floated = Vec3::new(-3., 0.25, 0.);
    let comparison = crate::native::bind::core::create_game_object(e, vm, None, "comparison", false)?;
    let nt = e.world()?.transform_of(comparison)?;
    e.world()?.set_world_position(nt, floated)?;
    crate::native::bind::core::add_component(e, vm, comparison, &ty)?;
    let p = e.layouts.new_vec3(vm, floated)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    ensure!(simulated(vm)?.abs_diff_eq(floated, 1e-4));
    let saved_delta = e.clock()?.delta;
    e.clock.lock().unwrap().delta = 1. / 60.;
    crate::native::bind::nav_settings::pre_update(e, vm)?;
    e.clock.lock().unwrap().delta = saved_delta;
    let left = visual(vm)?;
    let right = e.world()?.world_position(nt)?;
    ensure!(left.abs_diff_eq(right, 1e-4) && left.y < 0.2,
        "position depended on getter: {left} vs {right}");
    let object = e.world()?.wrapper(comparison)?;
    vm.invoke(active.clone(), &[object, Value::I32(0)])?;
    let p = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 0.))?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let scripted = Vec3::new(1., 4., 1.);
    let p = e.layouts.new_vec3(vm, scripted)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    let offset = e.layouts.new_vec3(vm, Vec3::Z * 0.5)?;
    invoke(vm, "Move", &[offset])?;
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let moved = simulated(vm)?;
    ensure!(moved.with_y(0.).abs_diff_eq(Vec3::new(-3., 0., 0.5), 1e-4), "{moved}");
    ensure!(visual(vm)? == scripted);
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(moved, 1e-4));
    let target = e.layouts.new_vec3(vm, Vec3::new(-2.5, 0., 0.5))?;
    invoke(vm, "set_nextPosition", &[target])?;
    let at = simulated(vm)?;
    ensure!(at.with_y(0.).abs_diff_eq(Vec3::new(-2.5, 0., 0.5), 1e-4), "{at}");
    ensure!(visual(vm)?.abs_diff_eq(at, 1e-4));

    // A walkable destination on the far side of the cube cannot be reached
    // directly. Both movement APIs must stop at the same edge as Raycast.
    let hit_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshHit")?;
    let default = vm.default_value(&hit_ty)?;
    let boxed = vm.box_value(default, &hit_ty)?.as_object()?;
    let _hit = vm.root(boxed)?;
    let out = ManagedByRef::Boxed(boxed);
    let goal = e.layouts.new_vec3(vm, Vec3::new(3., 0., 0.5))?;
    ensure!(invoke(vm, "Raycast", &[goal.clone(), Value::ByRef(out.clone())])? == Some(Value::I32(1)));
    let hit = vm.read_byref(&out)?;
    let field = |name| crate::native::bind::extras::get_field(vm, &hit, name);
    let point = field("m_Position")?;
    let normal = field("m_Normal")?;
    ensure!(field("m_Mask")? == Value::I32(0));
    let wall = e.layouts.vec3(vm, &point)?;
    ensure!(wall.x < -0.45 && wall.x > -1.5 && (wall.z - 0.5).abs() < 1e-4, "{wall}");
    ensure!(e.layouts.vec3(vm, &normal)?.x < -0.99);
    invoke(vm, "set_nextPosition", &[goal])?;
    ensure!(visual(vm)?.abs_diff_eq(wall, 1e-4));
    let delta = e.layouts.new_vec3(vm, Vec3::X * 4.)?;
    invoke(vm, "Move", &[delta])?;
    ensure!(simulated(vm)?.abs_diff_eq(wall, 1e-4));

    // A velocity write commands exactly one tick, bypassing acceleration.
    // The reported value is the simulated motion, including wall clipping.
    use crate::native::bind::nav_settings::agent_frame;
    let velocity = |vm: &mut Runtime| -> Result<Vec3> {
        let v = invoke(vm, "get_velocity", &[])?.context("agent velocity")?;
        Ok(e.layouts.vec3(vm, &v)?)
    };
    let command = e.layouts.new_vec3(vm, -Vec3::X * 2.)?;
    invoke(vm, "set_velocity", &[command])?;
    ensure!(velocity(vm)? == Vec3::ZERO);
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(wall - Vec3::X * 0.25, 1e-4));
    ensure!(velocity(vm)?.abs_diff_eq(Vec3::NEG_X * 2., 1e-4));
    // Stop and Resume between ticks leave the last simulated vectors intact.
    invoke(vm, "Stop", &[])?;
    ensure!(invoke(vm, "get_isStopped", &[])? == Some(Value::I32(1)));
    ensure!(velocity(vm)?.abs_diff_eq(Vec3::NEG_X * 2., 1e-4));
    let desired = invoke(vm, "get_desiredVelocity", &[])?.context("desired velocity")?;
    ensure!(e.layouts.vec3(vm, &desired)?.abs_diff_eq(Vec3::NEG_X * 2., 1e-4));
    invoke(vm, "Resume", &[])?;
    ensure!(invoke(vm, "get_isStopped", &[])? == Some(Value::I32(0)));
    agent_frame(e, 0.125)?;
    ensure!(velocity(vm)?.abs_diff_eq(Vec3::NEG_X, 1e-4));
    let command = e.layouts.new_vec3(vm, Vec3::X * 32.)?;
    invoke(vm, "set_velocity", &[command])?;
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(wall, 1e-4));
    ensure!(velocity(vm)?.abs_diff_eq(Vec3::X * 3., 1e-4));
    let command = e.layouts.new_vec3(vm, Vec3::ZERO)?;
    invoke(vm, "set_velocity", &[command])?;
    agent_frame(e, 0.125)?;
    ensure!(velocity(vm)? == Vec3::ZERO);

    let diagonal = e.layouts.new_vec3(vm, Vec3::new(0.25, 0., 0.125))?;
    invoke(vm, "Move", &[diagonal])?;
    ensure!(visual(vm)?.abs_diff_eq(wall + Vec3::Z * 0.125, 1e-4));
    // Warp writes the requested pivot even when registration fails. A
    // successful registration exposes the projected floor via nextPosition
    // before the first ordinary AI tick synchronizes the Transform.
    let warp = |vm: &mut Runtime, point: Vec3| -> Result<bool> {
        let p = e.layouts.new_vec3(vm, point)?;
        Ok(invoke(vm, "Warp", &[p])? == Some(Value::I32(1)))
    };
    let lifted = left + Vec3::Y * 4.;
    // A type change discards the crowd record. Repeating the current ID
    // preserves both a pending request and the detached simulation point.
    let original = invoke(vm, "get_agentTypeID", &[])?.context("agent type")?;
    ensure!(warp(vm, left)?);
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let p = e.layouts.new_vec3(vm, lifted + Vec3::Z)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    let request = e.layouts.new_vec3(vm, left + Vec3::Z * 2.)?;
    ensure!(invoke(vm, "SetDestination", &[request])? == Some(Value::I32(1)));
    invoke(vm, "set_agentTypeID", std::slice::from_ref(&original))?;
    ensure!(invoke(vm, "get_pathPending", &[])? == Some(Value::I32(1)));
    ensure!(simulated(vm)?.abs_diff_eq(left, 1e-4));
    invoke(vm, "set_agentTypeID", &[Value::I32(i32::MAX)])?;
    ensure!(invoke(vm, "get_agentTypeID", &[])? == Some(Value::I32(i32::MAX)));
    ensure!(invoke(vm, "get_pathPending", &[])? == Some(Value::I32(0)));
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(0)));
    ensure!(simulated(vm)?.abs_diff_eq(lifted + Vec3::Z, 1e-4));
    invoke(vm, "set_agentTypeID", &[original])?;
    ensure!(invoke(vm, "get_updatePosition", &[])? == Some(Value::I32(0)));
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(1)));
    ensure!(simulated(vm)?.abs_diff_eq(left + Vec3::Z, 1e-4));
    ensure!(visual(vm)?.abs_diff_eq(lifted + Vec3::Z, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(left + Vec3::Z, 1e-4));
    ensure!(warp(vm, lifted)?); // exceeds height, inside the default placement box
    ensure!(visual(vm)?.abs_diff_eq(lifted, 1e-4));
    ensure!(simulated(vm)?.abs_diff_eq(left, 1e-4));
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(left, 1e-4));
    invoke(vm, "set_baseOffset", &[Value::F32(0.25)])?;
    ensure!(visual(vm)?.abs_diff_eq(left + Vec3::Y * 0.25, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    ensure!(warp(vm, lifted)?);
    ensure!(simulated(vm)?.abs_diff_eq(left + Vec3::Y * 0.25, 1e-4));
    invoke(vm, "set_baseOffset", &[Value::F32(0.5)])?;
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(lifted, 1e-4));
    ensure!(simulated(vm)?.abs_diff_eq(left + Vec3::Y * 0.5, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(left + Vec3::Y * 0.5, 1e-4));
    // Moving a failed Warp back inside the placement box can register the
    // agent on the very next API call. The requested pivot is still too
    // high for the ordinary movement query. A getter must not be required
    // to make that first movement work, even under animation ownership.
    let pivot = left + Vec3::Y * 0.5;
    let step = Vec3::Z * 0.25;
    for follow in [false, true] {
        invoke(vm, "set_updatePosition", &[Value::I32(i32::from(follow))])?;
        for (method, arg) in [("Move", step), ("set_nextPosition", pivot + step)] {
            for probe in [true, false] {
                ensure!(!warp(vm, left + Vec3::Y * 12.)?);
                let p = e.layouts.new_vec3(vm, lifted)?;
                vm.invoke(move_to.clone(), &[tr.clone(), p])?;
                if probe {
                    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(1)));
                }
                let v = e.layouts.new_vec3(vm, arg)?;
                invoke(vm, method, &[v])?;
                let at = simulated(vm)?;
                ensure!(at.abs_diff_eq(pivot + step, 1e-4),
                    "{method} follow={follow} probe={probe} first movement: {at}");
                let expected = if follow { pivot + step } else { lifted };
                ensure!(visual(vm)?.abs_diff_eq(expected, 1e-4),
                    "{method} follow={follow} probe={probe} changed Transform ownership");
            }
        }
    }
    ensure!(warp(vm, pivot)?);
    let enabled = vm.find_method(go.assembly, "UnityEngine.Behaviour", "set_enabled", 1)?;
    // Disable an already detached follower. Neither changing updatePosition
    // nor moving its parent while inactive may restore the old crowd point.
    let parent = vm.new_object(&go)?;
    let _parent = vm.root(parent)?;
    vm.invoke(ctor.clone(), &[Value::Object(parent)])?;
    let parent_tr = vm.invoke(transform.clone(), &[Value::Object(parent)])?.context("agent parent")?;
    let reparent = vm.find_method(go.assembly, "UnityEngine.Transform", "SetParent", 2)?;
    let set_parent = |vm: &mut Runtime, parent: Value| -> Result<()> {
        vm.invoke(reparent.clone(), &[tr.clone(), parent, Value::I32(1)])?;
        Ok(())
    };
    set_parent(vm, parent_tr.clone())?;
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let route = e.layouts.new_vec3(vm, left + Vec3::Z * 2.)?;
    ensure!(invoke(vm, "SetDestination", std::slice::from_ref(&route))? == Some(Value::I32(1)));
    vm.invoke(enabled.clone(), &[agent.clone(), Value::I32(0)])?;
    let delta = Vec3::new(0., 0.75, 1.);
    let shift = e.layouts.new_vec3(vm, delta)?;
    vm.invoke(move_to.clone(), &[parent_tr.clone(), shift])?;
    let raised = left + Vec3::Y * 0.5 + delta;
    ensure!(simulated(vm)?.abs_diff_eq(raised, 1e-4));
    ensure!(invoke(vm, "get_pathPending", &[])? == Some(Value::I32(0)));
    ensure!(invoke(vm, "SetDestination", std::slice::from_ref(&route))? == Some(Value::I32(0)));
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    invoke(vm, "set_nextPosition", &[route])?;
    ensure!(visual(vm)?.abs_diff_eq(raised, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    vm.invoke(enabled.clone(), &[agent.clone(), Value::I32(1)])?;
    let projected = left + Vec3::Y * 0.5 + Vec3::Z;
    ensure!(simulated(vm)?.abs_diff_eq(projected, 1e-4));
    ensure!(visual(vm)?.abs_diff_eq(raised, 1e-4));
    // Effective activation changes without changing Behaviour.enabled.
    // Move the parent again, then detach from the inactive hierarchy.
    vm.invoke(active.clone(), &[Value::Object(parent), Value::I32(0)])?;
    let shift = e.layouts.new_vec3(vm, Vec3::Y)?;
    vm.invoke(move_to.clone(), &[parent_tr, shift])?;
    let raised = left + Vec3::Y * 1.5;
    ensure!(simulated(vm)?.abs_diff_eq(raised, 1e-4));
    set_parent(vm, Value::Null)?;
    ensure!(invoke(vm, "get_updatePosition", &[])? == Some(Value::I32(0)));
    ensure!(simulated(vm)?.abs_diff_eq(left + Vec3::Y * 0.5, 1e-4));
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(raised, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(left + Vec3::Y * 0.5, 1e-4));
    // A disabled component or inactive GameObject cannot register, even
    // when the requested anchor lies right above the walkable floor.
    for (method, receiver) in [(enabled, agent.clone()), (active.clone(), Value::Object(actor))] {
        vm.invoke(method.clone(), &[receiver.clone(), Value::I32(0)])?;
        let anchor = left + Vec3::Y;
        ensure!(!warp(vm, anchor)?);
        invoke(vm, "set_baseOffset", &[Value::F32(0.125)])?;
        agent_frame(e, 0.125)?;
        ensure!(visual(vm)?.abs_diff_eq(anchor, 1e-4));
        ensure!(vm.invoke(on_surface.clone(), std::slice::from_ref(&agent))? == Some(Value::I32(0)));
        vm.invoke(method, &[receiver, Value::I32(1)])?;
    }
    invoke(vm, "set_baseOffset", &[Value::F32(0.)])?;
    ensure!(warp(vm, left)?);
    let pending = e.layouts.new_vec3(vm, left + Vec3::Z * 2.)?;
    ensure!(invoke(vm, "SetDestination", std::slice::from_ref(&pending))? == Some(Value::I32(1)));
    agent_frame(e, 0.125)?;
    ensure!(invoke(vm, "get_hasPath", &[])? == Some(Value::I32(1)));
    let planned = invoke(vm, "get_path", &[])?.context("planned path")?;
    let _planned = vm.root(planned.as_object()?)?;
    let path_type = e.managed_type(vm, "UnityEngine.AI.NavMeshPath")?;
    let corners = vm.find_method(path_type.assembly, "UnityEngine.AI.NavMeshPath", "get_corners", 0)?;
    let copied = vm.invoke(corners, std::slice::from_ref(&planned))?.context("copied corners")?;
    let points = vm.array_values(&copied)?;
    let first = e.layouts.vec3(vm, points.first().context("missing copied start")?)?;
    ensure!(first.abs_diff_eq(simulated(vm)?, 1e-4) && first.distance(left) > 0.01);
    ensure!(invoke(vm, "SetDestination", &[pending])? == Some(Value::I32(1)));
    invoke(vm, "set_isStopped", &[Value::I32(1)])?;
    let command = e.layouts.new_vec3(vm, Vec3::X * 2.)?;
    invoke(vm, "set_velocity", &[command])?;
    let area = [Value::I32(0)];
    let original = invoke(vm, "GetAreaCost", &area)?.context("initial area cost")?;
    invoke(vm, "SetAreaCost", &[Value::I32(0), Value::F32(0.5)])?;
    ensure!(invoke(vm, "GetAreaCost", &area)? == Some(Value::F32(0.5)));
    ensure!(invoke(vm, "GetAreaCost", &[Value::I32(32)])? == Some(Value::F32(0.)));
    let far = left + Vec3::Y * 12.;
    ensure!(!warp(vm, far)?);
    invoke(vm, "SetAreaCost", &[Value::I32(0), Value::F32(3.)])?;
    ensure!(invoke(vm, "GetAreaCost", &area)? == Some(Value::F32(0.)));
    ensure!(visual(vm)?.abs_diff_eq(far, 1e-4) && simulated(vm)?.abs_diff_eq(far, 1e-4));
    for prop in ["get_hasPath", "get_pathPending", "get_isStopped", "get_isOnNavMesh"] {
        ensure!(invoke(vm, prop, &[])? == Some(Value::I32(0)), "Warp retained {prop}");
    }
    ensure!(velocity(vm)? == Vec3::ZERO);
    // A small agent's vertical search half-extent is 15 * radius.
    // A failed registration must not revert to the 2 m height test.
    invoke(vm, "set_radius", &[Value::F32(0.05)])?;
    let above = left + Vec3::Y;
    ensure!(!warp(vm, above)?);
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(0)));
    let destination = invoke(vm, "get_destination", &[])?.context("unbound destination")?;
    ensure!(e.layouts.vec3(vm, &destination)? == Vec3::splat(f32::INFINITY));
    ensure!(invoke(vm, "get_pathStatus", &[])? == Some(Value::I32(2)));
    ensure!(invoke(vm, "get_remainingDistance", &[])? == Some(Value::F32(f32::INFINITY)));
    ensure!(invoke(vm, "SetPath", std::slice::from_ref(&planned))? == Some(Value::I32(0)));
    let target = e.layouts.new_vec3(vm, left + Vec3::Z)?;
    ensure!(invoke(vm, "CalculatePath", &[target, planned])? == Some(Value::I32(0)));
    let across = e.layouts.new_vec3(vm, Vec3::new(3., 0., 0.))?;
    for (name, mut args) in [
        ("Raycast", vec![across]),
        ("FindClosestEdge", vec![]),
        ("SamplePathPosition", vec![Value::I32(-1), Value::F32(1.)]),
    ] {
        args.push(Value::ByRef(out.clone()));
        ensure!(invoke(vm, name, &args)? == Some(Value::I32(0)));
        let preserved = vm.read_byref(&out)?;
        let point = crate::native::bind::extras::get_field(vm, &preserved, "m_Position")?;
        ensure!(e.layouts.vec3(vm, &point)? == wall, "{name} overwrote the previous hit");
    }
    invoke(vm, "set_isStopped", &[Value::I32(1)])?;
    ensure!(invoke(vm, "get_isStopped", &[])? == Some(Value::I32(0)));
    let command = e.layouts.new_vec3(vm, Vec3::Z * 2.)?;
    invoke(vm, "set_velocity", &[command])?;
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let p = e.layouts.new_vec3(vm, left)?;
    invoke(vm, "set_nextPosition", &[p])?;
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    let delta = e.layouts.new_vec3(vm, Vec3::X * 0.25)?;
    invoke(vm, "Move", &[delta])?;
    ensure!(simulated(vm)?.abs_diff_eq(above, 1e-4));
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(0)));
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(above, 1e-4));
    // Relocating a failed component must perform a fresh registration,
    // not accept any point within the much larger path height.
    let shifted = above + Vec3::Z * 0.125;
    let p = e.layouts.new_vec3(vm, shifted)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(0)));
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(shifted, 1e-4));
    let aid = e.world()?.id(&agent)?;
    let crowd_size = || crate::native::bind::nav_settings::test_hooks::agent_dimensions(e, aid);
    ensure!(crowd_size()?.is_none(), "failed agent leaked into the avoidance snapshot");
    // Only when the pivot lies inside the 0.75 vertical half-extent
    // can a following agent publish the walkable floor again.
    let p = e.layouts.new_vec3(vm, left + Vec3::Y * 0.5)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    agent_frame(e, 0.125)?;
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(1)));
    ensure!(invoke(vm, "GetAreaCost", &area)? == Some(original));
    ensure!(invoke(vm, "get_isStopped", &[])? == Some(Value::I32(0)));
    ensure!(velocity(vm)? == Vec3::ZERO, "unbound velocity command leaked into registration");
    ensure!(visual(vm)?.abs_diff_eq(left, 1e-4));
    ensure!(warp(vm, left + Vec3::Y * 0.5)?);
    ensure!(simulated(vm)?.abs_diff_eq(left, 1e-4));
    // World scale affects the physical cylinder, never the public fields.
    let resize = vm.find_method(go.assembly, "UnityEngine.Transform", "set_localScale", 1)?;
    for (size, expected) in [
        (Vec3::new(-2., 3., 4.), (0.20, 6.)),
        (Vec3::new(-5., 0.5, 2.), (0.25, 1.)),
        (Vec3::ONE, (0.05, 2.)),
    ] {
        let scale = e.layouts.new_vec3(vm, size)?;
        vm.invoke(resize.clone(), &[tr.clone(), scale])?;
        let (r, h) = crowd_size()?.context("agent missing from crowd")?;
        ensure!((r - expected.0).abs() < 1e-4 && (h - expected.1).abs() < 1e-4, "{r} {h}");
        ensure!(invoke(vm, "get_radius", &[])? == Some(Value::F32(0.05)));
    }
    invoke(vm, "set_radius", &[Value::F32(0.5)])?;
    ensure!(warp(vm, left)?);
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(left, 1e-4) && velocity(vm)? == Vec3::ZERO);
    // Follow a computed detour to completion, not just a valid corner list.
    let origin = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 0.))?;
    let end = Vec3::new(3., 0., 0.);
    let target = e.layouts.new_vec3(vm, end)?;
    ensure!(invoke(vm, "Warp", &[origin])? == Some(Value::I32(1)));
    ensure!(invoke(vm, "SetDestination", &[target])? == Some(Value::I32(1)));
    let mut furthest_z = 0f32;
    for _ in 0..600 {
        agent_frame(e, 1. / 60.)?;
        let pos = visual(vm)?;
        ensure!(pos.x.abs() >= 0.5 || pos.z.abs() >= 3., "inside obstacle: {pos}");
        furthest_z = furthest_z.max(pos.z.abs());
        if pos.with_y(0.).distance(end) < 0.01 {
            break;
        }
    }
    let final_pos = visual(vm)?;
    let next_corner = invoke(vm, "get_steeringTarget", &[])?.context("next corner")?;
    ensure!(furthest_z > 3. && final_pos.with_y(0.).distance(end) < 0.01,
        "agent stopped at {final_pos}, max |z| {furthest_z}, velocity {}, target {}",
        velocity(vm)?, e.layouts.vec3(vm, &next_corner)?);

    // A stationary high-priority neighbour in the same open area.
    // Both desiredVelocity and steering must see its position before either
    // agent advances. Exercise the actual component accessors, not a fake path.
    for (key, expected) in [
        ("get_speed", Value::F32(3.5)), ("get_angularSpeed", Value::F32(120.)),
        ("get_acceleration", Value::F32(8.)), ("get_radius", Value::F32(0.5)),
        ("get_height", Value::F32(2.)), ("get_avoidancePriority", Value::I32(50)),
        ("get_obstacleAvoidanceType", Value::I32(4)),
    ] {
        ensure!(invoke(vm, key, &[])? == Some(expected), "NavMeshAgent {key}");
    }
    let neighbour = crate::native::bind::core::create_game_object(e, vm, None, "neighbour", false)?;
    let nt = e.world()?.transform_of(neighbour)?;
    e.world()?.set_world_position(nt, Vec3::new(-3.,0.,0.))?;
    let nid = crate::native::bind::core::add_component(e, vm, neighbour, &ty)?;
    let other = e.world()?.wrapper(nid)?;
    let priority = vm.find_method(ty.assembly,"UnityEngine.AI.NavMeshAgent","set_avoidancePriority",1)?;
    let run = |vm: &mut Runtime, p, q, manual| -> Result<Vec3> {
        vm.invoke(priority.clone(), &[other.clone(), Value::I32(p)])?;
        invoke(vm, "set_obstacleAvoidanceType", &[Value::I32(q)])?;
        let start = e.layouts.new_vec3(vm, Vec3::new(-3., 0., -2.))?;
        let end = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 2.))?;
        ensure!(invoke(vm, "Warp", &[start])? == Some(Value::I32(1)));
        ensure!(invoke(vm, "SetDestination", &[end])? == Some(Value::I32(1)));
        if manual {
            let vel = e.layouts.new_vec3(vm, Vec3::Z * 2.)?;
            invoke(vm, "set_velocity", &[vel])?;
        }
        agent_frame(e, 1./60.)?;
        let wanted = invoke(vm,"get_desiredVelocity",&[])?.context("desired velocity")?;
        Ok(e.layouts.vec3(vm,&wanted)?)
    };
    let steer = run(vm, 0, 4, false)?;
    ensure!(steer.x.abs() > 0.01 && steer.z > 0., "avoidance {steer}");
    ensure!(steer.x * velocity(vm)?.x > 0.);
    ensure!(run(vm, 99, 4, false)?.abs_diff_eq(Vec3::Z * 3.5,1e-4));
    ensure!(run(vm, 0, 0, false)?.abs_diff_eq(Vec3::Z * 3.5,1e-4));
    ensure!(run(vm, 0, 4, true)?.abs_diff_eq(Vec3::Z * 2.,1e-4));
    ensure!(velocity(vm)?.abs_diff_eq(Vec3::Z * 2.,1e-4));
    let disable = vm.find_method(go.assembly, "UnityEngine.GameObject", "SetActive", 1)?;
    let obj = e.world()?.wrapper(neighbour)?;
    vm.invoke(disable, &[obj,Value::I32(0)])?;
    ensure!(run(vm, 0, 4, false)?.abs_diff_eq(Vec3::Z * 3.5,1e-4));
    verify_local_obstacle(e, vm, |vm| Ok((run(vm, 0, 4, false)?, velocity(vm)?)))?;

    // Install the same surface vertically. Its local +Z points down in
    // world space. World-Y steering or a global Y offset will fail here.
    let nav = e.managed_type(vm, "UnityEngine.AI.NavMesh")?;
    let register = vm.find_method(nav.assembly, "UnityEngine.AI.NavMesh", "AddNavMeshData", 3)?;
    let origin = Vec3::Y * 12.;
    let rotation = glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let p = e.layouts.new_vec3(vm, origin)?;
    let q = e.layouts.new_quat(vm, rotation)?;
    let wall_args = [surface_data, p, q];
    let extra = vm.invoke(register.clone(), &wall_args)?.context("rotated mesh")?;
    let extra_box = vm.box_value(extra, &instance_ty)?.as_object()?;
    let _extra = vm.root(extra_box)?;
    let scale = vm.find_method(go.assembly, "UnityEngine.Transform", "set_localScale", 1)?;
    let sizes = e.layouts.new_vec3(vm, Vec3::new(1., 2., 1.))?;
    vm.invoke(scale.clone(), &[tr.clone(), sizes])?;
    let rot = vm.find_method(go.assembly, "UnityEngine.Transform", "get_rotation", 0)?;
    let axis = |vm: &mut Runtime| -> Result<Vec3> {
        let q = vm.invoke(rot.clone(), std::slice::from_ref(&tr))?.context("rotation")?;
        Ok(e.layouts.quat(vm, &q)? * Vec3::Y)
    };
    ensure!(invoke(vm, "get_updateUpAxis", &[])? == Some(Value::I32(1)));
    invoke(vm, "set_updateRotation", &[Value::I32(0)])?;
    invoke(vm, "set_updateUpAxis", &[Value::I32(0)])?;
    let anchor = origin + rotation * Vec3::new(-3., 0., -1.);
    let point = e.layouts.new_vec3(vm, anchor)?;
    ensure!(invoke(vm, "Warp", std::slice::from_ref(&point))? == Some(Value::I32(1)));
    agent_frame(e, 0.02)?;
    let foot = visual(vm)?;
    ensure!(axis(vm)?.abs_diff_eq(Vec3::Y, 1e-4));
    invoke(vm, "set_updateUpAxis", &[Value::I32(1)])?;
    invoke(vm, "set_baseOffset", &[Value::F32(0.25)])?;
    agent_frame(e, 0.02)?;
    let pivot = foot + Vec3::Z * 0.5;
    ensure!(axis(vm)?.abs_diff_eq(Vec3::Z, 1e-4));
    ensure!(visual(vm)?.abs_diff_eq(pivot, 1e-4), "pivot {} expected {pivot}", visual(vm)?);
    ensure!(simulated(vm)?.abs_diff_eq(pivot, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let dest = e.layouts.new_vec3(vm, pivot - Vec3::Y * 0.5)?;
    invoke(vm, "set_nextPosition", &[dest])?;
    ensure!(simulated(vm)?.abs_diff_eq(pivot - Vec3::Y * 0.5, 1e-4));
    let goal = e.layouts.new_vec3(vm, anchor - Vec3::Y * 2.)?;
    ensure!(invoke(vm, "SetDestination", &[goal])? == Some(Value::I32(1)));
    for _ in 0..60 { agent_frame(e, 1. / 60.)?; }
    ensure!(visual(vm)?.abs_diff_eq(pivot, 1e-4));
    ensure!(simulated(vm)?.abs_diff_eq(pivot - Vec3::Y * 2., 0.01), "vertical path {}", simulated(vm)?);
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(simulated(vm)?, 1e-4));

    // At scale 2 the 1.5 m offset lifts the pivot 3 m along +Z. Looking
    // up the mesh there with the agent's 2 m height cannot find the foot.
    ensure!(warp(vm, pivot)?);
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    invoke(vm, "set_baseOffset", &[Value::F32(1.5)])?;
    let high = foot + Vec3::Z * 3.;
    ensure!(visual(vm)?.abs_diff_eq(pivot, 1e-4));
    ensure!(simulated(vm)?.abs_diff_eq(high, 1e-4));
    let check = |vm: &mut Runtime, expected: Vec3, phase: &str| -> Result<()> {
        ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(1)), "{phase}: lost wall");
        let (p, n) = (visual(vm)?, simulated(vm)?);
        ensure!(p.abs_diff_eq(expected, 1e-4) && n.abs_diff_eq(expected, 1e-4),
            "{phase}: pivot {p}, next {n}, expected {expected}");
        Ok(())
    };
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    check(vm, high, "resume following")?;
    let delta = e.layouts.new_vec3(vm, -Vec3::Y * 0.25)?;
    invoke(vm, "Move", &[delta])?;
    check(vm, high - Vec3::Y * 0.25, "Move")?;
    let goal = high - Vec3::Y * 0.5;
    let p = e.layouts.new_vec3(vm, goal)?;
    invoke(vm, "set_nextPosition", &[p])?;
    check(vm, goal, "nextPosition")?;
    agent_frame(e, 0.125)?;
    check(vm, goal, "idle AI update")?;
    // The published floor must not hide an intervening script write.
    let shifted = goal + Vec3::X * 0.25;
    let p = e.layouts.new_vec3(vm, shifted)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    check(vm, shifted, "external Transform")?;
    agent_frame(e, 0.125)?;
    check(vm, shifted, "AI update after external Transform")?;
    let remove = vm.find_method(instance_ty.assembly, "UnityEngine.AI.NavMeshDataInstance", "Remove", 0)?;
    vm.invoke(remove.clone(), &[Value::ByRef(ManagedByRef::Boxed(extra_box))])?;
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(0)));
    agent_frame(e, 0.125)?;
    ensure!(visual(vm)?.abs_diff_eq(shifted, 1e-4));

    // Repeat with script ownership. While the wall exists, nextPosition
    // remains on the wall. Once the AI update loses that surface, neither
    // the getter nor resuming synchronization may reuse the old floor.
    let wall = vm.invoke(register, &wall_args)?.context("restored wall")?;
    let wall_box = vm.box_value(wall, &instance_ty)?.as_object()?;
    let _wall = vm.root(wall_box)?;
    ensure!(warp(vm, shifted)?);
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let scripted = shifted + Vec3::Y * 2.;
    let p = e.layouts.new_vec3(vm, scripted)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    ensure!(simulated(vm)?.abs_diff_eq(shifted, 1e-4));
    ensure!(visual(vm)?.abs_diff_eq(scripted, 1e-4));
    vm.invoke(remove, &[Value::ByRef(ManagedByRef::Boxed(wall_box))])?;
    agent_frame(e, 0.125)?;
    ensure!(invoke(vm, "get_isOnNavMesh", &[])? == Some(Value::I32(0)));
    ensure!(simulated(vm)?.abs_diff_eq(scripted, 1e-4), "lost wall retained a simulated floor");
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(scripted, 1e-4), "resuming followed the removed wall");
    ensure!(simulated(vm)?.abs_diff_eq(scripted, 1e-4));

    // Local Y starts horizontal (scale 1) and becomes vertical (scale 2)
    // under the same parent. The pivot must use the new scale immediately.
    let parent = vm.new_object(&go)?;
    let _parent = vm.root(parent)?;
    vm.invoke(ctor, &[Value::Object(parent)])?;
    let parent_tr = vm.invoke(transform, &[Value::Object(parent)])?.context("parent transform")?;
    let sizes = e.layouts.new_vec3(vm, Vec3::new(1., 2., 1.))?;
    vm.invoke(scale.clone(), &[parent_tr.clone(), sizes])?;
    let unit = e.layouts.new_vec3(vm, Vec3::ONE)?;
    vm.invoke(scale, &[tr.clone(), unit])?;
    let attach = vm.find_method(go.assembly, "UnityEngine.Transform", "SetParent", 2)?;
    vm.invoke(attach, &[tr.clone(), parent_tr, Value::I32(0)])?;
    let rotate = vm.find_method(go.assembly, "UnityEngine.Transform", "set_localRotation", 1)?;
    let tilt = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    for speed in [0., 2.] {
        invoke(vm, "set_updateUpAxis", &[Value::I32(0)])?;
        invoke(vm, "set_baseOffset", &[Value::F32(0.)])?;
        let q = e.layouts.new_quat(vm, tilt)?;
        vm.invoke(rotate.clone(), &[tr.clone(), q])?;
        let start = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 0.))?;
        ensure!(invoke(vm, "Warp", &[start])? == Some(Value::I32(1)));
        ensure!(visual(vm)?.abs_diff_eq(Vec3::new(-3., 0., 0.), 1e-4));
        let floor = simulated(vm)?;
        invoke(vm, "set_baseOffset", &[Value::F32(0.25)])?;
        ensure!(visual(vm)?.abs_diff_eq(floor - Vec3::X * 0.25, 1e-4));
        ensure!(simulated(vm)?.abs_diff_eq(floor + Vec3::Y * 0.25, 1e-4));
        agent_frame(e, 0.125)?;
        ensure!(axis(vm)?.abs_diff_eq(Vec3::NEG_X, 1e-4));
        ensure!(visual(vm)?.abs_diff_eq(floor + Vec3::Y * 0.25, 1e-4));
        invoke(vm, "set_updateUpAxis", &[Value::I32(1)])?;
        let command = e.layouts.new_vec3(vm, Vec3::X * speed)?;
        invoke(vm, "set_velocity", &[command])?;
        agent_frame(e, 0.125)?;
        let expected = floor + Vec3::new(speed * 0.125, 0.5, 0.);
        ensure!(axis(vm)?.abs_diff_eq(Vec3::Y, 1e-4));
        let q = vm.invoke(rot.clone(), std::slice::from_ref(&tr))?.context("aligned rotation")?;
        ensure!((e.layouts.quat(vm, &q)? * Vec3::Z).abs_diff_eq(Vec3::Z, 1e-4), "yaw disabled");
        ensure!(visual(vm)?.abs_diff_eq(expected, 1e-4), "first pivot {} expected {expected}", visual(vm)?);
        ensure!(simulated(vm)?.abs_diff_eq(expected, 1e-4));
        let stop = e.layouts.new_vec3(vm, Vec3::ZERO)?;
        invoke(vm, "set_velocity", &[stop])?;
        agent_frame(e, 0.125)?;
        ensure!(visual(vm)?.abs_diff_eq(expected, 1e-4), "second pivot {}", visual(vm)?);
    }
    // Axis alignment remains independent of both yaw and position following.
    let pivot = visual(vm)?;
    invoke(vm, "set_updatePosition", &[Value::I32(0)])?;
    let q = e.layouts.new_quat(vm, tilt)?;
    vm.invoke(rotate, &[tr.clone(), q])?;
    let p = e.layouts.new_vec3(vm, scripted)?;
    vm.invoke(move_to.clone(), &[tr.clone(), p])?;
    agent_frame(e, 0.125)?;
    ensure!(axis(vm)?.abs_diff_eq(Vec3::Y, 1e-4));
    ensure!(visual(vm)?.abs_diff_eq(scripted, 1e-4));
    ensure!(simulated(vm)?.abs_diff_eq(pivot, 1e-4));
    invoke(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(visual(vm)?.abs_diff_eq(pivot, 1e-4));

    let outside = e.layouts.new_vec3(vm, Vec3::splat(99.))?;
    vm.invoke(move_to, &[tr, outside])?;
    ensure!(vm.invoke(on_surface, std::slice::from_ref(&agent))? == Some(Value::I32(0)));
    ensure!(vm.invoke(owner, std::slice::from_ref(&agent))? == Some(Value::Null));
    Ok(())
}

/// Reuse the open lane at x = -3 after disabling the neighbouring agent.
/// Each trial warps the same agent and requests the same uncarved path.
fn verify_local_obstacle(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    trial: impl Fn(&mut Runtime) -> Result<(glam::Vec3, glam::Vec3)>,
) -> Result<()> {
    use crysirror_dotnet::clr::metadata::Constant;
    use glam::Vec3;
    const OBSTACLE: &str = "UnityEngine.AI.NavMeshObstacle";
    let ty = e.managed_type(vm, OBSTACLE)?;
    let shapes = e.managed_type(vm, "UnityEngine.AI.NavMeshObstacleShape")?;
    let shape = |name: &str| -> Result<Value> {
        let asm = vm.assembly(shapes.assembly)?;
        let field = asm.type_def(shapes.token)?.fields.iter()
            .filter_map(|&token| asm.field(token).ok())
            .find(|f| f.name == name)
            .with_context(|| format!("missing NavMeshObstacleShape.{name}"))?;
        let Some(Constant::I4(n)) = &field.constant else {
            anyhow::bail!("NavMeshObstacleShape.{name} is not an Int32 literal")
        };
        Ok(Value::I32(*n))
    };
    let (box_shape, capsule) = (shape("Box")?, shape("Capsule")?);
    let go = e.managed_type(vm, "UnityEngine.GameObject")?;
    let add = vm.find_method(go.assembly, "UnityEngine.GameObject", "AddComponent", 1)?;
    let transform = vm.find_method(go.assembly, "UnityEngine.GameObject", "get_transform", 0)?;
    let position = vm.find_method(go.assembly, "UnityEngine.Transform", "set_position", 1)?;
    let enable = vm.find_method(go.assembly, "UnityEngine.Behaviour", "set_enabled", 1)?;
    let id = crate::native::bind::core::create_game_object(e, vm, None, "local avoidance", false)?;
    let checked = (|| -> Result<()> {
        let object = e.world()?.wrapper(id)?;
        let tr = vm.invoke(transform, std::slice::from_ref(&object))?.context("obstacle transform")?;
        let p = e.layouts.new_vec3(vm, Vec3::new(-1.5, 0., 0.))?;
        vm.invoke(position, &[tr, p])?;
        let kind = vm.type_object(&ty)?;
        let obstacle = vm.invoke(add, &[object, Value::Object(kind)])?.context("obstacle")?;
        let _root = vm.root(obstacle.as_object()?)?;
        let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> Result<Option<Value>> {
            let method = vm.find_method(ty.assembly, OBSTACLE, name, args.len())?;
            let mut values = vec![obstacle.clone()];
            values.extend_from_slice(args);
            Ok(vm.invoke(method, &values)?)
        };
        let vector = |vm: &mut Runtime, name: &str, expected: Vec3| -> Result<()> {
            let v = call(vm, &format!("get_{name}"), &[])?.context("obstacle vector")?;
            let actual = e.layouts.vec3(vm, &v)?;
            ensure!(actual.abs_diff_eq(expected, 1e-5), "obstacle {name}: {actual} vs {expected}");
            Ok(())
        };
        call(vm, "set_carving", &[Value::I32(0)])?;
        ensure!(call(vm, "get_carving", &[])? == Some(Value::I32(0)));
        call(vm, "set_shape", std::slice::from_ref(&box_shape))?;
        ensure!(call(vm, "get_shape", &[])? == Some(box_shape.clone()));
        let center = Vec3::new(-1.5, 1., 0.125);
        let speed = Vec3::new(0.25, -0.5, 0.75);
        let size = Vec3::new(0.75, 2.25, 1.25);
        for (name, v) in [("size", size), ("center", center), ("velocity", speed)] {
            let arg = e.layouts.new_vec3(vm, v)?;
            call(vm, &format!("set_{name}"), &[arg])?;
        }
        for (name, v) in [("size", size), ("center", center), ("velocity", speed)] {
            vector(vm, name, v)?;
        }
        call(vm, "set_shape", std::slice::from_ref(&box_shape))?;
        vector(vm, "center", center)?;
        vector(vm, "size", size)?;
        call(vm, "set_shape", std::slice::from_ref(&capsule))?;
        ensure!(call(vm, "get_shape", &[])? == Some(capsule));
        vector(vm, "center", Vec3::ZERO)?;
        vector(vm, "size", Vec3::new(1., 2., 1.))?;
        call(vm, "set_radius", &[Value::F32(-1.)])?;
        call(vm, "set_height", &[Value::F32(0.)])?;
        ensure!(call(vm, "get_radius", &[])? == Some(Value::F32(1e-5)));
        ensure!(call(vm, "get_height", &[])? == Some(Value::F32(5e-6)));
        call(vm, "set_radius", &[Value::F32(0.5)])?;
        call(vm, "set_height", &[Value::F32(2.)])?;
        ensure!(call(vm, "get_radius", &[])? == Some(Value::F32(0.5)));
        ensure!(call(vm, "get_height", &[])? == Some(Value::F32(1.)));
        vector(vm, "size", Vec3::new(1., 2., 1.))?;
        let local_center = e.layouts.new_vec3(vm, center)?;
        call(vm, "set_center", &[local_center])?;
        vector(vm, "center", center)?;
        let zero = e.layouts.new_vec3(vm, Vec3::ZERO)?;
        call(vm, "set_velocity", &[zero])?;
        for enabled in [false, true, false] {
            vm.invoke(enable.clone(), &[obstacle.clone(), Value::I32(i32::from(enabled))])?;
            let (wanted, actual) = trial(vm)?;
            if enabled {
                ensure!(wanted.z > 0. && wanted.x.abs() > 0.01 && actual.x * wanted.x > 0.,
                    "obstacle failed to steer: wanted {wanted}, actual {actual}");
            } else {
                ensure!(wanted.abs_diff_eq(Vec3::Z * 3.5, 1e-4) && actual.x.abs() < 1e-4,
                    "disabled obstacle affected motion: wanted {wanted}, actual {actual}");
            }
        }
        // The global query topology changes only on AI updates. A second
        // unchanged tick should not invalidate polygon IDs again.
        use crate::native::bind::nav_settings::{agent_frame, test_hooks};
        let probe = Vec3::new(-3., 0., 0.);
        let walkable = || -> Result<bool> {
            Ok(test_hooks::project(e, probe, 0.2, None, u32::MAX)?.is_some())
        };
        let base = test_hooks::polygon_keys(e)?;
        ensure!(walkable()?);
        call(vm, "set_carving", &[Value::I32(1)])?;
        call(vm, "set_carveOnlyStationary", &[Value::I32(0)])?;
        vm.invoke(enable.clone(), &[obstacle.clone(), Value::I32(1)])?;
        ensure!(walkable()?);
        agent_frame(e, 1./60.)?;
        let cut = test_hooks::polygon_keys(e)?;
        ensure!(!walkable()? && cut != base, "carving must invalidate the old polygon ID");
        agent_frame(e, 1./60.)?;
        ensure!(cut == test_hooks::polygon_keys(e)?);
        vm.invoke(enable, &[obstacle.clone(), Value::I32(0)])?;
        agent_frame(e, 1./60.)?;
        let restored = test_hooks::polygon_keys(e)?;
        ensure!(walkable()? && restored != cut && restored != base);

        // Explicit fitting and a shape change use the same local renderer
        // bounds on this translated object, including while disabled.
        let mesh_renderer = e.managed_type(vm, "UnityEngine.MeshRenderer")?;
        let renderer = crate::native::bind::core::add_component(e, vm, id, &mesh_renderer)?;
        crate::native::bind::renderer::override_bounds(
            e,
            renderer,
            false,
            Some((Vec3::new(0.2502, 0.1249, -0.1253), Vec3::new(0.125, 1.5, 0.75))),
        )?;
        call(vm, "FitExtents", &[])?;
        vector(vm, "center", Vec3::new(0.25, 0.125, -0.125))?;
        vector(vm, "size", Vec3::new(1.5, 3., 1.5))?;
        call(vm, "set_shape", &[box_shape])?;
        vector(vm, "size", Vec3::new(0.25, 3., 1.5))?;
        Ok(())
    })();
    crate::native::lifecycle::destroy_now(e, vm, id)?;
    checked
}

pub(super) fn verify_markup_root(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    transform: &Value,
) -> Result<()> {
    use crysirror_dotnet::clr::value::ManagedByRef;
    let ty = e.managed_type(vm, "UnityEngine.AI.NavMeshBuildMarkup")?;
    let default = vm.default_value(&ty)?;
    let boxed = vm.box_value(default, &ty)?.as_object()?;
    let _root = vm.root(boxed)?;
    let this = Value::ByRef(ManagedByRef::Boxed(boxed));
    let getter = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshBuildMarkup",
        "get_root",
        0,
    )?;
    let setter = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshBuildMarkup",
        "set_root",
        1,
    )?;
    for expected in [Value::Null, transform.clone(), Value::Null] {
        vm.invoke(setter.clone(), &[this.clone(), expected.clone()])?;
        ensure!(vm.invoke(getter.clone(), std::slice::from_ref(&this))? == Some(expected));
    }
    Ok(())
}

pub(super) fn verify_runtime_links(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    id: i32,
    settings: &crate::navmesh::build::Settings,
    instance: Value,
    asset: Value,
) -> Result<()> {
    use crate::navmesh::build::build;
    use crysirror_dotnet::clr::value::ManagedByRef;
    use glam::Vec3;
    // Three islands; each eight-metre gap needs an explicit link.
    let mut triangles = Vec::new();
    for x in [-6., 6., 18.] {
        let p = [
            Vec3::new(x - 2., 0., -2.),
            Vec3::new(x - 2., 0., 2.),
            Vec3::new(x + 2., 0., 2.),
            Vec3::new(x + 2., 0., -2.),
        ];
        triangles.extend([([p[0], p[1], p[2]], 0), ([p[0], p[2], p[3]], 0)]);
    }
    let surface = build(
        &triangles,
        &[],
        (Vec3::splat(-10.), Vec3::new(21., 10., 10.)),
        settings,
    );
    crate::native::bind::nav_settings::test_hooks::replace_surface(e, id, surface)?;
    let nav = e.managed_type(vm, "UnityEngine.AI.NavMesh")?;
    let ty = e.managed_type(vm, "UnityEngine.AI.NavMeshLinkData")?;
    let default = vm.default_value(&ty)?;
    let link = vm.box_value(default, &ty)?.as_object()?;
    let _link = vm.root(link)?;
    let address = ManagedByRef::Boxed(link);
    let this = Value::ByRef(address.clone());
    let start = e.layouts.new_vec3(vm, Vec3::new(-6., 0., 0.))?;
    let end = e.layouts.new_vec3(vm, Vec3::new(6., 0., 0.))?;
    for (name, value) in [
        ("set_startPosition", start.clone()),
        ("set_endPosition", end.clone()),
        ("set_area", Value::I32(3)),
        ("set_bidirectional", Value::I32(0)),
    ] {
        let setter = vm.find_method(ty.assembly, "UnityEngine.AI.NavMeshLinkData", name, 1)?;
        vm.invoke(setter, &[this.clone(), value])?;
    }
    let add = vm.find_method(nav.assembly, "UnityEngine.AI.NavMesh", "AddLink", 1)?;
    let data = vm.read_byref(&address)?;
    let handle = vm.invoke(add.clone(), &[data])?.context("link instance")?;
    let link_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshLinkInstance")?;
    let boxed = vm.box_value(handle, &link_ty)?.as_object()?;
    let _handle = vm.root(boxed)?;
    let handle = Value::ByRef(ManagedByRef::Boxed(boxed));
    let valid = vm.find_method(
        link_ty.assembly,
        "UnityEngine.AI.NavMeshLinkInstance",
        "get_valid",
        0,
    )?;
    ensure!(vm.invoke(valid.clone(), std::slice::from_ref(&handle))? == Some(Value::I32(1)));
    let path_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshPath")?;
    let v3 = e.managed_type(vm, "UnityEngine.Vector3")?;
    let int = vm.builtin("System.Int32");
    let query = vm.find_method_by_signature(
        &nav,
        "CalculatePath",
        &[v3.clone(), v3, int, path_ty.clone()],
    )?;
    let status = vm.find_method(
        path_ty.assembly,
        "UnityEngine.AI.NavMeshPath",
        "get_status",
        0,
    )?;
    let path = Value::Object(vm.new_object(&path_ty)?);
    let _path = vm.root(path.as_object()?)?;
    let ctor = vm.find_method(path_ty.assembly, "UnityEngine.AI.NavMeshPath", ".ctor", 0)?;
    vm.invoke(ctor, std::slice::from_ref(&path))?;
    let query_status = |vm: &mut Runtime, from: &Value, to: &Value, mask: i32| -> Result<i32> {
        vm.invoke(
            query.clone(),
            &[from.clone(), to.clone(), Value::I32(mask), path.clone()],
        )?;
        Ok(vm
            .invoke(status.clone(), std::slice::from_ref(&path))?
            .context("path status")?
            .as_i32()?)
    };
    ensure!(query_status(vm, &start, &end, -1)? == 0, "one-way forward");
    ensure!(query_status(vm, &end, &start, -1)? == 1, "one-way reverse");
    ensure!(
        query_status(vm, &start, &end, 1)? == 1,
        "link area excluded"
    );
    verify_agent_link_traversal(e, vm, &handle, &start, &end)?;
    let remove = vm.find_method(
        link_ty.assembly,
        "UnityEngine.AI.NavMeshLinkInstance",
        "Remove",
        0,
    )?;
    vm.invoke(remove, std::slice::from_ref(&handle))?;
    ensure!(vm.invoke(valid.clone(), std::slice::from_ref(&handle))? == Some(Value::I32(0)));
    ensure!(query_status(vm, &start, &end, -1)? == 1);
    verify_component_link(e, vm, &start, &end, &query_status)?;
    let setter = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshLinkData",
        "set_bidirectional",
        1,
    )?;
    vm.invoke(setter, &[this.clone(), Value::I32(1)])?;
    let data = vm.read_byref(&address)?;
    let handle = vm.invoke(add.clone(), &[data])?.context("two-way link")?;
    let boxed = vm.box_value(handle, &link_ty)?.as_object()?;
    let _handle = vm.root(boxed)?;
    let handle = Value::ByRef(ManagedByRef::Boxed(boxed));
    ensure!(query_status(vm, &end, &start, -1)? == 0, "two-way reverse");
    let far = e.layouts.new_vec3(vm, Vec3::new(18., 0., 0.))?;
    let start_pos = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshLinkData",
        "set_startPosition",
        1,
    )?;
    let end_pos = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshLinkData",
        "set_endPosition",
        1,
    )?;
    vm.invoke(start_pos.clone(), &[this.clone(), end.clone()])?;
    vm.invoke(end_pos, &[this.clone(), far.clone()])?;
    let data = vm.read_byref(&address)?;
    vm.invoke(add.clone(), &[data])?;
    ensure!(
        query_status(vm, &start, &far, -1)? == 0,
        "path crosses two gaps"
    );
    // A direct shortcut competes with those links. At cost 10 the path
    // crosses the middle island. At cost 0.5 it uses the direct shortcut.
    let get = vm.find_method(
        path_ty.assembly,
        "UnityEngine.AI.NavMeshPath",
        "get_corners",
        0,
    )?;
    let price = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshLinkData",
        "set_costModifier",
        1,
    )?;
    vm.invoke(start_pos, &[this.clone(), start.clone()])?;
    for (cost, via_middle) in [(10., true), (0.5, false)] {
        vm.invoke(price.clone(), &[this.clone(), Value::F32(cost)])?;
        let link = vm.read_byref(&address)?;
        vm.invoke(add.clone(), &[link])?;
        ensure!(query_status(vm, &start, &far, -1)? == 0);
        let points = vm
            .invoke(get.clone(), std::slice::from_ref(&path))?
            .context("link route corners")?;
        let mut middle = false;
        for point in vm.array_values(&points)? {
            middle |= (e.layouts.vec3(vm, &point)?.x - 6.).abs() < 0.5;
        }
        ensure!(
            middle == via_middle,
            "shortcut price {cost}, middle island {middle}"
        );
    }
    if let Ok(clear) = vm.find_method(
        nav.assembly,
        "UnityEngine.AI.NavMesh",
        "RemoveAllNavMeshData",
        0,
    ) {
        let instance_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshDataInstance")?;
        let boxed = vm.box_value(instance, &instance_ty)?.as_object()?;
        let _instance = vm.root(boxed)?;
        let instance = Value::ByRef(ManagedByRef::Boxed(boxed));
        let data_valid = vm.find_method(
            instance_ty.assembly,
            "UnityEngine.AI.NavMeshDataInstance",
            "get_valid",
            0,
        )?;
        vm.invoke(clear, &[])?;
        ensure!(vm.invoke(valid, std::slice::from_ref(&handle))? == Some(Value::I32(0)));
        ensure!(vm.invoke(data_valid, std::slice::from_ref(&instance))? == Some(Value::I32(0)));
        ensure!(
            query_status(vm, &start, &end, -1)? == 2,
            "all surfaces removed"
        );
        let add_data =
            vm.find_method(nav.assembly, "UnityEngine.AI.NavMesh", "AddNavMeshData", 1)?;
        vm.invoke(add_data.clone(), std::slice::from_ref(&asset))?;
        ensure!(
            query_status(vm, &start, &end, -1)? == 1,
            "data asset can be added again"
        );

        // Install a second copy with a serialized one-way connection.
        // Removing it must remove the jump but keep the first floor.
        {
            use crate::managed::{Fields, Value as Field};
            let mut w = e.world()?;
            let crate::native::world::Kind::Asset(data) = &mut w.obj_mut(id)?.kind else {
                anyhow::bail!("expected synthetic navigation asset");
            };
            let f = data.fields.as_mut().context("synthetic NavMeshData fields")?;
            let row = Fields(vec![
                ("m_Start".into(), Field::Floats(vec![-6., 0., 0.])),
                ("m_End".into(), Field::Floats(vec![6., 0., 0.])),
                ("m_Radius".into(), Field::Float(0.5)),
                ("m_LinkType".into(), Field::Int(2)),
                ("m_Area".into(), Field::Int(3)),
                ("m_LinkDirection".into(), Field::Int(0)),
            ]);
            f.set("m_OffMeshLinks", Field::Array(vec![Field::Struct(row)]));
        }
        let other = vm.invoke(add_data, &[asset])?.context("data with baked jump")?;
        ensure!(query_status(vm, &start, &end, -1)? == 0, "baked jump");
        ensure!(query_status(vm, &end, &start, -1)? == 1, "one-way jump");
        ensure!(query_status(vm, &start, &end, 1)? == 1, "jump area excluded");
        let remove = vm.find_method(nav.assembly, "UnityEngine.AI.NavMesh", "RemoveNavMeshData", 1)?;
        vm.invoke(remove, &[other])?;
        ensure!(query_status(vm, &start, &end, -1)? == 1, "stale baked jump");
    }
    Ok(())
}

fn verify_component_link(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    start: &Value,
    end: &Value,
    status: impl Fn(&mut Runtime, &Value, &Value, i32) -> Result<i32>,
) -> Result<()> {
    use crate::native::bind::{core, nav_settings::{agent_frame, pre_update}};
    use crysirror_dotnet::clr::value::ManagedByRef;
    use glam::Vec3;

    let a = core::create_game_object(e, vm, None, "entry", false)?;
    let b = core::create_game_object(e, vm, None, "exit", false)?;
    let ta = e.world()?.transform_of(a)?;
    let tb = e.world()?.transform_of(b)?;
    let entry = e.layouts.vec3(vm, start)?;
    let exit = e.layouts.vec3(vm, end)?;
    e.world()?.set_world_position(ta, entry)?;
    e.world()?.set_world_position(tb, exit)?;
    let ty = e.managed_type(vm, "UnityEngine.AI.OffMeshLink")?;
    let id = core::add_component(e, vm, a, &ty)?;
    let link = e.world()?.wrapper(id)?;
    let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> Result<Option<Value>> {
        let method = vm.find_method(ty.assembly, "UnityEngine.AI.OffMeshLink", name, args.len())?;
        let mut params = vec![link.clone()];
        params.extend_from_slice(args);
        Ok(vm.invoke(method, &params)?)
    };
    let (first, second) = {
        let w = e.world()?;
        (w.wrapper(ta)?, w.wrapper(tb)?)
    };
    call(vm, "set_startTransform", &[first])?;
    call(vm, "set_endTransform", &[second])?;
    call(vm, "set_biDirectional", &[Value::I32(0)])?;
    call(vm, "set_area", &[Value::I32(3)])?;
    call(vm, "UpdatePositions", &[])?;
    ensure!(status(vm, start, end, -1)? == 0);
    ensure!(status(vm, end, start, -1)? == 1);
    ensure!(status(vm, start, end, 1)? == 1);
    call(vm, "set_activated", &[Value::I32(0)])?;
    ensure!(status(vm, start, end, -1)? == 1);
    call(vm, "set_activated", &[Value::I32(1)])?;
    e.world()?.set_world_position(tb, Vec3::new(18., 0., 0.))?;
    pre_update(e, vm)?;
    ensure!(status(vm, start, end, -1)? == 0, "manual endpoint moved early");
    call(vm, "UpdatePositions", &[])?;
    ensure!(status(vm, start, end, -1)? == 1, "manual refresh ignored");
    call(vm, "set_autoUpdatePositions", &[Value::I32(1)])?;
    e.world()?.set_world_position(tb, exit)?;
    pre_update(e, vm)?;
    ensure!(status(vm, start, end, -1)? == 0, "auto refresh ignored");

    let actor = core::create_game_object(e, vm, None, "walker", false)?;
    let tr = e.world()?.transform_of(actor)?;
    e.world()?.set_world_position(tr, entry)?;
    let agent_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshAgent")?;
    let agent_id = core::add_component(e, vm, actor, &agent_ty)?;
    let wrapper = e.world()?.wrapper(agent_id)?;
    let agent = |vm: &mut Runtime, name: &str, args: &[Value]| -> Result<Option<Value>> {
        let method = vm.find_method(agent_ty.assembly, "UnityEngine.AI.NavMeshAgent", name, args.len())?;
        let mut params = vec![wrapper.clone()];
        params.extend_from_slice(args);
        Ok(vm.invoke(method, &params)?)
    };
    agent(vm, "set_autoTraverseOffMeshLink", &[Value::I32(0)])?;
    agent(vm, "set_updatePosition", &[Value::I32(0)])?;
    let distant = e.layouts.new_vec3(vm, exit + Vec3::Y * 20.)?;
    ensure!(agent(vm, "SetDestination", &[distant])? == Some(Value::I32(0)));
    ensure!(agent(vm, "get_pathPending", &[])? == Some(Value::I32(0)));
    let raised = e.layouts.new_vec3(vm, exit + Vec3::Y * 4.)?;
    ensure!(agent(vm, "SetDestination", &[raised])? == Some(Value::I32(1)));
    let request = agent(vm, "get_destination", &[])?.context("projected request")?;
    ensure!(e.layouts.vec3(vm, &request)?.distance(exit) < 0.25);
    ensure!(call(vm, "get_occupied", &[])? == Some(Value::I32(0)));
    for _ in 0..8 {
        agent_frame(e, 1. / 60.)?;
        if call(vm, "get_occupied", &[])? == Some(Value::I32(1)) {
            break;
        }
    }
    ensure!(call(vm, "get_occupied", &[])? == Some(Value::I32(1)));
    let data = agent(vm, "get_currentOffMeshLinkData", &[])?.context("component crossing")?;
    let data_ty = e.managed_type(vm, "UnityEngine.AI.OffMeshLinkData")?;
    let boxed = vm.box_value(data, &data_ty)?.as_object()?;
    let _keep = vm.root(boxed)?;
    let owner = vm.find_method(data_ty.assembly, "UnityEngine.AI.OffMeshLinkData", "get_offMeshLink", 0)?;
    ensure!(vm.invoke(owner, &[Value::ByRef(ManagedByRef::Boxed(boxed))])? == Some(link.clone()));
    let scripted = entry + Vec3::Y;
    e.world()?.set_world_position(tr, scripted)?;
    // There is no floor under the midpoint. Both commands must retain
    // vertical motion and keep ownership of the current crossing.
    let midpoint = (entry + exit) * 0.5 + Vec3::Y;
    let point = e.layouts.new_vec3(vm, midpoint)?;
    agent(vm, "set_nextPosition", &[point])?;
    let step = e.layouts.new_vec3(vm, Vec3::Y)?;
    agent(vm, "Move", &[step])?;
    let goal = e.layouts.new_vec3(vm, exit + Vec3::Z * 0.5)?;
    ensure!(agent(vm, "SetDestination", &[goal])? == Some(Value::I32(1)));
    agent_frame(e, 0.1)?;
    let pos = agent(vm, "get_nextPosition", &[])?.context("manual crossing")?;
    ensure!(e.layouts.vec3(vm, &pos)?.abs_diff_eq(midpoint + Vec3::Y, 1e-4));
    ensure!(e.world()?.world_position(tr)? == scripted);
    ensure!(call(vm, "get_occupied", &[])? == Some(Value::I32(1)));
    // The physical pivot and simulated crossing position are both outside
    // the landing polygon. Corridor queries still start at the far side.
    let hit_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshHit")?;
    let raw = vm.default_value(&hit_ty)?;
    let slot = vm.box_value(raw, &hit_ty)?.as_object()?;
    let _hit = vm.root(slot)?;
    let output = ManagedByRef::Boxed(slot);
    ensure!(agent(vm, "FindClosestEdge", &[Value::ByRef(output.clone())])? == Some(Value::I32(1)));
    let hit = vm.read_byref(&output)?;
    let point = crate::native::bind::extras::get_field(vm, &hit, "m_Position")?;
    ensure!(e.layouts.vec3(vm, &point)?.distance(exit) < 3.);
    agent(vm, "CompleteOffMeshLink", &[])?;
    ensure!(call(vm, "get_occupied", &[])? == Some(Value::I32(0)));
    ensure!(e.world()?.world_position(tr)? == scripted);
    let pos = agent(vm, "get_nextPosition", &[])?.context("manual landing")?;
    let landing = e.layouts.vec3(vm, &pos)?;
    ensure!(landing.distance(exit) < 0.25);
    agent(vm, "set_updatePosition", &[Value::I32(1)])?;
    ensure!(e.world()?.world_position(tr)?.distance(landing) < 1e-4);
    agent_frame(e, 0.1)?;
    ensure!(agent(vm, "get_pathPending", &[])? == Some(Value::I32(0)));
    let goal = agent(vm, "get_destination", &[])?.context("new route after landing")?;
    ensure!(e.layouts.vec3(vm, &goal)?.distance(exit + Vec3::Z * 0.5) < 0.25);
    agent(vm, "ResetPath", &[])?;

    ensure!(agent(vm, "Warp", std::slice::from_ref(start))? == Some(Value::I32(1)));
    ensure!(agent(vm, "SetDestination", std::slice::from_ref(end))? == Some(Value::I32(1)));
    for _ in 0..8 {
        agent_frame(e, 1. / 60.)?;
        if call(vm, "get_occupied", &[])? == Some(Value::I32(1)) {
            break;
        }
    }
    ensure!(call(vm, "get_occupied", &[])? == Some(Value::I32(1)));
    let point = e.layouts.new_vec3(vm, midpoint)?;
    agent(vm, "set_nextPosition", &[point])?;
    ensure!(e.world()?.world_position(tr)?.abs_diff_eq(midpoint, 1e-4));
    agent(vm, "set_updatePosition", &[Value::I32(0)])?;
    let above = entry + Vec3::Y * 20.;
    e.world()?.set_world_position(tr, above)?;
    call(vm, "set_area", &[Value::I32(1)])?;
    ensure!(status(vm, start, end, -1)? == 1, "Not Walkable link");
    agent_frame(e, 0.1)?;
    ensure!(call(vm, "get_occupied", &[])? == Some(Value::I32(0)));
    for prop in ["get_hasPath", "get_isOnOffMeshLink", "get_updatePosition", "get_isOnNavMesh"] {
        ensure!(agent(vm, prop, &[])? == Some(Value::I32(0)), "{prop} after lost link");
    }
    let pos = agent(vm, "get_nextPosition", &[])?.context("lost crossing")?;
    ensure!(e.layouts.vec3(vm, &pos)?.abs_diff_eq(above, 1e-4));
    Ok(())
}

// Drive the retail agent on two disconnected platforms. The same link is
// crossed manually with one agent and automatically with a fresh one.
fn verify_agent_link_traversal(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    handle: &Value,
    start: &Value,
    end: &Value,
) -> Result<()> {
    use crate::native::bind::nav_settings::agent_frame;
    use crysirror_dotnet::clr::value::ManagedByRef;
    let ty = e.managed_type(vm, "UnityEngine.AI.NavMeshAgent")?;
    let go = e.managed_type(vm, "UnityEngine.GameObject")?;
    let go_ctor = vm.find_method(go.assembly, "UnityEngine.GameObject", ".ctor", 0)?;
    let add = vm.find_method(go.assembly, "UnityEngine.GameObject", "AddComponent", 1)?;
    let link_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshLinkInstance")?;
    let set_owner = vm.find_method(
        link_ty.assembly,
        "UnityEngine.AI.NavMeshLinkInstance",
        "set_owner",
        1,
    )?;
    let read_owner = vm.find_method(link_ty.assembly, "UnityEngine.AI.NavMeshLinkInstance", "get_owner", 0)?;
    let nav = e.managed_type(vm, "UnityEngine.AI.NavMesh")?;
    let occupancy = vm.find_method(nav.assembly, "UnityEngine.AI.NavMesh", "IsLinkOccupied", 1).ok();
    let check_occupancy = |vm: &mut Runtime, expected: bool| -> Result<()> {
        if let Some(method) = &occupancy {
            let value = crate::native::math::deref(vm, handle)?;
            ensure!(vm.invoke(method.clone(), &[value])? == Some(Value::I32(i32::from(expected))));
        }
        Ok(())
    };
    let data_ty = e.managed_type(vm, "UnityEngine.AI.OffMeshLinkData")?;
    let has_owner = vm.find_method(data_ty.assembly, "UnityEngine.AI.OffMeshLinkData", "get_owner", 0).is_ok();
    let get_data = |vm: &mut Runtime, value: Value, prop: &str| -> Result<Value> {
        let boxed = vm.box_value(value, &data_ty)?.as_object()?;
        let _keep = vm.root(boxed)?;
        let method = vm.find_method(data_ty.assembly, "UnityEngine.AI.OffMeshLinkData", prop, 0)?;
        vm.invoke(method, &[Value::ByRef(ManagedByRef::Boxed(boxed))])?
            .context("link field")
    };
    for mode in 0..3 {
        let holder = vm.new_object(&go)?;
        let _keep = vm.root(holder)?;
        vm.invoke(go_ctor.clone(), &[Value::Object(holder)])?;
        let kind = vm.type_object(&ty)?;
        let agent = vm
            .invoke(add.clone(), &[Value::Object(holder), Value::Object(kind)])?
            .context("agent")?;
        let _root = vm.root(agent.as_object()?)?;
        let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> Result<Option<Value>> {
            let m = vm.find_method(ty.assembly, "UnityEngine.AI.NavMeshAgent", name, args.len())?;
            let mut params = vec![agent.clone()];
            params.extend_from_slice(args);
            Ok(vm.invoke(m, &params)?)
        };
        vm.invoke(set_owner.clone(), &[handle.clone(), Value::Object(holder)])?;
        ensure!(vm.invoke(read_owner.clone(), std::slice::from_ref(handle))? == Some(Value::Object(holder)));
        ensure!(call(vm, "Warp", std::slice::from_ref(start))? == Some(Value::I32(1)));
        call(
            vm,
            "set_autoTraverseOffMeshLink",
            &[Value::I32(i32::from(mode == 1))],
        )?;
        ensure!(
            call(vm, "get_autoTraverseOffMeshLink", &[])? == Some(Value::I32(i32::from(mode == 1)))
        );
        call(vm, "set_isStopped", &[Value::I32(1)])?;
        ensure!(call(vm, "get_isStopped", &[])? == Some(Value::I32(1)));
        let requested = |vm: &mut Runtime| call(vm, "SetDestination", std::slice::from_ref(end));
        ensure!(requested(vm)? == Some(Value::I32(1)));
        ensure!(call(vm, "get_pathPending", &[])? == Some(Value::I32(1)));
        call(vm, "ResetPath", &[])?;
        ensure!(call(vm, "get_pathPending", &[])? == Some(Value::I32(0)));
        ensure!(call(vm, "get_isStopped", &[])? == Some(Value::I32(0)));
        call(vm, "set_isStopped", &[Value::I32(1)])?;
        ensure!(requested(vm)? == Some(Value::I32(1)));
        agent_frame(e, 1. / 60.)?;
        ensure!(call(vm, "get_pathPending", &[])? == Some(Value::I32(0)));
        ensure!(call(vm, "get_hasPath", &[])? == Some(Value::I32(1)));
        ensure!(call(vm, "get_isPathStale", &[])? == Some(Value::I32(0)));
        call(vm, "set_autoRepath", &[Value::I32(0)])?;
        // Change the same route through each public spelling. Both must
        // invalidate the live path, including the historical internal call.
        let set_mask = if mode == 1 { "set_walkableMask" } else { "set_areaMask" };
        call(vm, set_mask, &[Value::I32(1)])?;
        agent_frame(e, 1. / 60.)?;
        ensure!(call(vm, "get_isPathStale", &[])? == Some(Value::I32(1)));
        ensure!(call(vm, "get_areaMask", &[])? == Some(Value::I32(1)));
        let path_type = e.managed_type(vm, "UnityEngine.AI.NavMeshPath")?;
        let path = Value::Object(vm.new_object(&path_type)?);
        let _path_root = vm.root(path.as_object()?)?;
        let path_ctor = vm.find_method(path_type.assembly, "UnityEngine.AI.NavMeshPath", ".ctor", 0)?;
        vm.invoke(path_ctor, std::slice::from_ref(&path))?;
        let path_status = vm.find_method(path_type.assembly, "UnityEngine.AI.NavMeshPath", "get_status", 0)?;
        ensure!(call(vm, "SetPath", std::slice::from_ref(&path))? == Some(Value::I32(0)));
        ensure!(call(vm, "get_hasPath", &[])? == Some(Value::I32(0)));
        ensure!(call(vm, "get_isStopped", &[])? == Some(Value::I32(0)));
        call(vm, "set_isStopped", &[Value::I32(1)])?;
        ensure!(call(vm, "CalculatePath", &[end.clone(), path.clone()])? == Some(Value::I32(1)));
        ensure!(vm.invoke(path_status.clone(), std::slice::from_ref(&path))? == Some(Value::I32(1)), "excluded link gives partial query");
        ensure!(requested(vm)? == Some(Value::I32(1)));
        let pending = call(vm, "get_destination", &[])?.context("pending destination")?;
        ensure!(e.layouts.vec3(vm, &pending)?.distance(e.layouts.vec3(vm, end)?) < 0.25);
        agent_frame(e, 1. / 60.)?;
        ensure!(call(vm, "get_pathStatus", &[])? == Some(Value::I32(1)));
        let reachable = call(vm, "get_destination", &[])?.context("partial destination")?;
        let path_end = call(vm, "get_pathEndPosition", &[])?.context("partial path end")?;
        ensure!(e.layouts.vec3(vm, &reachable)? == e.layouts.vec3(vm, &path_end)?);
        ensure!(e.layouts.vec3(vm, &reachable)? != e.layouts.vec3(vm, end)?);
        call(vm, "set_areaMask", &[Value::I32(-1)])?;
        ensure!(call(vm, "get_walkableMask", &[])? == Some(Value::I32(-1)));
        call(vm, "set_autoRepath", &[Value::I32(1)])?;
        ensure!(call(vm, "get_autoRepath", &[])? == Some(Value::I32(1)));
        agent_frame(e, 1. / 60.)?;
        ensure!(call(vm, "get_isPathStale", &[])? == Some(Value::I32(0)));
        call(vm, "SetAreaCost", &[Value::I32(0), Value::F32(2.)])?;
        ensure!(call(vm, "get_isPathStale", &[])? == Some(Value::I32(1)));
        ensure!(call(vm, "CalculatePath", &[end.clone(), path.clone()])? == Some(Value::I32(1)));
        ensure!(vm.invoke(path_status, std::slice::from_ref(&path))? == Some(Value::I32(0)));
        ensure!(call(vm, "SetPath", std::slice::from_ref(&path))? == Some(Value::I32(1)));
        ensure!(call(vm, "get_isPathStale", &[])? == Some(Value::I32(0)));
        call(vm, "set_isStopped", &[Value::I32(0)])?;
        let next = call(vm, "get_nextOffMeshLinkData", &[])?.context("next")?;
        ensure!(get_data(vm, next, "get_valid")? == Value::I32(1));
        check_occupancy(vm, false)?;
        for _ in 0..8 {
            agent_frame(e, 1. / 60.)?;
            if call(vm, "get_isOnOffMeshLink", &[])? == Some(Value::I32(1)) {
                break;
            }
        }
        ensure!(
            call(vm, "get_isOnOffMeshLink", &[])? == Some(Value::I32(1)),
            "never entered runtime link"
        );
        let current = call(vm, "get_currentOffMeshLinkData", &[])?.context("current")?;
        ensure!(get_data(vm, current.clone(), "get_valid")? == Value::I32(1));
        ensure!(get_data(vm, current.clone(), "get_activated")? == Value::I32(1));
        ensure!(get_data(vm, current.clone(), "get_linkType")? == Value::I32(0));
        ensure!(get_data(vm, current.clone(), "get_offMeshLink")? == Value::Null);
        if has_owner {
            ensure!(get_data(vm, current.clone(), "get_owner")? == Value::Object(holder));
        }
        check_occupancy(vm, true)?;
        let actual_start = get_data(vm, current.clone(), "get_startPos")?;
        let actual_end = get_data(vm, current, "get_endPos")?;
        ensure!(e.layouts.vec3(vm, &actual_start)? == e.layouts.vec3(vm, start)?);
        ensure!(e.layouts.vec3(vm, &actual_end)? == e.layouts.vec3(vm, end)?);
        ensure!(call(vm, "get_navMeshOwner", &[])? == Some(Value::Object(holder)));
        if mode == 1 {
            let before = call(vm, "get_nextPosition", &[])?.context("before")?;
            call(vm, "set_isStopped", &[Value::I32(1)])?;
            agent_frame(e, 0.25)?;
            let paused = call(vm, "get_nextPosition", &[])?.context("paused")?;
            ensure!(e.layouts.vec3(vm, &paused)? == e.layouts.vec3(vm, &before)?);
            call(vm, "set_isStopped", &[Value::I32(0)])?;
            call(vm, "ActivateCurrentOffMeshLink", &[Value::I32(0)])?;
            agent_frame(e, 0.25)?;
            let after = call(vm, "get_nextPosition", &[])?.context("after")?;
            ensure!(e.layouts.vec3(vm, &after)?.x > e.layouts.vec3(vm, &before)?.x);
            check_occupancy(vm, true)?;
            call(vm, "ActivateCurrentOffMeshLink", &[Value::I32(1)])?;
            // Bound the automatic landing residual to one small AI step.
            for _ in 0..120 {
                agent_frame(e, 1. / 60.)?;
                if call(vm, "get_isOnOffMeshLink", &[])? == Some(Value::I32(0)) {
                    break;
                }
            }
        } else {
            call(vm, "ActivateCurrentOffMeshLink", &[Value::I32(0)])?;
            let current = call(vm, "get_currentOffMeshLinkData", &[])?.context("waiting")?;
            ensure!(get_data(vm, current, "get_activated")? == Value::I32(0));
            let before = call(vm, "get_nextPosition", &[])?.context("before")?;
            agent_frame(e, 0.5)?;
            let after = call(vm, "get_nextPosition", &[])?.context("after")?;
            ensure!(e.layouts.vec3(vm, &after)? == e.layouts.vec3(vm, &before)?);
            call(vm, "ActivateCurrentOffMeshLink", &[Value::I32(1)])?;
            call(
                vm,
                if mode == 0 {
                    "CompleteOffMeshLink"
                } else {
                    "ResetPath"
                },
                &[],
            )?;
        }
        ensure!(call(vm, "get_isOnOffMeshLink", &[])? == Some(Value::I32(0)));
        check_occupancy(vm, false)?;
        let after = call(vm, "get_nextPosition", &[])?.context("exit")?;
        ensure!((e.layouts.vec3(vm, &after)? - e.layouts.vec3(vm, end)?).length() < 0.25);
        let current = call(vm, "get_currentOffMeshLinkData", &[])?.context("empty")?;
        ensure!(get_data(vm, current, "get_valid")? == Value::I32(0));
        call(vm, "CompleteOffMeshLink", &[])?;
    }
    Ok(())
}

// The same walkable floor has two possible routes. Only the filter cost changes.
pub(super) fn verify_filtered_corridor(
    e: &crate::native::Engine,
    vm: &mut Runtime,
    id: i32,
    settings: &crate::navmesh::build::Settings,
) -> Result<()> {
    use crate::navmesh::build::{Modifier, build};
    use crysirror_dotnet::clr::value::ManagedByRef;
    use glam::{Mat4, Vec3};
    let floor = [
        Vec3::new(-5., 0., -5.),
        Vec3::new(-5., 0., 5.),
        Vec3::new(5., 0., 5.),
        Vec3::new(5., 0., -5.),
    ];
    let tris = [
        ([floor[0], floor[1], floor[2]], 0),
        ([floor[0], floor[2], floor[3]], 0),
    ];
    let strip = Modifier {
        to_box: Mat4::IDENTITY,
        half: Vec3::new(1., 1., 2.),
        area: 3,
    };
    let surface = build(
        &tris,
        &[strip],
        (Vec3::splat(-5.), Vec3::splat(5.)),
        settings,
    );
    crate::native::bind::nav_settings::test_hooks::replace_surface(e, id, surface)?;
    let v3 = e.managed_type(vm, "UnityEngine.Vector3")?;
    let nav = e.managed_type(vm, "UnityEngine.AI.NavMesh")?;
    let ty = e.managed_type(vm, "UnityEngine.AI.NavMeshQueryFilter")?;
    let path_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshPath")?;
    let calc = vm.find_method_by_signature(
        &nav,
        "CalculatePath",
        &[v3.clone(), v3, ty.clone(), path_ty.clone()],
    )?;
    let set_mask = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshQueryFilter",
        "set_areaMask",
        1,
    )?;
    let set_cost = vm.find_method(
        ty.assembly,
        "UnityEngine.AI.NavMeshQueryFilter",
        "SetAreaCost",
        2,
    )?;
    let ctor = vm.find_method(path_ty.assembly, "UnityEngine.AI.NavMeshPath", ".ctor", 0)?;
    let get = vm.find_method(
        path_ty.assembly,
        "UnityEngine.AI.NavMeshPath",
        "get_corners",
        0,
    )?;
    let path = Value::Object(vm.new_object(&path_ty)?);
    let _path = vm.root(path.as_object()?)?;
    vm.invoke(ctor, std::slice::from_ref(&path))?;
    let copy = vm.find_method(path_ty.assembly, "UnityEngine.AI.NavMeshPath", "GetCornersNonAlloc", 1)?;
    let vector = e.managed_type(vm, "UnityEngine.Vector3")?;
    let sentinel = e.layouts.new_vec3(vm, Vec3::splat(123.))?;
    let by_mask = |name: &str| -> Result<crysirror_dotnet::clr::MethodHandle> {
        use crysirror_dotnet::clr::{MethodHandle, metadata::TypeSig};
        let asm = vm.assembly(nav.assembly)?;
        let token = *asm.type_def(nav.token)?.methods.iter().find(|&&token| {
            asm.method(token).is_ok_and(|m| {
                m.name == name && m.signature.params.last() == Some(&TypeSig::I4)
            })
        }).context("NavMesh area mask overload")?;
        Ok(MethodHandle::new(nav.assembly, token))
    };
    let ray = by_mask("Raycast")?;
    let edge = by_mask("FindClosestEdge")?;
    let sample = by_mask("SamplePosition")?;
    let hit_ty = e.managed_type(vm, "UnityEngine.AI.NavMeshHit")?;
    let raw = vm.default_value(&hit_ty)?;
    let slot = vm.box_value(raw, &hit_ty)?.as_object()?;
    let _hit = vm.root(slot)?;
    let output = ManagedByRef::Boxed(slot);
    let out = Value::ByRef(output.clone());
    let high = Vec3::new(-3., 1.5, 0.);
    let source = e.layouts.new_vec3(vm, high)?;
    let dest = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 1.))?;
    let outside = e.layouts.new_vec3(vm, Vec3::new(-3., 100., 0.))?;
    ensure!(vm.invoke(ray.clone(), &[source.clone(), dest.clone(), out.clone(), Value::I32(1)])? == Some(Value::I32(0)));
    let hit = vm.read_byref(&output)?;
    let field = |name| crate::native::bind::extras::get_field(vm, &hit, name);
    let point = field("m_Position")?;
    let distance = field("m_Distance")?;
    ensure!(field("m_Mask")? == Value::I32(1) && field("m_Hit")? == Value::I32(0));
    let end = e.layouts.vec3(vm, &point)?;
    let Value::F32(distance) = distance else { anyhow::bail!("expected hit distance") };
    ensure!((distance - high.distance(end)).abs() < 1e-4);
    ensure!((end.z - 1.).abs() < 1e-4 && end.y.abs() < 0.2);
    for (method, args) in [
        (ray, vec![outside.clone(), dest.clone(), out.clone(), Value::I32(1)]),
        (edge, vec![outside.clone(), out.clone(), Value::I32(1)]),
        (sample, vec![source.clone(), out.clone(), Value::F32(0.5), Value::I32(1)]),
    ] {
        ensure!(vm.invoke(method, &args)? == Some(Value::I32(0)));
        let hit = vm.read_byref(&output)?;
        let field = |name| crate::native::bind::extras::get_field(vm, &hit, name);
        let point = field("m_Position")?;
        ensure!(field("m_Hit")? == Value::I32(0) && field("m_Mask")? == Value::I32(0));
        ensure!(field("m_Distance")? == Value::F32(f32::INFINITY));
        ensure!(e.layouts.vec3(vm, &point)? == Vec3::splat(f32::INFINITY));
    }
    let filter = vm.default_value(&ty)?;
    let boxed = vm.box_value(filter, &ty)?.as_object()?;
    let _filter = vm.root(boxed)?;
    let address = ManagedByRef::Boxed(boxed);
    let this = Value::ByRef(address.clone());
    vm.invoke(set_mask, &[this.clone(), Value::I32(-1)])?;
    for price in [1., 50., 1.] {
        vm.invoke(
            set_cost.clone(),
            &[this.clone(), Value::I32(3), Value::F32(price)],
        )?;
        let filter = vm.read_byref(&address)?;
        let start = e.layouts.new_vec3(vm, Vec3::new(-3., 0., 0.))?;
        let end = e.layouts.new_vec3(vm, Vec3::new(3., 0., 0.))?;
        ensure!(
            vm.invoke(calc.clone(), &[start, end, filter, path.clone()])? == Some(Value::I32(1))
        );
        let result = vm
            .invoke(get.clone(), std::slice::from_ref(&path))?
            .context("filtered corners")?;
        let points = vm.array_values(&result)?;
        ensure!(points.len() >= 2);
        ensure!(vm.invoke(copy.clone(), &[path.clone(), Value::Null])? == Some(Value::I32(0)));
        for capacity in [0, 1, 2, points.len(), points.len() + 1] {
            let dest = Value::Object(vm.new_array(vector.clone(), vec![sentinel.clone(); capacity])?);
            let _dest = vm.root(dest.as_object()?)?;
            let n = if capacity < 2 { 0 } else { capacity.min(points.len()) };
            ensure!(vm.invoke(copy.clone(), &[path.clone(), dest.clone()])? == Some(Value::I32(n as i32)));
            let copied = vm.array_values(&dest)?;
            ensure!(copied[..n] == points[..n]);
            ensure!(copied[n..].iter().all(|slot| slot == &sentinel));
        }
        let mut max_z = 0.0f32;
        for value in points {
            max_z = max_z.max(e.layouts.vec3(vm, &value)?.z.abs());
        }
        ensure!(
            if price == 1. {
                max_z < 0.2
            } else {
                max_z > 1.7
            },
            "area cost {price}, path |z| {max_z}"
        );
    }
    let status = vm.find_method(path_ty.assembly, "UnityEngine.AI.NavMeshPath", "get_status", 0)?;
    for (start, end) in [(source, outside.clone()), (outside, dest)] {
        let filter = vm.read_byref(&address)?;
        ensure!(vm.invoke(calc.clone(), &[start, end, filter, path.clone()])? == Some(Value::I32(0)));
        ensure!(vm.invoke(status.clone(), std::slice::from_ref(&path))? == Some(Value::I32(2)));
        let invalid = vm.invoke(get.clone(), std::slice::from_ref(&path))?.context("invalid corners")?;
        ensure!(vm.array_values(&invalid)?.is_empty());
    }
    Ok(())
}
