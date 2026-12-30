// SPDX-License-Identifier: MPL-2.0
//! ShiinaRio: `RIO.INI`, or settings that begin with the engine's name, beside
//! `*.war` archives. The adapter opens the archives itself.
use super::*;
use crate::source_path::SourceFile;
use crysirror_shiinario::{Config, ENGINE_ID, setup};
use std::io::Read;

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    if with_ext(names, "war").next().is_none() {
        return Ok(None);
    }
    let read = |file: &str, limit: u64| -> Option<Vec<u8>> {
        let path = dir.join(file);
        if !path.is_file() {
            return None;
        }
        let mut data = Vec::new();
        SourceFile::open(path).ok()?.take(limit).read_to_end(&mut data).ok()?;
        Some(data)
    };
    let Some(file) = setup::settings_name(names, |n| read(n, 1 << 20)) else { return Ok(None) };
    let settings = setup::Settings::parse(&read(&file, 1 << 20).context("read the settings of ShiinaRio")?)
        .with_context(|| file.clone())?;
    let page = setup::code_page(names, |n| read(n, 256 << 20));
    let config = Config { encoding: page.map(|p| p.name().into()), ..Config::default() };
    Ok(Some(Plan {
        engine: "ShiinaRio",
        project: project(
            name,
            [settings.width as u32, settings.height as u32],
            ENGINE_ID,
            serde_json::to_value(config)?,
        ),
        evidence: vec![FileEvidence { path: file, identity: None }],
        profiles: Default::default(),
        mounts: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_beside_archives_are_claimed() -> Result<()> {
        let game = tempfile::tempdir()?;
        let dir = SourcePath::local(game.path());
        std::fs::write(game.path().join("RIO.INI"), b"[Rio v2.47]\r\nWindowWidth=1024\r\n")?;
        assert!(detect(&dir, &listing(&dir)?, "game")?.is_none());
        std::fs::write(game.path().join("Rio.war"), b"")?;
        let plan = detect(&dir, &listing(&dir)?, "game")?.unwrap();
        assert_eq!(plan.project["canvas"], json!([1024, 600]));
        assert_eq!(plan.project["clients"][0]["adapter"], ENGINE_ID);
        Ok(())
    }
}
