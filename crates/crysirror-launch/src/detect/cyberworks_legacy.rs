// SPDX-License-Identifier: MPL-2.0
//! Plain index / payload pairs, without assuming that a file name identifies
//! the VM profile or the role. Mount media only from the selected family.
use super::find;

pub(super) type Pair = (&'static str, &'static str);

// b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0, ArcFormats/Cyberworks/ArcDAT.cs,
// OldArcNameParser, DatNameParser and ArcNameParser. The dSo index really
// lacks the H suffix: see 456834ecf2e5686813802c37efd829310485c57d,
// src/dec/cyberworks/common/plugins.cc:33–35 and :47–51 for additional Arc pairs.
pub(super) const FAMILIES: &[&[Pair]] = &[
    &[
        ("Arc00.dat", "Arc02.dat"),
        ("Arc01.dat", "Arc03.dat"),
        ("Arc04.dat", "Arc05.dat"),
    ],
    &[
        ("dPih.dat", "dPi.dat"),
        ("dSch.dat", "dSc.dat"),
        ("dSo.dat", "dSoh.dat"),
    ],
    &[
        ("data.01", "data.04"),
        ("data.02", "data.05"),
        ("data.03", "data.06"),
        ("data.07", "data.08"),
    ],
    &[
        ("Arc07.dat", "Arc08.dat"),
        ("Arc09.dat", "Arc10.dat"),
        ("Arc02.dat", "Arc05.dat"),
        ("Arc03.dat", "Arc06.dat"),
    ],
];

// These are ordinary media indices in the extended Arc family. A stray
// a0 member in either must never promote it to a startup directory.
pub(super) fn script_candidate(index: &str) -> bool {
    !index.eq_ignore_ascii_case("Arc02.dat") && !index.eq_ignore_ascii_case("Arc03.dat")
}

/// A case-sensitive source may contain two spellings of one Win32 volume.
/// Only check the index and payloads actually selected by this survey.
pub(super) fn ensure_unique_volumes(names: &[String], used: &[&str]) -> anyhow::Result<()> {
    for &name in used {
        let mut matches = names
            .iter()
            .filter(|entry| entry.eq_ignore_ascii_case(name));
        anyhow::ensure!(matches.next().is_some(), "missing Cyberworks volume {name}");
        anyhow::ensure!(
            matches.next().is_none(),
            "ambiguous Cyberworks volume name {name}"
        );
    }
    Ok(())
}

pub(super) fn parts<'a>(names: &'a [String], base: &str) -> Option<Vec<&'a str>> {
    let first = find(names, base)?;
    let (stem, extension) = first.rsplit_once('.')?;
    let mut files = vec![first.as_str()];
    // Named d* payloads only have the optional A part when their
    // corresponding index ends in H. Numbered extensions are complete names.
    let last = if ["dPi.dat", "dSc.dat"]
        .iter()
        .any(|n| base.eq_ignore_ascii_case(n))
    {
        'a'
    } else if ["Arc04.dat", "Arc05.dat", "Arc06.dat", "Arc08.dat"]
        .iter()
        .any(|n| base.eq_ignore_ascii_case(n))
    {
        'z'
    } else {
        return Some(files);
    };
    for suffix in 'a'..=last {
        let Some(file) = find(names, &format!("{stem}{suffix}.{extension}")) else {
            // A gap must not renumber later volumes. An index requiring the
            // missing part will fail in the shared DAT reader.
            break;
        };
        files.push(file.as_str());
    }
    Some(files)
}

#[cfg(test)]
mod tests {
    use super::{FAMILIES, ensure_unique_volumes, parts, script_candidate};

    #[test]
    fn rejects_colliding_indices_base_volumes_and_used_parts() {
        let used = ["Arc01.dat", "Arc04.dat", "Arc04a.dat"];
        for alias in ["ARC01.DAT", "arc04.DAT", "Arc04A.dat"] {
            let mut files = used.map(String::from).to_vec();
            files.push(alias.into());
            let error = ensure_unique_volumes(&files, &used).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("ambiguous Cyberworks volume name")
            );
        }
    }

    #[test]
    fn ignores_case_collisions_outside_selected_files() {
        let files = [
            "dSch.dat",
            "dSc.DAT",
            "dSca.dat",
            "dScA.DAT",
            "Arc05c.dat",
            "ARC05C.dat",
            "README",
            "readme",
        ]
        .map(String::from);
        ensure_unique_volumes(&files, &["DSCH.DAT", "dsc.dat"]).unwrap();
        assert!(ensure_unique_volumes(&files, &["dPi.dat"]).is_err());
    }

    #[test]
    fn extended_arc_keeps_media_out_of_scenario_candidates() {
        let family = FAMILIES
            .iter()
            .find(|f| f.contains(&("Arc07.dat", "Arc08.dat")))
            .unwrap();
        let starts: Vec<_> = family
            .iter()
            .filter(|(name, _)| script_candidate(name))
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(starts, ["Arc07.dat", "Arc09.dat"]);
        assert!(family.contains(&("Arc02.dat", "Arc05.dat")));
        assert!(family.contains(&("Arc03.dat", "Arc06.dat")));
    }

    #[test]
    fn preserves_directory_case_and_numeric_volume_order() {
        let files = [
            "Arc05b.DAT",
            "Arc06a.dat",
            "Arc05A.Dat",
            "ARC05.dat",
            "Arc06.dat",
        ]
        .map(String::from);
        assert_eq!(
            parts(&files, "Arc05.dat").unwrap(),
            ["ARC05.dat", "Arc05A.Dat", "Arc05b.DAT"]
        );
        assert_eq!(
            parts(&files, "Arc06.dat").unwrap(),
            ["Arc06.dat", "Arc06a.dat"]
        );
    }

    #[test]
    fn never_compacts_absent_volume_ids() {
        let files = ["Arc04.dat", "Arc04b.dat", "Arc05a.dat", "Arc04a.dat.bak"].map(String::from);
        assert_eq!(parts(&files, "Arc04.dat").unwrap(), ["Arc04.dat"]);
        assert!(parts(&files, "Arc05.dat").is_none());
    }

    #[test]
    fn named_volumes_keep_only_documented_secondary_parts() {
        let files = [
            "dPI.dat",
            "DPiA.DAT",
            "DPiB.dat",
            "dSc.dat",
            "dSca.dat",
            "dSoh.dat",
            "dSoha.dat",
            "data.04",
            "dataa.04",
        ]
        .map(String::from);
        assert_eq!(parts(&files, "dPi.dat").unwrap(), ["dPI.dat", "DPiA.DAT"]);
        assert_eq!(parts(&files, "dSc.dat").unwrap(), ["dSc.dat", "dSca.dat"]);
        assert_eq!(parts(&files, "dSoh.dat").unwrap(), ["dSoh.dat"]);
        assert_eq!(parts(&files, "data.04").unwrap(), ["data.04"]);
    }
}
