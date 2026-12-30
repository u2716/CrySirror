// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::{Fields, Value as Field};
use crate::native::session::empty_engine;

const SOURCE: Source = Source { file: 0, path_id: 70 };
const HASH: u32 = 0xfedc_ba98;

fn ptr(path_id: i64) -> PPtr {
    PPtr { file_id: 0, path_id }
}

fn range(hash: u32, layer: i32, start: i64, count: i64) -> Field {
    let mut fields = Fields::default();
    for (path, number) in [
        ("first.m_StateID", i64::from(hash)),
        ("first.m_LayerIndex", i64::from(layer)),
        ("second.m_StartIndex", start),
        ("second.m_Count", count),
    ] {
        props::set_field(&mut fields, path, Field::Int(number));
    }
    Field::Struct(fields)
}

fn fixture() -> BehaviourTable {
    let mut desc = Fields::default();
    props::set_field(&mut desc, "m_StateMachineBehaviourIndices", Field::Array(vec![
        Field::Int(3), Field::Int(0), Field::Int(2), Field::Int(3),
        Field::Int(-1), Field::Int(99), Field::Bool(false), Field::Int(1),
    ]));
    props::set_field(&mut desc, "m_StateMachineBehaviourRanges", Field::Array(vec![
        range(HASH, 0, 0, 1),
        range(HASH, 1, 1, 3),
        range(12, 1, 4, 4),
        range(13, 1, -1, 1),
        range(14, 1, 7, i64::from(u32::MAX)),
    ]));
    let fields = Fields(vec![
        ("m_StateMachineBehaviours".into(), Field::Array(
            [0, 11, 22, 33].into_iter().map(|n| Field::PPtr(ptr(n))).collect()
        )),
        ("m_StateMachineBehaviourVectorDescription".into(), Field::Struct(desc)),
    ]);
    BehaviourTable::decode(SOURCE, &fields)
}

#[test]
fn behaviour_ranges_keep_null_slots_full_hash_and_layer_order() {
    let table = fixture();
    let hash_from_managed = HASH as i32;
    assert!(hash_from_managed < 0);
    assert_eq!(table.pointers(None), &[ptr(0), ptr(11), ptr(22), ptr(33)]);
    assert_eq!(table.pointers(Some((hash_from_managed as u32, 0))), &[ptr(33)]);
    assert_eq!(table.pointers(Some((HASH, 1))), &[ptr(0), ptr(22), ptr(33)]);
    assert_eq!(table.pointers(Some((12, 1))), &[ptr(0), ptr(0), ptr(0), ptr(11)]);
    for key in [(HASH, 2), (12, 0), (13, 1), (14, 1)] {
        assert!(table.pointers(Some(key)).is_empty());
    }
}

#[test]
fn behaviour_cache_tracks_controller_file_path_and_detach() {
    let mut extras = Extras::default();
    assert!(extras.cached_behaviours(None).is_none());
    let table = Arc::new(fixture());
    for next in [None, Some(Source { file: 1, ..SOURCE }), Some(Source { path_id: 71, ..SOURCE })] {
        extras.behaviours = Some(table.clone());
        assert!(Arc::ptr_eq(&extras.cached_behaviours(Some(SOURCE)).unwrap(), &table));
        assert!(extras.cached_behaviours(next).is_none());
        assert!(extras.cached_behaviours(Some(SOURCE)).is_none());
    }
}

#[test]
fn behaviour_resolution_allows_loader_world_lock_and_unresolved_slots() -> anyhow::Result<()> {
    let e = empty_engine("2019.4.9f1", [16, 16]);
    let mut vm = Runtime::with_game_config(Default::default());
    let table = fixture();
    // A non-null unavailable asset still enters load(), drains pending
    // restores and calls world().wrapper_opt(None). Holding world here
    // would produce the actual reentrant Unity world lock error.
    for path_id in [22, 33] {
        e.files()?.unavailable_after_patch.insert(Source { path_id, ..SOURCE });
    }
    assert!(table.resolve(&e, &mut vm, Some((HASH, 1)))?.is_empty());
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.CoreModule and UnityEngine.AnimationModule"]
fn installed_behaviour_resolution_observes_live_wrapper_replacement() -> anyhow::Result<()> {
    use crate::native::world::Asset;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let e = empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [16, 16]);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["UnityEngine.CoreModule.dll", "UnityEngine.AnimationModule.dll"] {
        vm.load_assembly(&std::fs::read(dir.join(name))?)?;
    }
    let ty = e.managed_type(&vm, "UnityEngine.StateMachineBehaviour")?;
    let table = fixture();
    let live = Source { path_id: 33, ..SOURCE };
    e.files()?.unavailable_after_patch.insert(Source { path_id: 22, ..SOURCE });
    let mut previous = None;
    for _ in 0..2 {
        let wrapper = e.new_wrapper(&mut vm, &ty)?;
        let id = {
            let mut world = e.world()?;
            let id = world.allocate_id(false);
            world.insert(&mut vm, id, wrapper, 114, ty.clone(), String::new(),
                Kind::Asset(Asset { source: Some(live), fields: None }))?;
            id
        };
        assert_ne!(previous, Some(id));
        previous = Some(id);
        e.loaded.lock().unwrap().insert(live, id);
        assert_eq!(table.resolve(&e, &mut vm, Some((HASH, 1)))?, vec![id]);
        assert_eq!(table.resolve(&e, &mut vm, Some((HASH, 0)))?, vec![id]);
    }
    Ok(())
}
