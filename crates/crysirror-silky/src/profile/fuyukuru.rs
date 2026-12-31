//! Reviewed 1.01 image and script bindings. Never execute the image.
use super::*;
use crate::mes::{ChoiceIndex, Module};
pub const PROFILE: &str = "fuyukuru-101";
pub const JAPANESE: &str = "fuyukuru_日文修复.exe";
pub const RETAIL: &str = "fuyukuru.exe";
pub const UPDATE: &str = "官方修正补丁备份/image/script.arc";
const JP: &str = "8ee70a1da42737ea4b15bccd4491d1c2a9ca9b2d2079533c9e7a8c66f3f715c2";
const V101: &str = "b5b163ceb979d9825c6586401da005d51a57f4005a93cf227ca304bf9e831988";
const V100: &str = "9797a7cb71955c0ddb4b4865e0e592166f82386a5e642bd25072922cf9d6d9fa";
const ORIGINAL: &str = "a0674244c970697e7e278b9aa52861e8ca93a7fe8fcc1675678876e8b2624174";
pub const PATCH: &str = "1cacd8ed2ff64ead155d6a424905d6b9d3b85019668df31d598488d574a07644";
pub const ATLAS: &str = "silky/layer/TITLE_P.AKB";
// SYS 22/0 in START configures the presenter. At FK004's first
// choice the oldest selectable message is 1813 of 2309.
pub(crate) const LOG_LINES: usize = 497;
pub(crate) fn log_areas(storage: &dyn ClientStorage) -> Result<Vec<Area>> {
    ensure!(
        dimensions(storage, "silky/layer/LOG_BG.AKB")? == CANVAS
            && dimensions(storage, "silky/layer/LOG_P.AKB")? == [1480, 920],
        "log atlas"
    );
    let b = read(storage, "silky/data/BACKLOG00.AREA", 4096)?;
    verify_bytes(
        &b,
        "0513fff8f2c23a595c9866def7d4e0614906f74a162d4c18e1770a4ba3cf437c",
        "BACKLOG00",
    )?;
    // Each of the three text panels and its speaker icon share one command.
    parse_areas(&b, "BACKLOG00", &[0, 1, 2])
}
pub const ATLAS_SIZE: [u32; 2] = [1700, 720];

