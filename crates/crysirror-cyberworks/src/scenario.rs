// SPDX-License-Identifier: MPL-2.0
//! Recognize the supported 2018 M stream by its complete record grammar.
//! A numeric .a0 name alone doesn't identify the command ABI or the year.
//! Recognition never runs the interpreter, opens media, or invokes a callback.
use super::*;
use script::Arg::{self, Address as A, Number as N};

// N = literal, A = address. A wildcard is a value operand (N or A).
// S bytes are stored separately. M#139 additionally requires S before N.
pub(super) fn signature(op: i32, args: &[Arg], string: bool) -> bool {
    if string {
        return matches!((op, args), (59 | 60, []) | (139, [N(_)]));
    }
    match op {
        17
        | 21
        | 24
        | 26
        | 30
        | 33
        | 34
        | 45
        | 49
        | 51..=58
        | 61
        | 62
        | 65..=67
        | 70
        | 71
        | 73..=76
        | 82..=87
        | 95
        | 97..=99
        | 101..=104
        | 107
        | 108
        | 116..=121
        | 123
        | 126
        | 130
        | 148
        | 151..=154
        | 156..=160
        | 162
        | 163
        | 168
        | 170 => args.is_empty(),
        0..=2
        | 9
        | 10
        | 16
        | 18
        | 22
        | 23
        | 25
        | 27
        | 31
        | 35
        | 39
        | 41
        | 44
        | 46..=48
        | 77
        | 90
        | 92..=94
        | 106
        | 109
        | 112
        | 114
        | 122
        | 132
        | 135
        | 138
        | 150
        | 155
        | 164 => matches!(args, [N(_)]),
        11 | 32 | 37 | 43 | 72 | 79 | 96 | 105 | 115 | 131 | 147 | 166 => {
            matches!(args, [N(_), N(_)])
        }
        36 | 40 | 91 | 100 | 110 | 111 | 134 => matches!(args, [N(_), N(_), N(_)]),
        50 | 127 => matches!(args, [N(_), N(_), N(_), N(_)]),
        3 => matches!(args, [A(_), _]),
        4..=7 | 146 => matches!(args, [A(_), _, _]),
        8 => matches!(args, [_, N(33 | 60..=62 | 91 | 93), _, N(_)]),
        13 | 29 | 68 | 69 => matches!(args, [] | [N(_)]),
        19 | 42 | 136 => matches!(args, [A(_), N(_)]),
        28 => matches!(args, [N(_), A(_), N(_)]),
        63 | 64 | 129 | 161 => matches!(args, [A(_)]),
        80 | 81 | 143 | 149 | 167 => args.len() == 1,
        124 => matches!(args, [N(_), _, _]),
        125 => matches!(args, [N(_), _, A(_)]),
        128 => matches!(args, [N(_), _]),
        137 => matches!(args, [N(_), _, _, _]),
        144 => matches!(args, [N(0..=9), A(_)]),
        145 => matches!(args, [A(_), _, _, _, _]),
        165 => matches!(args, [_, N(_)]),
        _ => false,
    }
}
fn layer(args: &[Arg]) -> bool {
    matches!(args,
       [N(0),_,N(_)] |
       [N(1),N(_),_,N(_),_,N(_)] |
       [N(2..=4 | 6 | 8..=10),_,N(_),N(_),N(_)] |
       [N(5),N(115)] |
       [N(5),N(1..=3),N(_),N(_)] |
       [N(7),N(0),N(_),N(_)]
    ) || matches!(args,[N(7),N(code)] if *code!=0)
}

impl Script {
    pub(super) fn check_profile(&self) -> Result<bool> {
        let mut executable = false;
        for (pc, r) in self.records.iter().enumerate() {
            match r.op {
                Instruction::Text(_) => {}
                Instruction::Label(n) => {
                    ensure!(
                        n == 0 && r.args.is_empty() && r.string.is_none(),
                        "record {pc}: invalid ML label"
                    );
                }
                Instruction::Command(op) => {
                    ensure!(
                        script::native_handler(op).is_some(),
                        "record {pc}: unsupported Cyberworks M# {op}"
                    );
                    ensure!(
                        signature(op, &r.args, r.string.is_some()),
                        "record {pc}: invalid operands for Cyberworks M# {op}"
                    );
                    executable = true;
                }
                Instruction::Layer(slot) => {
                    ensure!(
                        (0..4096).contains(&slot) && r.string.is_none() && layer(&r.args),
                        "record {pc}: invalid Cyberworks M$ selector or operands"
                    );
                    executable = true;
                }
            }
            if let Some(s) = &r.string {
                message::plain_text(s)
                    .with_context(|| format!("record {pc}: unsupported Cyberworks S encoding"))?;
            }
        }
        Ok(executable)
    }
}

