// SPDX-License-Identifier: MPL-2.0
//! Borrow the very same metadata the IL2CPP player reads at startup. Do not
//! reopen a path, fetch defaults from guest code or keep a second file cache.
use super::{Il2Cpp, Machine, MetadataMap, Res, Runtime};
use crysirror_guest_x64::{Files, Stat};
use std::{cell::RefCell, io, rc::Rc, sync::Arc, time::SystemTime};

#[derive(Clone)]
pub(in crate::player_il2cpp) struct BootFiles(Rc<Capture>);

struct Capture {
    files: RefCell<Option<Box<dyn Files>>>,
    metadata: RefCell<Option<Arc<Vec<u8>>>>,
    path: String,
}

impl BootFiles {
    pub(in crate::player_il2cpp) fn new(files: impl Files + 'static, data: &str) -> Self {
        Self(Rc::new(Capture {
            files: RefCell::new(Some(Box::new(files))),
            metadata: RefCell::default(),
            path: format!("{data}/il2cpp_data/Metadata/global-metadata.dat"),
        }))
    }

    fn restore(self, m: &mut Machine) -> Option<Arc<Vec<u8>>> {
        // Both handles are consumed here. The guest resumes using its original
        // Files object even if metadata is absent, malformed or unrecognized.
        m.files = self.0.files.take().expect("boot files already restored");
        self.0.metadata.take()
    }

    pub(in crate::player_il2cpp) fn populate(
        self, m: &mut Machine, guest: &Il2Cpp, vm: &mut Runtime,
    ) -> Res<MetadataMap> {
        let bytes = self.restore(m);
        let literals = bytes.as_deref().and_then(|bytes| {
            match crysirror_il2cpp::Metadata::parse(bytes).and_then(|md| md.enum_literals()) {
                Ok(index) => Some(index),
                Err(e) => {
                    eprintln!("unity il2cpp-guest: enum defaults unavailable: {e}");
                    None
                }
            }
        });
        super::reflect(m, guest, vm, literals.as_ref())
    }

    fn with<T>(&self, f: impl FnOnce(&dyn Files) -> T) -> T {
        f(self.0.files.borrow().as_deref().expect("files used after boot"))
    }
}

impl Files for BootFiles {
    fn read(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        let data = self.with(|f| f.read(path))?;
        if path.eq_ignore_ascii_case(&self.0.path) {
            self.0.metadata.borrow_mut().get_or_insert_with(|| data.clone());
        }
        Some(data)
    }
    fn stat(&self, p: &str) -> Option<Stat> { self.with(|f| f.stat(p)) }
    fn list(&self, p: &str) -> Vec<String> { self.with(|f| f.list(p)) }
    fn modified(&self, p: &str) -> Option<SystemTime> { self.with(|f| f.modified(p)) }
    fn writable(&self, p: &str) -> bool { self.with(|f| f.writable(p)) }
    fn create_dir(&self, p: &str) -> io::Result<()> { self.with(|f| f.create_dir(p)) }
    fn write(&self, p: &str, data: &[u8]) -> io::Result<()> { self.with(|f| f.write(p, data)) }
}

#[test]
fn guest_enum_capture_reuses_only_the_boot_read_and_releases_it() -> crysirror_guest_x64::Res<()> {
    use std::cell::Cell;
    struct Source(Rc<Cell<usize>>);
    impl Files for Source {
        fn read(&self, _: &str) -> Option<Arc<Vec<u8>>> {
            self.0.set(self.0.get() + 1);
            Some(Arc::new(vec![1, 2, 3]))
        }
        fn stat(&self, _: &str) -> Option<Stat> { Some(Stat::File(3)) }
    }
    let count = Rc::new(Cell::new(0));
    let files = BootFiles::new(Source(count.clone()), "Game_Data");
    let mut machine = Machine::new(Box::new(files.clone()), false)?;
    let path = "Game_Data/il2cpp_data/Metadata/global-metadata.dat";
    let other = machine.files.read("Other_Data/il2cpp_data/Metadata/global-metadata.dat").unwrap();
    assert_eq!(Arc::strong_count(&other), 1);
    assert!(!machine.files.writable(path));
    let loaded = machine.files.read(path).unwrap();
    let captured = files.restore(&mut machine).unwrap();
    assert!(Arc::ptr_eq(&loaded, &captured));
    assert_eq!(count.get(), 2);
    let weak = Arc::downgrade(&captured);
    drop((loaded, captured));
    assert!(weak.upgrade().is_none());
    let later = machine.files.read(path).unwrap();
    assert_eq!(Arc::strong_count(&later), 1);
    assert_eq!(count.get(), 3);
    Ok(())
}
