// SPDX-License-Identifier: MPL-2.0
//! Session slots are private to CrySirror. Never deserialize executable
//! records, pending service handles or uploaded assets from the save mount.
use super::*;
use crate::vm::Bank;
use crysirror_core::service::ClientStorage;
const LIMIT: usize = 16 * 1024 * 1024;
pub(super) fn path(slot: i32) -> Result<VfsPath> {
    ensure!((0..1000).contains(&slot), "invalid NeXAS save slot");
    Ok(VfsPath::new(Mount::Save, &format!("nexas-{slot:03}.json"))?)
}
pub(super) fn encode(state: &Session) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&("NX1", state))?;
    ensure!(bytes.len() <= LIMIT, "NeXAS save too large");
    Ok(bytes)
}
fn decode(bytes: &[u8]) -> Result<Box<Session>> {
    ensure!(bytes.len() <= LIMIT, "NeXAS save too large");
    let (version, mut state): (String, Box<Session>) = serde_json::from_slice(bytes)?;
    ensure!(
        version == "NX1"
            && state.returns.len() <= 16
            && state.sprite_sources.len() <= 1024
            && state.machine.steps() < u64::MAX - 65536,
        "invalid NeXAS save state"
    );
    // The captured machine still owns the save request. Resume only once.
    state.machine.complete(0)?;
    state.sound_slots.clear();
    Ok(state)
}
pub(super) fn write(
    pool: &TaskPool,
    host: &mut dyn HostServices,
    client: ClientId,
    state: &Session,
    slot: i32,
    from_menu: bool,
) -> Result<Wait> {
    let path = path(slot)?;
    let storage = host.storage(client)?;
    // Menu saves can refer to the last marked dialogue boundary (45).
    // Explicit slot writes and automatic saves use the current call site.
    let bytes = match (from_menu, &state.resume_point) {
        (true, Some(saved)) => saved.clone(),
        _ => Arc::from(encode(state)?),
    };
    Ok(Wait::Saving(pool.spawn(move |cancel| {
        cancel.check()?;
        storage.write_atomic(&path, &bytes)?;
        Ok(())
    })?))
}
fn image(
    storage: &dyn ClientStorage,
    assets: &Assets,
    name: &str,
    machine: &Machine,
    vars: &Memory,
    check: &dyn Fn() -> Result<()>,
) -> Result<Arc<Script>> {
    let path = assets.path("script", name)?;
    let script = assets::script(storage, &path, check)?;
    ensure!(
        machine.site() <= script.instructions().len(),
        "bad NeXAS save PC"
    );
    let size = |bank: &Bank| [bank.integers.len(), bank.texts.len()];
    let expected = match script.layout {
        Layout::Single => [65536, 0],
        Layout::Split => [script.main.integers.len(), script.main.texts.len()],
    };
    ensure!(
        size(&vars.local) == expected
            && (script.layout == Layout::Single || size(&vars.global) == size(&assets.globals)),
        "bad saved variable bank"
    );
    Ok(script)
}
pub(super) fn read(
    pool: &TaskPool,
    host: &mut dyn HostServices,
    client: ClientId,
    assets: Arc<Assets>,
    slot: i32,
) -> Result<Wait> {
    let path = path(slot)?;
    let storage = host.storage(client)?;
    let meta = host.image_metadata(client)?;
    Ok(Wait::Loading(pool.spawn(move |cancel| {
        let check = || cancel.check();
        check()?;
        let mut state = decode(&storage.read(&path)?)?;
        state.script = image(
            storage.as_ref(),
            &assets,
            &state.name,
            &state.machine,
            &state.vars,
            &check,
        )?;
        for frame in &mut state.returns {
            if let Return::External {
                script,
                name,
                machine,
                vars,
            } = frame
            {
                *script = image(storage.as_ref(), &assets, name, machine, vars, &check)?;
            }
        }
        for src in state.sprite_sources.values() {
            if state.sheets.contains_key(&src.name) {
                continue;
            }
            let atlas = Atlas::load(
                storage.as_ref(),
                meta.as_ref(),
                &assets,
                "system",
                &src.name,
                &check,
            )?;
            state.sheets.insert(src.name.clone(), atlas);
        }
        check()?;
        Ok(state)
    })?))
}

#[test]
fn save_resumes_once_and_excludes_code() -> Result<()> {
    let mut bytes = Vec::new();
    for word in [2u32, 7, 44, 28, 0, 0, 0, 0] {
        bytes.extend(word.to_le_bytes());
    }
    let script = Script::parse(&bytes)?;
    let mut state = Session {
        name: "System.bin".into(),
        vars: blank(&script),
        ..Default::default()
    };
    state.vars.local.integers[223] = 46;
    state.screen.pan.go(100, 200, [200, 40], false)?;
    assert!(matches!(
        state.machine.run(&script, &mut state.vars, true, 8)?,
        Stop::Call { selector: 44, .. }
    ));
    state.script = Arc::new(script);
    let data = encode(&state)?;
    let mut loaded = decode(&data)?;
    assert_eq!(loaded.machine.pc(), 1);
    assert!(loaded.script.instructions().len() == 0 && loaded.machine.complete(0).is_err());
    assert_eq!(loaded.vars.local.integers[223], 46);
    loaded.screen.animate(200, &mut loaded.seed)?;
    assert_eq!(loaded.screen.pan.offset, [100, 20]);
    assert!(path(-1).is_err() && path(1000).is_err() && decode(&data[..20]).is_err());
    Ok(())
}
