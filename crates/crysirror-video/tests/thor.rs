// SPDX-License-Identifier: MPL-2.0
use anyhow::Result;
use crysirror_video::theora;
use std::{fs::File, io::Read, path::PathBuf};

#[test]
#[ignore = "requires a local THOR movie directory"]
fn installed_thor_tracks() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("CRYSIRROR_THOR_MOVIES").expect("movie directory"));
    let mut count = 0;
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path();
        if path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("dat"))
        {
            continue;
        }
        let mut header = [0; 44];
        File::open(&path)?.read_exact(&mut header)?;
        let width = u32::from_le_bytes(header[28..32].try_into()?);
        let audio = header[40..44] != [0; 4];
        let mut file = File::open(&path)?;
        assert!(theora::is_input(&mut file)?);
        let frames = theora::decode_video(
            file,
            || false,
            |f| {
                assert_eq!(f.width, width);
                assert_eq!(f.rgba.len(), (f.width * f.height * 4) as usize);
                Ok(false)
            },
        )?;
        assert_eq!(frames.outputs, 1);
        let chunks = theora::decode_audio(
            File::open(&path)?,
            || false,
            |c| {
                assert!(c.sample_rate > 0 && c.channels > 0 && !c.samples.is_empty());
                Ok(false)
            },
        )?;
        assert_eq!(chunks.outputs, if audio { 1 } else { 0 });
        // Exercise the in-memory route only for small animation clips.
        if path.metadata()?.len() < 8 << 20 {
            let mut stream = crysirror_video::open(std::fs::read(&path)?)?;
            assert_eq!(stream.info().width, width);
            let frame = stream.next_frame()?.expect("missing first picture");
            stream.rewind()?;
            let again = stream.next_frame()?.expect("missing picture after rewind");
            assert_eq!(frame.pts_ms, again.pts_ms);
            assert!(frame.rgba == again.rgba);
        }
        count += 1;
        eprintln!("{} width {width}, audio {audio}", path.display());
    }
    assert!(count > 0);
    Ok(())
}
