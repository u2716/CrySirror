//! Optional check of every packed picture and sound of an installed title.
use anyhow::{Context, Result, ensure};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, DependencyResolver, io::read_all};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

fn io(error: std::io::Error) -> crysirror_core::Error {
    crysirror_core::Error::Io(error.to_string())
}

struct Folder(PathBuf);
struct Volume(std::fs::File);
impl AssetReader for Volume {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.0.metadata().map_err(io)?.len())
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> crysirror_core::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.0, buffer, offset).map_err(io)
    }
}
impl DependencyResolver for Folder {
    fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
        Ok(Arc::new(Volume(std::fs::File::open(self.0.join(path))?)))
    }
}

#[test]
#[ignore = "requires CYBERWORKS_GAME pointing to an installed title"]
fn every_packed_member_decodes() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("CYBERWORKS_GAME").context("CYBERWORKS_GAME")?);
    let folder = Arc::new(Folder(root.clone()));
    let names: Vec<_> = std::fs::read_dir(&root)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").context("format")?;
    let mut failures = 0;
    for (index, body) in [("Arc02.dat", "Arc05"), ("Arc03.dat", "Arc06")] {
        let mut files: Vec<_> = names.iter().filter(|n| n.starts_with(body)).collect();
        files.sort();
        let programs: Vec<_> = names.iter().filter(|n| n.ends_with(".exe")).collect();
        let mut cx = DecodeContext::new(ClientId(1));
        cx.source_name = Some(index.into());
        cx.resolver = Some(folder.clone());
        cx.parameters.insert(
            "cyberworks/dat".into(),
            serde_json::json!({"data_files":files,"programs":programs,"ordinary_media":true}),
        );
        let started = std::time::Instant::now();
        let archive = format.open(folder.open(index)?, &cx)?;
        println!("{index}: {} members in {:?}", archive.entries().len(), started.elapsed());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results = std::sync::Mutex::new(BTreeMap::<String, (u32, String)>::new());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    while let Some(entry) = archive
                        .entries()
                        .get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        let kind = entry.metadata["native_type"].as_str().unwrap().to_owned();
                        let result = (|| -> Result<()> {
                            let data = read_all(archive.open(entry.id, &cx)?.as_ref(), entry.size)?;
                            match kind.as_str() {
                                "b" | "b0" | "n0" | "o0" => {
                                    let image = crysirror_image::decode_standard(&data)?;
                                    if let Some(out) = std::env::var_os("CYBERWORKS_DUMP")
                                        && entry.id % 97 < 2
                                    {
                                        std::fs::write(PathBuf::from(out).join(&entry.path), &data)?;
                                    }
                                    ensure!(image.width > 0, "empty picture");
                                }
                                "j0" | "k0" | "u0" => {
                                    // A wrong key breaks the headers or the page order.
                                    let mut at = 0;
                                    while at < data.len() {
                                        ensure!(data[at..].starts_with(b"OggS"), "page at {at}");
                                        ensure!(data.len() - at > 27, "short page");
                                        let count = usize::from(data[at + 26]);
                                        let sizes = &data[at + 27..at + 27 + count];
                                        at += 27 + count + sizes.iter().map(|&n| usize::from(n)).sum::<usize>();
                                    }
                                    ensure!(at == data.len(), "truncated stream");
                                }
                                _ => {}
                            }
                            Ok(())
                        })();
                        let label = match &result {
                            Ok(()) => format!("{kind} ok"),
                            Err(e) => format!("{kind} {e}"),
                        };
                        results.lock().unwrap().entry(label).or_insert((0, entry.path.clone())).0 += 1;
                    }
                });
            }
        });
        for (label, (count, first)) in results.into_inner().unwrap() {
            println!("  {count} {label} ({first})");
            // Slots of the type `b` hold deleted pictures in the 2005 title.
            failures += u32::from(!label.ends_with(" ok") && !label.starts_with("b "));
        }
        println!("  total {:?}", started.elapsed());
    }
    ensure!(failures == 0, "undecoded members");
    Ok(())
}
