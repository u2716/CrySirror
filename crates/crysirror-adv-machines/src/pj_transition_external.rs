// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 80010D04 uses GAME.ini modules, not the built-in wipe IDs.
//! Never load a game DLL. Distinguish a genuinely vacant slot (473B62)
//! from an effect whose renderer has not been implemented.
use super::*;

#[derive(Default)]
pub(super) struct Extensions {
    // 41BFF1 allocates 0x8c0 bytes for the title, icon and 32 names.
    // Retain no host paths or executable data.
    declarations: u32,
}
impl Extensions {
    fn parse(data: &[u8]) -> Result<Self> {
        let mut result = Self::default();
        for bytes in data.split(|&b| b == b'\n') {
            let bytes = bytes.split(|&b| b == 0).next().unwrap_or_default();
            let Some(eq) = bytes.iter().position(|&b| b == b'=') else {
                continue;
            };
            if !bytes[..eq].trim_ascii().eq_ignore_ascii_case(b"module") {
                continue;
            }
            // 41C0B9 reads the index and the name separately. 41A750
            // permits quoted spaces and stops at the next delimiter.
            let (index, rest) = bytes[eq + 1..]
                .iter()
                .position(|&b| b == b',')
                .map(|i| (&bytes[eq + 1..eq + 1 + i], &bytes[eq + 2 + i..]))
                .context("malformed PJADV GAME.ini module declaration")?;
            let index = std::str::from_utf8(index.trim_ascii())?;
            let index = if let Some(x) = index
                .strip_prefix("0x")
                .or_else(|| index.strip_prefix("0X"))
            {
                u32::from_str_radix(x, 16)?
            } else {
                index.parse::<u32>()?
            };
            ensure!(
                index < 32,
                "PJADV GAME.ini module index {index} out of range"
            );
            let mut quoted = false;
            let mut len = 0;
            for &byte in rest.trim_ascii_start() {
                match byte {
                    b'"' => quoted = !quoted,
                    b' ' if !quoted => break,
                    b'\r' | b'\t' | b',' | b'=' => break,
                    _ => len += 1,
                }
            }
            ensure!(!quoted && len < 64, "bad PJADV GAME.ini module name");
            if len > 0 {
                result.declarations |= 1 << index;
            }
        }
        Ok(result)
    }
    fn declared(&self, slot: i32) -> bool {
        // 4058C2 clears EBX. The scan at 405CAA advances the *name*
        // pointer, passing the unchanged EBX as the destination each time.
        // Thus all nonempty declarations target slot zero (405CB9).
        slot == 0 && self.declarations != 0
    }
}

