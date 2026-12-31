// SPDX-License-Identifier: MPL-2.0
//! 0x47ad90 installs a BIN with three callbacks. 0x47afa0 preserves
//! the issuing VM's wait state, and the variable bank survives calls.
use super::*;

pub(super) struct Receiver {
    pub name: String,
    script: Arc<Script>,
    machine: Machine,
    vars: Memory,
    returns: Vec<Return>,
    wait: Option<Wait>,
    selector: Option<u16>,
    update: i32,
    exit: i32,
    halted: bool,
    closing: bool,
}
impl Receiver {
    pub fn new(
        name: String,
        script: Arc<Script>,
        [update, init, exit]: [i32; 3],
        args: [i32; 8],
    ) -> Result<Self> {
        let mut vars = blank(&script);
        let machine = if init >= 0 {
            Machine::at_entry(&script, &mut vars, init as u32, args)?
        } else {
            Machine::load(&script, &mut vars)?
        };
        Ok(Self {
            name,
            script,
            machine,
            vars,
            returns: Vec::new(),
            wait: None,
            selector: None,
            update,
            exit,
            halted: init < 0,
            closing: false,
        })
    }
    pub fn close(&mut self) {
        if !self.closing {
            self.closing = true;
            self.update = self.exit;
            self.halted = true;
            self.wait = None;
        }
    }
    pub fn ready(&mut self) -> Result<bool> {
        if self.halted {
            if self.update < 0 {
                return Ok(false);
            }
            self.machine = Machine::callback(&self.script, self.update)?;
            self.halted = false;
        }
        Ok(true)
    }
    pub fn done(&self) -> bool {
        self.halted && self.closing
    }
    pub fn swap(&mut self, s: &mut Session) {
        use std::mem::swap;
        swap(&mut self.name, &mut s.name);
        swap(&mut self.script, &mut s.script);
        swap(&mut self.machine, &mut s.machine);
        swap(&mut self.vars, &mut s.vars);
        swap(&mut self.returns, &mut s.returns);
        swap(&mut self.wait, &mut s.wait);
        swap(&mut self.halted, &mut s.halted);
        swap(&mut self.selector, &mut s.last_selector);
    }
}
pub(super) fn release(
    storage: &dyn crysirror_core::service::ClientStorage,
    slots: &BTreeMap<i32, String>,
    path: &str,
) -> Result<()> {
    if !slots.values().any(|p| p == path) {
        storage.release_asset_bytes(Some(&VfsPath::new(Mount::Asset, path)?))?;
    }
    Ok(())
}
pub(super) fn preload(
    op: u16,
    args: &[Argument],
    names: Names<'_>,
    assets: &Assets,
) -> Result<(i32, String)> {
    let (arg, rest) = args.split_first().context("missing preload id")?;
    let [id] = integer(std::slice::from_ref(arg))?;
    ensure!((0..512).contains(&id), "invalid preload slot");
    let path = match op {
        163 | 164 => {
            let [index] = integer(rest)?;
            let (pack, table) = if op == 163 {
                ("visual", &assets.visuals)
            } else {
                ("stand", &assets.stands)
            };
            assets.path(
                pack,
                table.get(index as usize).context("invalid preload index")?,
            )?
        }
        161 | 162 | 165 => {
            ensure!(
                rest.len() == if op == 162 { 2 } else { 1 },
                "bad preload request"
            );
            let name = filename(names, rest[0])?;
            if op == 165 {
                assets
                    .path("se", &format!("{name}.ogg"))
                    .or_else(|_| assets.path("se", &format!("{name}.wav")))?
            } else {
                if op == 162 {
                    integer::<1>(&rest[1..])?;
                }
                assets
                    .path("system", &name)
                    .or_else(|_| assets.path("visual", &name))?
            }
        }
        _ => bail!("invalid preload type"),
    };
    Ok((id, path))
}

#[test]
fn callback_preserves_local_words_and_owner_wait() -> Result<()> {
    let mut data = vec![];
    for x in [
        7u32, 27, 2, 34, 0, 28, 0, 27, 3, 35, 0, 28, 0, 28, 0, 0, 0, 0,
    ] {
        data.extend(x.to_le_bytes())
    }
    let script = Arc::new(Script::parse(&data)?);
    let mut child = Receiver::new("child.bin".into(), script, [2, -1, 3], [0; 8])?;
    let mut s = Session {
        wait: Some(Wait::Key),
        ..Default::default()
    };
    for n in [1, 2, 1] {
        if n == 1 && child.vars.local.integers[0] == 2 {
            child.close();
        }
        assert!(child.ready()?);
        child.swap(&mut s);
        assert!(s.wait.is_none());
        let script = s.script.clone();
        assert_eq!(s.machine.run(&script, &mut s.vars, true, 64)?, Stop::End);
        s.halted = true;
        child.swap(&mut s);
        assert_eq!(child.vars.local.integers[0], n);
        assert!(matches!(s.wait, Some(Wait::Key)));
    }
    assert!(child.done());
    Ok(())
}
