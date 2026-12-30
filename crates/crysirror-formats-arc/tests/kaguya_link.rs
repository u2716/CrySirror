// SPDX-License-Identifier: MPL-2.0
use crysirror_core::{
    service::{AssetReader, MemoryAssetReader},
    state::ClientId,
};
use crysirror_resource::{DecodeContext, read_all};
use std::sync::Arc;

fn append(b: &mut Vec<u8>, name: u8, flag: u16, payload: &[u8]) {
    b.extend((17 + payload.len() as u32).to_le_bytes());
    b.extend(flag.to_le_bytes());
    b.extend([0; 7]);
    b.extend(2u16.to_le_bytes());
    b.extend([name, 0]);
    b.extend(payload);
}

fn archive(flag: u16, payload: &[u8]) -> Vec<u8> {
    let mut b = b"LINK6\0\0\x03bgd".to_vec();
    append(&mut b, b'x', flag, payload);
    b.extend([0; 4]);
    b
}

#[test]
fn link6_bmr_reports_logical_size_and_leaves_unflagged_files_alone() {
    let mut packed = b"BMR\0".to_vec();
    for n in [1u32, 0, 1, 0] {
        packed.extend(n.to_le_bytes());
    }
    // Single-leaf Huffman tree containing 'A'.
    packed.extend([0x20, 0x80]);
    let cx = DecodeContext::new(ClientId(1));
    let reader = crysirror_formats_arc::legacy_archive("kaguya/link6").unwrap();
    for (flag, expected) in [(2, b"A".as_slice()), (0, packed.as_slice())] {
        let input = Arc::new(MemoryAssetReader(Arc::from(archive(flag, &packed))));
        let volume = reader.open(input, &cx).unwrap();
        let entry = &volume.entries()[0];
        assert_eq!(entry.size, expected.len() as u64);
        let file = volume.open(entry.id, &cx).unwrap();
        assert_eq!(read_all(file.as_ref(), 64).unwrap(), expected);
    }
}

#[test]
fn link6_missing_parameters_only_block_the_affected_member() {
    let mut b = b"LINK6\0\0\x03vrm".to_vec();
    struct Guarded {
        reader: MemoryAssetReader,
        unavailable: std::ops::Range<u64>,
    }
    impl AssetReader for Guarded {
        fn len(&self) -> crysirror_core::Result<u64> {
            self.reader.len()
        }
        fn read_at(&self, at: u64, buf: &mut [u8]) -> crysirror_core::Result<usize> {
            assert!(
                at >= self.unavailable.end || at + buf.len() as u64 <= self.unavailable.start,
                "unused member payload read at {at}"
            );
            self.reader.read_at(at, buf)
        }
    }
    let payload = b"unavailable";
    append(&mut b, b'x', 4, payload);
    let unavailable = (b.len() - payload.len()) as u64..b.len() as u64;
    append(&mut b, b'y', 0, b"readable");
    b.extend([0; 4]);
    let reader = crysirror_formats_arc::legacy_archive("kaguya/link6").unwrap();
    let cx = DecodeContext::new(ClientId(1));
    let input = Arc::new(Guarded {
        reader: MemoryAssetReader(Arc::from(b)),
        unavailable,
    });
    let volume = reader.open(input, &cx).unwrap();
    let entries = volume.entries();
    assert_eq!(entries.len(), 2);
    let err = volume
        .open(entries[0].id, &cx)
        .err()
        .expect("missing profile");
    assert!(
        err.to_string()
            .contains("missing native archive parameters")
    );
    let file = volume.open(entries[1].id, &cx).unwrap();
    assert_eq!(read_all(file.as_ref(), 64).unwrap(), b"readable");
}

#[test]
fn link6_invalid_name_length_is_still_a_mount_error() {
    let mut b = archive(4, b"unused");
    b[24..26].copy_from_slice(&100u16.to_le_bytes());
    let reader = crysirror_formats_arc::legacy_archive("kaguya/link6").unwrap();
    let cx = DecodeContext::new(ClientId(1));
    let input = Arc::new(MemoryAssetReader(Arc::from(b)));
    let err = reader.open(input, &cx).err().expect("invalid index");
    assert!(format!("{err:#}").contains("invalid LINK name length"));
}
