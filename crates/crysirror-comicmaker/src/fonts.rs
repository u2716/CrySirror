// SPDX-License-Identifier: MPL-2.0
//! Colours as scripts name them.
pub(crate) use crysirror_runtime::classic::fonts::*;

/// A colour as scripts write it: a name of the program's library or a number
/// with blue in its highest byte.
pub(crate) fn colour(text: &str) -> Option<[u8; 3]> {
    const NAMES: [(&str, [u8; 3]); 41] = [
        ("black", [0, 0, 0]),
        ("maroon", [128, 0, 0]),
        ("green", [0, 128, 0]),
        ("olive", [128, 128, 0]),
        ("navy", [0, 0, 128]),
        ("purple", [128, 0, 128]),
        ("teal", [0, 128, 128]),
        ("gray", [128, 128, 128]),
        ("silver", [192, 192, 192]),
        ("red", [255, 0, 0]),
        ("lime", [0, 255, 0]),
        ("yellow", [255, 255, 0]),
        ("blue", [0, 0, 255]),
        ("fuchsia", [255, 0, 255]),
        ("aqua", [0, 255, 255]),
        ("ltgray", [192, 192, 192]),
        ("dkgray", [128, 128, 128]),
        ("white", [255, 255, 255]),
        // The colours of Windows as it is installed.
        ("scrollbar", [192, 192, 192]),
        ("background", [0, 128, 128]),
        ("activecaption", [0, 0, 128]),
        ("inactivecaption", [128, 128, 128]),
        ("menu", [192, 192, 192]),
        ("window", [255, 255, 255]),
        ("windowframe", [0, 0, 0]),
        ("menutext", [0, 0, 0]),
        ("windowtext", [0, 0, 0]),
        ("captiontext", [255, 255, 255]),
        ("activeborder", [192, 192, 192]),
        ("inactiveborder", [192, 192, 192]),
        ("appworkspace", [128, 128, 128]),
        ("highlight", [0, 0, 128]),
        ("highlighttext", [255, 255, 255]),
        ("btnface", [192, 192, 192]),
        ("btnshadow", [128, 128, 128]),
        ("graytext", [128, 128, 128]),
        ("btntext", [0, 0, 0]),
        ("inactivecaptiontext", [192, 192, 192]),
        ("btnhighlight", [255, 255, 255]),
        ("infotext", [0, 0, 0]),
        ("infobk", [255, 255, 225]),
    ];
    let text = text.trim();
    if let Some(name) = text.get(..2).filter(|p| p.eq_ignore_ascii_case("cl")).map(|_| &text[2..]) {
        return NAMES.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)).map(|(_, colour)| *colour);
    }
    let hex = text.strip_prefix('$').or_else(|| text.strip_prefix("0x")).or_else(|| text.strip_prefix("0X"));
    let number = match hex {
        Some(hex) => i64::from_str_radix(hex, 16).ok()?,
        None => text.parse().ok()?,
    };
    let [r, g, b, ..] = (number as u32).to_le_bytes();
    Some([r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_have_names_and_numbers() {
        assert_eq!(colour("clNavy"), Some([0, 0, 128]));
        assert_eq!(colour("$00FF8001"), Some([1, 128, 255]));
        assert_eq!(colour("0x0000FF"), Some([255, 0, 0]));
        assert_eq!(colour("clNothing"), None);
    }
}