impl Script {
    pub(crate) fn load_extensions(
        &mut self,
        fs: &dyn ClientStorage,
        roots: &[String],
    ) -> Result<()> {
        // Check decoded instruction boundaries, not inline table data.
        if !self
            .starts
            .iter()
            .zip(self.code.chunks_exact(4))
            .any(|(&start, bytes)| start && bytes == 0x80010d04u32.to_le_bytes())
        {
            return Ok(());
        }
        for root in std::iter::once("").chain(roots.iter().map(String::as_str)) {
            let Some(name) = fs
                .list(Mount::Asset, root)?
                .into_iter()
                .find(|n| n.eq_ignore_ascii_case("game.ini"))
            else {
                continue;
            };
            let path = if root.is_empty() {
                name
            } else {
                format!("{root}/{name}")
            };
            let stream = fs.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
            self.extensions = Extensions::parse(&read_all(stream.as_ref(), 1 << 20)?)?;
            break;
        }
        Ok(())
    }
    pub(super) fn external_transition(&self, s: &mut State, pos: usize) -> Result<Output> {
        let arg = |i: usize| value(s, word(&self.code, pos + 4 * i)?);
        let (slot, duration, flags) = (arg(1)?, arg(2)?, arg(3)?);
        // 4165B5 sets both plane replacement flags independently of
        // effect availability. The low bit suppresses input skipping.
        s.pj.planes.presented(flags);
        if !s.pj.weather.enabled || (flags & 1 == 0 && s.pj.skip & 15 != 0) {
            // 416571 selects wait state 8. 41959A -> 43A9B0 draws the
            // normal screen once, without consulting the extension table.
            s.pj.ui.sweep_glyphs();
            s.scene.reveal(0);
            return Ok(Output::Frame);
        }
        // 472C30 zeroes 0x640 bytes. 473B40 indexes by a 0x64 stride.
        ensure!(
            (0..16).contains(&slot),
            "PJADV transition module slot {slot} out of range"
        );
        ensure!(
            !self.extensions.declared(slot),
            "unsupported PJADV external transition in slot {slot} ({duration} ms, flags {flags:#x}): native SetMode/Start/DrawFrame/End provider required"
        );
        // 472C59 -> 473B62 returns zero for an empty slot. 416618
        // then falls through without entering state 10 or presenting.
        // Flag 2 only restarts the timer *after* a successful Start.
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct ModuleFs;
    impl ClientStorage for ModuleFs {
        fn list(&self, mount: Mount, root: &str) -> crysirror_core::Result<Vec<String>> {
            assert_eq!(mount, Mount::Asset);
            match root {
                "" => Ok(vec![]),
                "archive" => Ok(vec!["GaMe.InI".into(), "alpha.dll".into()]),
                _ => panic!("unexpected lookup {root}"),
            }
        }
        fn read(&self, path: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
            assert_eq!(path.mount(), Mount::Asset);
            assert_eq!(path.relative(), "archive/GaMe.InI");
            Ok(b";module=0,ignored\nmodule=0x1f,alpha.dll\n".to_vec())
        }
        fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
            panic!("unexpected write")
        }
        fn remove(&self, _: &VfsPath) -> crysirror_core::Result<()> {
            panic!("unexpected delete")
        }
    }
    fn script(words: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|x| x.to_le_bytes()));
        let mut files = b"PJADV_FL0001".to_vec();
        files.extend(1u32.to_le_bytes());
        files.extend(b"scene.epa");
        files.resize(48, 0);
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.put(0x40000000, 19)?;
        Ok((Script::new(code, vec![], files)?, s))
    }
    #[test]
    fn pj_ext_transition_vacant_slot_arms_replacement_without_drawing_or_waiting() -> Result<()> {
        for flags in [0, 2, 4, 6] {
            let (mut p, mut s) = script(&[
                0x80010d04, 0x30000001, 0x30000002, 0x30000003, 0x80010104, 3, 1, 3,
            ])?;
            p.extensions = Extensions::parse(b"gametitle=Test\r\nicon=test.ico\r\n")?;
            s.put(0x30000001, 0)?;
            s.put(0x30000002, 900)?;
            s.put(0x30000003, flags)?;
            for (slot, upper) in [(1, false), (2, true)] {
                s.pj.planes.assign(&mut s.scene, slot, upper, 3)?;
                s.scene.pictures.insert(slot, "old.epa".into());
            }
            s.scene.dirty = false;
            s.pj.timers.insert(0, 20);
            assert!(matches!(p.step(&mut s)?, Output::Continue));
            assert_eq!(s.pc, 48);
            assert_eq!(s.ints[&0x40000000], 19);
            assert_eq!(s.pj.timers[&0], 20);
            assert!(!s.scene.dirty);
            assert_eq!(s.scene.delay, 0);
            assert_eq!(s.scene.pictures.len(), 2);
            let Output::Picture(slot, name) = p.step(&mut s)? else {
                bail!("missing background")
            };
            s.scene.pictures.insert(slot, name);
            let layers = s.scene.layers([1280, 720]);
            assert_eq!(layers[&100005]["paint"]["asset"], "scene.epa");
            for old in [100003, 100004] {
                assert_eq!(layers.contains_key(&old), flags & 4 != 0);
            }
        }
        Ok(())
    }
    #[test]
    fn pj_ext_transition_native_fast_path_draws_one_unblended_frame() -> Result<()> {
        for (enabled, skip, flags) in [(false, 0, 1), (true, 1, 2), (true, 8, 0)] {
            let (mut p, mut s) = script(&[0x80010d04, 0, 900, flags])?;
            p.extensions = Extensions::parse(b"module = 7, \"example wipe.dll\"\r\n")?;
            s.pj.weather.enabled = enabled;
            s.pj.skip = skip;
            s.scene.pictures.insert(-1, "old.epa".into());
            let old = s.scene.layers([1280, 720]);
            s.scene.pictures.insert(-1, "new.epa".into());
            s.scene.transition(6, 300, &old);
            s.scene.dirty = false;
            assert!(matches!(p.step(&mut s)?, Output::Frame));
            assert!(s.scene.dirty);
            assert_eq!(s.scene.delay, 0);
            let out = s.scene.layers([1280, 720]);
            assert_eq!(out[&100001]["paint"]["asset"], "new.epa");
            assert!(!out.contains_key(&400001));
            assert_eq!(s.ints[&0x40000000], 19);
        }
        Ok(())
    }
    #[test]
    fn pj_ext_transition_declared_renderer_never_becomes_a_builtin_wipe() -> Result<()> {
        let (mut p, mut s) = script(&[0x80010d04, 7, 300, 1, 0x80010d04, 0, 300, 1])?;
        // Scan only executable SF words. An extension ID inside an
        // inline data block must not trigger any configuration lookup.
        let (mut inline, _) = script(&[0x01008002, 1, 0x80010d04])?;
        inline.load_extensions(&ModuleFs, &["not-scanned".into()])?;
        p.load_extensions(&ModuleFs, &["archive".into()])?;
        assert_eq!(p.extensions.declarations, 1 << 31);
        s.pj.skip = 1;
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        let e = p
            .step(&mut s)
            .err()
            .context("expected unsupported renderer")?;
        assert!(e.to_string().contains("DrawFrame"));
        assert_eq!(s.scene.delay, 0);
        assert!(Extensions::parse(b"module=32,out").is_err());
        assert!(Extensions::parse(b"module=0,\"unterminated").is_err());
        Ok(())
    }
    #[test]
    fn pj_ext_transition_rejects_invalid_indices_and_resolves_duration_before_skip() -> Result<()> {
        for slot in [16, 0x0fffffff] {
            let (p, mut s) = script(&[0x80010d04, slot, 0, 0])?;
            assert!(p.step(&mut s).is_err());
        }
        let (p, mut s) = script(&[0x80010d04, 0, 0x80000000, 0])?;
        s.pj.weather.enabled = false;
        assert!(p.step(&mut s).is_err());
        Ok(())
    }
}