impl Config {
    pub(super) fn validate_scenes(&self) -> Result<()> {
        if self.script_paths.is_empty() {
            return Ok(());
        }
        ensure!(
            self.script_paths.len() <= 65536 && self.script_paths.contains_key(&0),
            "invalid Cyberworks scenario catalog"
        );
        for (&id, path) in &self.script_paths {
            VfsPath::new(Mount::Asset, path)?;
            if id >= 0 && path == &format!("{}/{id}.dat", self.scripts) {
                continue;
            }
            let file = path.rsplit('/').next().unwrap_or_default();
            let (stem, ext) = file
                .rsplit_once('.')
                .context("missing scenario extension")?;
            ensure!(
                id >= 0
                    && ext.eq_ignore_ascii_case("a0")
                    && stem.bytes().all(|c| c.is_ascii_digit())
                    && stem.parse::<i32>() == Ok(id),
                "invalid Cyberworks scenario name for {id}"
            );
        }
        Ok(())
    }
    pub(super) fn scenario_path(&self, scene: i32) -> Result<VfsPath> {
        if self.script_paths.is_empty() {
            return Ok(VfsPath::new(
                Mount::Asset,
                &format!("{}/{scene}.dat", self.scripts),
            )?);
        }
        let file = self
            .script_paths
            .get(&scene)
            .with_context(|| format!("missing Cyberworks scenario {scene}"))?;
        Ok(VfsPath::new(Mount::Asset, file)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signatures_cover_exactly_the_2018_dispatch_entries() {
        let examples: &[&[Arg]] = &[
            &[],
            &[N(0)],
            &[A(1)],
            &[N(0), N(0)],
            &[A(1), N(0)],
            &[N(0), A(1)],
            &[N(0), A(1), N(0)],
            &[A(1), N(0), N(0)],
            &[N(0), N(0), A(1)],
            &[N(0); 3],
            &[N(0); 4],
            &[N(1), N(61), N(2), N(0)],
            &[A(1), N(0), N(1), N(2), N(3)],
        ];
        for id in -1..=171 {
            let admitted = examples
                .iter()
                .any(|args| signature(id, args, false) || signature(id, args, true));
            assert_eq!(admitted, script::native_handler(id).is_some(), "M# {id}");
        }
    }

    #[test]
    fn serialized_scene_map_accepts_only_canonical_dat_members() -> Result<()> {
        let mut cfg: Config = serde_json::from_value(json!({
            "scripts":"cyber-scripts","canvas":[1280,720],
            "script_paths":{"0":"cyber-scripts/0.dat","3":"cyber-scripts/3.dat"}
        }))?;
        cfg.validate_scenes()?;
        assert_eq!(cfg.scenario_path(3)?.relative(), "cyber-scripts/3.dat");
        assert!(cfg.scenario_path(2).is_err());
        cfg.script_paths.remove(&0);
        assert!(cfg.validate_scenes().is_err());
        Ok(())
    }

    #[test]
    fn loose_mapping_preserves_names_and_does_not_fall_back() -> Result<()> {
        let mut cfg: Config = serde_json::from_value(json!({"scripts":"a","canvas":[640,480]}))?;
        assert_eq!(cfg.scenario_path(2)?.relative(), "a/2.dat");
        cfg.script_paths.insert(0, "000000.A0".into());
        cfg.script_paths.insert(1, "1.a0".into());
        cfg.validate_scenes()?;
        assert_eq!(cfg.scenario_path(0)?.relative(), "000000.A0");
        assert!(cfg.scenario_path(2).is_err());
        cfg.script_paths.insert(1, "a/1.dat".into());
        cfg.validate_scenes()?;
        assert_eq!(cfg.scenario_path(1)?.relative(), "a/1.dat");
        for name in ["1.a", "../1.a0", "2.a0", "abc.a0", "a/2.dat", "other/1.dat"] {
            cfg.script_paths.insert(1, name.into());
            assert!(cfg.validate_scenes().is_err());
        }
        Ok(())
    }
    #[test]
    fn recognition_requires_known_executable_records_and_checks_the_tail() -> Result<()> {
        let title = b"\x07\0\0\0S\x02\0\0\0ok".as_slice();
        let exit = b"\x07\0\0\0M#NG\0\0\0".as_slice();
        let label = b"\x07\0\0\0MLN\0\0\0\0".as_slice();
        assert!(!recognizes_scenario(b"plain text")?);
        assert!(!recognizes_scenario(&[title, label].concat())?);
        assert!(recognizes_scenario(&[title, label, exit].concat())?);
        for tail in [
            b"\x07\0\0\0M#N\xa9\0\0\0".as_slice(),
            b"\x07\0\0\0M#N\x03\0\0\0",
            b"\x0c\0\0\0M$N\0\0\0\0N\x0b\0\0\0",
            b"\x07\0\0\0MLN\x01\0\0\0",
            b"\x07\0\0\0S\x02\0\0\0x",
        ] {
            assert!(recognizes_scenario(&[exit, tail].concat()).is_err());
        }
        Ok(())
    }
}
