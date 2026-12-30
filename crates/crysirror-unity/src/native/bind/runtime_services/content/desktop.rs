// SPDX-License-Identifier: MPL-2.0
//! The first desktop ContentLoadModule has two independent ABI changes.
//! Check the actual handle records and marshalling boundaries in the caller's
//! assemblies rather than inferring one from the other.
use super::{ARCHIVE, Engine, HANDLE, INFO, NS, Runtime, TypeSig, VFS, bind, loading, managed_utf16, mono6};
use crysirror_dotnet::clr::metadata::Assembly;
use TypeSig::{Bool, Class, I, I4, Ptr, R4, String, U8, ValueType, Void};

const JOB: &str = "Unity.Jobs.JobHandle";
const ARRAY: &str = "UnityEngine.Bindings.BlittableArrayWrapper";

fn reference(m: &Assembly, name: &str) -> Option<u32> {
    let (ns, ty) = name.rsplit_once('.')?;
    m.type_refs.iter().find(|r| r.namespace == ns && r.name == ty).map(|r| r.token)
}

fn field(m: &Assembly, token: u32, name: &str, ty: &TypeSig) -> bool {
    m.type_def(token).is_ok_and(|d| d.fields.iter().filter_map(|&n| m.field(n).ok())
        .any(|f| f.name == name && f.flags & 0x10 == 0 && f.ty == *ty))
}

fn call(m: &Assembly, owner: &str, name: &str, params: &[TypeSig], ret: &TypeSig) -> bool {
    let Some(token) = m.type_def_by_name(owner) else { return false };
    m.type_def(token).is_ok_and(|d| d.methods.iter().filter_map(|&n| m.method(n).ok())
        .any(|f| f.name == name && bind::matches_static_icall(f, params, ret)))
}

fn by_ref(t: TypeSig) -> TypeSig { TypeSig::ByRef(Box::new(t)) }
fn array(t: TypeSig) -> TypeSig { TypeSig::SzArray(Box::new(t)) }

// Some(true) selects spans and array capsules, Some(false) CLR strings/arrays.
pub(super) fn windows(vm: &Runtime, e: &Engine, core: usize) -> Option<bool> {
    if e.build_target != Some(19) || !e.since(2022, 2) || e.since(6000, 0)
        || mono6::conflicting_core_target(vm, e)
    {
        return None;
    }
    let m = vm.assembly(core).ok()?;
    let ns = m.type_def_by_name(NS)?;
    let mount = m.type_def_by_name(HANDLE)?;
    let info = m.type_def_by_name(INFO)?;
    let job = m.type_def_by_name(JOB)?;
    if !field(m, ns, "Id", &U8) || !field(m, mount, "Handle", &U8)
        || !field(m, info, "Filename", &String) || !field(m, info, "FileSize", &U8)
        || !field(m, job, "jobGroup", &U8) || !field(m, job, "version", &I4)
    {
        return None;
    }
    let n = by_ref(ValueType(ns));
    let h = by_ref(ValueType(mount));
    let j = by_ref(ValueType(job));
    if !call(m, ARCHIVE, "Archive_UnmountAsync_Injected", &[h.clone(), j.clone()], &Void)
        || !call(m, ARCHIVE, "Archive_GetJobHandle_Injected", &[h.clone(), j], &Void)
        || !call(m, ARCHIVE, "Archive_GetFileInfo_Injected", &[h.clone()], &array(ValueType(info)))
    {
        return None;
    }
    if call(m, NS, "GetOrCreate_Injected", &[String, n.clone()], &Void) {
        return (call(m, NS, "GetAll", &[], &array(ValueType(ns)))
            && call(m, ARCHIVE, "MountAsync_Injected", &[n.clone(), String, String, h], &Void)
            && call(m, ARCHIVE, "GetMountedArchives_Injected", &[n], &array(ValueType(mount))))
            .then_some(false);
    }
    let s = by_ref(ValueType(m.type_def_by_name(managed_utf16::SPAN)?));
    let a = by_ref(ValueType(m.type_def_by_name(ARRAY)?));
    (call(m, NS, "GetOrCreate_Injected", &[s.clone(), n.clone()], &Void)
        && call(m, NS, "GetAll_Injected", &[a.clone()], &Void)
        && call(m, ARCHIVE, "MountAsync_Injected", &[n.clone(), s.clone(), s.clone(), h], &Void)
        && call(m, ARCHIVE, "GetMountedArchives_Injected", &[n, a], &Void)
        && call(m, VFS, "GetLocalFileSystemName_Injected", &[s.clone(), s, by_ref(U8), by_ref(U8)], &Bool))
        .then_some(true)
}