pub fn matches_name(name: &str) -> bool {
    [JAPANESE, RETAIL]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

pub fn verify(name: &str, bytes: &[u8]) -> Result<()> {
    let hash = format!("{:x}", Sha256::digest(bytes));
    ensure!(
        hash != V100,
        "unsupported Fuyukuru 1.00 executable, select the reviewed 1.01 installation"
    );
    ensure!(
        (name.eq_ignore_ascii_case(JAPANESE) && hash == JP)
            || (name.eq_ignore_ascii_case(RETAIL) && hash == V101),
        "unreviewed Fuyukuru executable"
    );
    Ok(())
}

/// The official update replaces the entire script archive. Do not union
/// members from different versions or search recursively for backups.
pub fn needs_update(bytes: &[u8]) -> Result<bool> {
    let hash = format!("{:x}", Sha256::digest(bytes));
    ensure!(
        hash == ORIGINAL || hash == PATCH,
        "unreviewed Fuyukuru script archive"
    );
    Ok(hash == ORIGINAL)
}

pub(crate) type CgIndex = std::collections::BTreeMap<Vec<String>, u16>;
pub(crate) fn cg_index(pe: &PeData<'_>) -> Result<CgIndex> {
    let mut index = CgIndex::new();
    let word = |bytes: &[u8]| u32::from_le_bytes(bytes[..4].try_into().unwrap());
    for (id, row) in pe
        .rva_slice(0x14deb8, 521 * 36)?
        .chunks_exact(36)
        .enumerate()
    {
        if id == 520 {
            ensure!(word(row) == u32::MAX, "CG sentinel");
            break;
        }
        ensure!(
            word(row) == id as u32 && row[16..].iter().all(|b| *b == 0),
            "unexpected CG layout"
        );
        let mut key = vec![];
        for ptr in row[4..16].chunks_exact(4).map(word) {
            if ptr == 0 {
                break;
            }
            key.push(crate::gallery::image(pe, ptr)?);
        }
        ensure!(
            !key.is_empty()
                && row[4 + 4 * key.len()..].iter().all(|b| *b == 0)
                && index.insert(key, id as u16).is_none(),
            "invalid CG variant"
        );
    }
    Ok(index)
}

// The executable constructs the index at startup (JP 411ce0): each 80-byte
// record contains the thumbnail key and the next group's first image.
// Keep these checked boundaries separate from the 520 unlock identities.
pub(crate) const GROUP_ENDS: [u16; 80] = [
    2, 3, 6, 11, 15, 24, 41, 47, 49, 51, 52, 61, 65, 77, 78, 79, 87, 93, 123, 147, 162, 169, 180,
    188, 208, 220, 229, 231, 234, 255, 273, 278, 282, 286, 288, 290, 291, 301, 306, 308, 311, 313,
    315, 316, 322, 329, 335, 343, 349, 351, 353, 356, 357, 359, 363, 370, 396, 402, 409, 410, 414,
    426, 434, 437, 465, 466, 468, 473, 474, 493, 495, 500, 501, 505, 506, 515, 516, 517, 519, 520,
];

// CMusicMode (JP 4872ac). The song titles are the art on MUSICLIST.
pub(crate) fn music_member(track: u8) -> Result<String> {
    let stem = match track {
        1..=20 => format!("{track:02}"),
        21 => "SACRIFICE_INST".into(),
        22 => "SACRIFICE_SHORTVERWAV".into(),
        23 => "ED".into(),
        _ => anyhow::bail!("invalid collection track"),
    };
    Ok(format!("silky/music/{stem}.WAV"))
}
pub(crate) fn collection_controls(s: &dyn ClientStorage) -> Result<[Vec<Area>; 3]> {
    for stem in ["CGMODE", "SCENEMODE", "MUSICMODE"] {
        ensure!(
            dimensions(s, &format!("silky/layer/{stem}_BG.AKB"))? == CANVAS
                && dimensions(s, &format!("silky/layer/{stem}_P.AKB"))? == [1480, 920],
            "invalid {stem} gallery atlas"
        );
    }
    ensure!(
        dimensions(s, "silky/layer/MUSICLIST.AKB")? == [1816, 3100],
        "music rows"
    );
    Ok([
        areas(
            s,
            "CGMODE",
            "7dde0702edc59cfd59016f7c1471e182bcba285f2d2b057a485a89c0d2c71fb4",
        )?,
        areas(
            s,
            "SCMODE",
            "6215a58c53ccf70b39127c4d84ae221eb22dfce3246c9951df2814df1ac4885f",
        )?,
        areas(
            s,
            "SOUNDMODE",
            "ccc78cb6dac871ac0d689ff3b14d782355d3643219fb501ac0a6f27546750cfe",
        )?,
    ])
}

pub(crate) fn title(storage: &dyn ClientStorage, name: &str) -> Result<(Vec<Button>, CgIndex)> {
    let bytes = read(storage, name, 8 << 20)?;
    verify(name, &bytes)?;
    let pe = PeData::parse(&bytes)?;
    ensure!(
        dimensions(storage, ATLAS)? == ATLAS_SIZE,
        "unexpected Fuyukuru atlas"
    );
    let mut result = buttons(
        &read(storage, "silky/data/TITLE.AREA", 4096)?,
        pe.rva_slice(0x158da0, 8 * BUTTONS)?,
        pe.rva_slice(0x158e40, 8 * BUTTONS)?,
        ATLAS_SIZE,
    )?;
    result.extend(button_group(
        &read(storage, "silky/data/TITLE2.AREA", 4096)?,
        pe.rva_slice(0x158dd0, 32)?,
        pe.rva_slice(0x158e70, 32)?,
        ATLAS_SIZE,
        256,
        4,
    )?);
    Ok((result, cg_index(&pe)?))
}

pub(crate) const MODULES: [(&str, &str); 55] = [
    (
        "FK_SCENE_01.MES",
        "07d9e65dee845ad91cbc8cd675a4be360d68fe2bd153ad8d01acab1cac7a94d6",
    ),
    (
        "FK_SCENE_02.MES",
        "ce94984f4b7509f3d35357b8b4921548da12e4bae35b8dfc0039031b8d58a28a",
    ),
    (
        "FK_SCENE_03.MES",
        "fbe2d112eb8fc71f5de7b91bef43bcd2c05a5ce29cacf2beb1dfb3c593f455fc",
    ),
    (
        "FK_SCENE_04.MES",
        "6ceb643a217fc8a795de54e28464278bb3dbe9a2f510a679eebe80093c4bffb1",
    ),
    (
        "FK_SCENE_05.MES",
        "6cb140a40e779fcdb08f6c7ecb82d44cc08508536e8139447e59d5bb1603cf98",
    ),
    (
        "FK_SCENE_06.MES",
        "8ac66f1c057fcf873a5e742a8b5f0339dd8cee9735c5db7985b4dfa0b65b5299",
    ),
    (
        "FK_SCENE_07.MES",
        "ff746d9057a4f712cd5a211f66820e3d53ab1276df4918463350de43cd28baba",
    ),
    (
        "FK_SCENE_08.MES",
        "57a079ffdfde425969250adee141bf6a26d7dca5b661bf45d28c10cabcc56740",
    ),
    (
        "FK_SCENE_09.MES",
        "69f1ea5c6ea7facb98a44b8f7d54f28cfdae1c218769c79714d0fc8a78b77b76",
    ),
    (
        "OMAKE.MES",
        "749faeb0c2aea0b88c07840982569fc297dbbef75d7e745c1c6a93a1c58ad988",
    ),
    (
        "SCMODE.MES",
        "73380f4b0ee4c8b3813048f9423fdcc76276acb488cd61e9155a6acdd6511d56",
    ),
    (
        "START.MES",
        "f9fa0048b15803353144c96adc3f7ae3f53b4102802a478af6605a01618fe076",
    ),
    (
        "MAIN.MES",
        "0d56903e5e1cbbb2442a7a12ed74c82d5410bf96ef540634ef75df7c6ccd3b32",
    ),
    (
        "LIBLARY.LIB",
        "9745e6b3a59a12be99ee6b7fe76228f83f73153477d10c71e587d52000a8067b",
    ),
    (
        "FK001.MES",
        "8a6610ff47b96f5b062dfbdf22ab259be7ff43e3ca5cf60279ee9b10b4b9ed8b",
    ),
    (
        "FK002.MES",
        "259ae7eb5524406b5d6a173b968bf761903ce83f03f69cf5e2dae57bc0b410ac",
    ),
    (
        "FK003.MES",
        "973cf0805ee3a23d95d7a27f9b3e6c30ead19072880e33baa45f4be423bfb282",
    ),
    (
        "FK004.MES",
        "9199a3f06c6dfaef85f95d9f6401f90ee87b11955d1c9e4722e0f345a558d708",
    ),
    (
        "FK004A.MES",
        "d5b2d9f02c4b091560c9bf57e6dc407c3c407a96228ce41fb32c686a3bca43e7",
    ),
    (
        "FK004B.MES",
        "14e44febafab48c92572e63561412d6f19004ff06f5294206b3bb5774df7d3bc",
    ),
    (
        "FK004C.MES",
        "94cd67043591c27927c1be7a9b8fc9993e0172463ac89941ec6763b80e6112b5",
    ),
    (
        "FK005.MES",
        "ae6e1904d7cf2d0fd8f0b4ae1008d97089f3721304f8aa8b7b2987a72baa8ee3",
    ),
    (
        "FK006.MES",
        "4a82d1388d249320e84d42c949a4dd7d4fdbf742b6dfea3739dcddc50464f4f8",
    ),
    (
        "FK007.MES",
        "7f4725ef133a9e4461762c93eac95c143b115e2307fb1d8d285d0192feb49e58",
    ),
    (
        "FK008.MES",
        "fc11c5eb8a6b3195f9a0f66b8f7d0323ced1656727183709559e41e7e2568e70",
    ),
    (
        "FK009.MES",
        "481b0b9ffae01201dc4257c90e178281d21cad31c0a7f81deffe39265131f2a0",
    ),
    (
        "FK010.MES",
        "9bc8fc9acac8f9e792f35a3f8cec2adc8c94e9ff6a78c605a440bd7c954f61c6",
    ),
    (
        "FK011.MES",
        "d8b6c56dd12c1da52694c5d07364ffc0df37d5c2aa2dccc89464b81b5dc61753",
    ),
    (
        "FK012.MES",
        "7b34412ba41c75f7fbbcb0db8ce4052ce4669a0808fb72c533bf3b9cd7aa02d8",
    ),
    (
        "FK012A.MES",
        "007fa505dfa522b42117a2c4cff80cf8239e0990f64b11cc6671cd2a77e24573",
    ),
    (
        "FK012B.MES",
        "6d9aa4c6d37db0c86b7f2f344462f08cc8c19bbd198c5fd399c9593689b02c45",
    ),
    (
        "FK013.MES",
        "aada3847a22ef86b3887e5e5b22958bd5016e5ef8293cc08be92b2defae00b1a",
    ),
    (
        "FK014.MES",
        "24e417225ff85925221849fbf0b3cc93f64f834436a03759e56d9f7182d11d7b",
    ),
    (
        "FK015.MES",
        "108f40849429c8fae27740f2b603cab8f3b158411cc8df8a6b4956ac509f582a",
    ),
    (
        "FK016.MES",
        "83aa03d32be9471f890b8764adfee4db122dda1d05e8a38dbe5212ea603e6b0a",
    ),
    (
        "FK017.MES",
        "a031ce528a5e5f5ca39b8daec7ef261bc6b162721585630595ae5c187de55042",
    ),
    (
        "FK018.MES",
        "6f59a639fd9a7d9b07c428f5a081c3ab1365294101912ed070488e59d34c75ed",
    ),
    (
        "FK019.MES",
        "e2a4e8d82e0c1d65359755147bc02a3e73e966d5a203e9ed515470b4ca2a1933",
    ),
    (
        "FK020.MES",
        "3cad15e5c5bcbc24d4dcab18ade00aa7f473a09c42daebc9c784ee3f2c075cd3",
    ),
    (
        "FK021.MES",
        "5a92db27a706ced02e96feb87aa10ac6a390bad3c79da301dababa9a4a3d35ed",
    ),
    (
        "FK022.MES",
        "0a0d9231bc66561b96a05a7bc92e8d73a76397bc6e5567ad781da7745376d398",
    ),
    (
        "FK023.MES",
        "abfed2aba35dcd035734bf5fb8643004e3fbab2e91837e83df0e6c8b05022ef1",
    ),
    (
        "FK024.MES",
        "238f15a1b8ff152132a2822b516d68605abe6503ab698bb1b9ae98ef20b77238",
    ),
    (
        "FK025.MES",
        "bddfdeed6498adc2a838d12cdc4098df01ee718ad7cace80ac73bca60b55d713",
    ),
    (
        "FK026.MES",
        "7e4514550f740c4525f890dcfabc858f3de60cd7cef225af93eecd105cc48791",
    ),
    (
        "FK027.MES",
        "83d5875887a8a282fb423322bd315bcd96c52297dd116aca9ebc005e6888fed8",
    ),
    (
        "FK028.MES",
        "6b82bd5657a673a10d22e19cc6a757ff41c97efcf97dbd07e5e433a92d8858fc",
    ),
    (
        "FK028A.MES",
        "9884602cda37c4e5a60a4299f989d0fb3bb496e90b8dbf6cf47783ce526dc239",
    ),
    (
        "FK029.MES",
        "c8b22008ef70a88d9f6c4f5b0591afd5742fb1adf4691576c082bcb78c1b4d10",
    ),
    (
        "FK030.MES",
        "50f772eccab05cfa79b191172672b7e8194b813a1c9c5b557d8d1fd66ffe3bfd",
    ),
    (
        "FK031.MES",
        "06287b3c34c0c6c6c651aa685da6f4258d4eb501c2dfaabf93df0c79dc512604",
    ),
    (
        "FK032.MES",
        "1182ad15cfae25a4ba5706c9372be557726431b674d734a34e7867d5ed995a0c",
    ),
    (
        "FK033.MES",
        "2ce15f10765ad8d6688a27b73b5999bdac146d2b3a2e0ee01067af0c3b5ec004",
    ),
    (
        "FK034.MES",
        "6dc0b58f6a3542f6bbfdeccb2b1869b649e24e90247ed80d0bd2952af0a0dd8f",
    ),
    (
        "FK035.MES",
        "2aacfeb17ec26b9fcd71b16457a9d1962cf70848244b5d6387b6de3bfcafb157",
    ),
];

pub(crate) fn module(name: &str, bytes: Vec<u8>) -> Result<Module> {
    let (_, digest) = MODULES
        .iter()
        .find(|(n, _)| name == *n)
        .context("unreviewed scenario")?;
    verify_bytes(&bytes, digest, name)?;
    Module::checked(name, bytes, ChoiceIndex::PrimaryLabel)
}

/// Rows in the installed Japanese name atlas. Unlisted speakers use text.
pub(crate) fn nameplate(name: &str) -> Option<u32> {
    Some(match name {
        "【？】" => 0,
        "【夕陽】" => 1,
        "【しほん】" => 2,
        "【宇賀島】" => 4,
        "【朝日】" => 6,
        "【熾火】" => 8,
        "【月角島】" => 9,
        "【雲母】" => 10,
        "【朝日＆？】" => 19,
        "【夕陽＆？】" => 20,
        "【夕陽＆月角島】" => 21,
        _ => return None,
    })
}