pub(super) fn loading_layout(vm: &Runtime, module: usize, modern: bool) -> Option<(usize, bool)> {
    use loading::{FILE, OWNER, SCENE};
    let m = vm.assembly(module).ok()?;
    let file = m.type_def_by_name(FILE)?;
    let scene = m.type_def_by_name(SCENE)?;
    let params = m.type_def_by_name("Unity.Loading.ContentSceneParameters")?;
    let unload = m.type_def_by_name("Unity.Loading.ContentFileUnloadHandle")?;
    let job = ValueType(reference(m, JOB)?);
    let ns = by_ref(ValueType(reference(m, NS)?));
    let f = by_ref(ValueType(file));
    let s = by_ref(ValueType(scene));
    let text = if modern { by_ref(ValueType(reference(m, managed_utf16::SPAN)?)) } else { String };
    let obj = Class(reference(m, "UnityEngine.Object")?);
    if !field(m, file, "Id", &U8) || !field(m, scene, "Id", &U8)
        || !field(m, params, "m_LoadSceneMode", &ValueType(reference(m, "UnityEngine.SceneManagement.LoadSceneMode")?))
        || !field(m, params, "m_LocalPhysicsMode", &ValueType(reference(m, "UnityEngine.SceneManagement.LocalPhysicsMode")?))
        || !field(m, params, "m_AutoIntegrate", &Bool)
        || !call(m, OWNER, "ContentFile_GetObjects_Injected", &[f.clone()], &array(obj.clone()))
        || !call(m, OWNER, "ContentFile_GetObject_Injected", &[f.clone(), U8], &if modern { I } else { obj })
        || !call(m, OWNER, "LoadSceneAsync_Injected", &[
            ns.clone(), text.clone(), text.clone(), by_ref(ValueType(params)),
            Ptr(Box::new(ValueType(file))), I4, by_ref(job.clone()), s,
        ], &Void)
    {
        return None;
    }
    let mut load = vec![ns, text, Ptr(Box::new(Void)), I4, by_ref(job.clone()), f.clone()];
    if !call(m, OWNER, "LoadContentFileAsync_Injected", &load, &Void) {
        load.insert(5, Bool);
        if !call(m, OWNER, "LoadContentFileAsync_Injected", &load, &Void) { return None; }
    }
    let job_unload = field(m, unload, "jobHandle", &job);
    let valid = if job_unload {
        let priority = ValueType(reference(m, "UnityEngine.ThreadPriority")?);
        call(m, OWNER, "ContentFile_UnloadAsync_Injected", &[f, by_ref(ValueType(unload))], &Void)
            && call(m, OWNER, "WaitForJobCompletion_Injected", &[by_ref(job), I4], &Bool)
            && call(m, OWNER, "get_LoadingPriority", &[], &priority)
            && call(m, OWNER, "set_LoadingPriority", &[priority], &Void)
    } else {
        field(m, unload, "Id", &ValueType(file))
            && call(m, OWNER, "ContentFile_UnloadAsync_Injected", &[f.clone()], &Void)
            && call(m, OWNER, "ContentFile_IsUnloadComplete_Injected", &[f.clone()], &Bool)
            && call(m, OWNER, "WaitForUnloadCompletion_Injected", &[f, I4], &Bool)
            && call(m, OWNER, "get_IntegrationTimeMS", &[], &R4)
            && call(m, OWNER, "set_IntegrationTimeMS", &[R4], &Void)
    };
    valid.then_some((load.len(), job_unload))
}
