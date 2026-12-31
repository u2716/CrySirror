// SPDX-License-Identifier: MPL-2.0
//! OS cursors and the screen-space cursor object are mutually exclusive.
use super::*;
use serde_json::json;

const ID: u32 = 0x41474355;
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Cursor {
    hide_fullscreen: bool,
    pub custom: Option<u32>,
    drawn: Option<[i32; 2]>,
    #[serde(skip)]
    position: Option<[i32; 2]>,
}
impl Cursor {
    pub fn reset(&mut self) {
        *self = Self {
            hide_fullscreen: self.hide_fullscreen,
            ..Self::default()
        };
    }
    pub fn software(&self) -> bool {
        self.drawn.is_some()
    }
    pub fn visible(&self, fullscreen: bool, dialog: bool) -> bool {
        dialog || !(self.software() || fullscreen && self.hide_fullscreen)
    }
    pub fn moved(&mut self, x: i32, y: i32, canvas: [u32; 2]) -> bool {
        let Some([hx, hy]) = self.drawn else {
            return false;
        };
        let p = ((x as u32) < canvas[0] && (y as u32) < canvas[1])
            .then(|| [x.saturating_sub(hx), y.saturating_sub(hy)]);
        std::mem::replace(&mut self.position, p) != p
    }
    pub fn overlay(&self, layers: &mut crate::scene::Layers, slot: Option<&(String, [u32; 2])>) {
        if let (Some([x, y]), Some((path, [w, h]))) = (self.position, slot) {
            layers.insert(800002,json!({"id":800002,"order":[1000001,0],"rect":[x,y,w,h],"paint":{"kind":"image","asset":path}}));
        }
    }
}
pub(crate) fn selection(bytes: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut ops = Vec::new();
    let cursor = if let Some(bytes) = bytes {
        let image = crysirror_image::cursor::decode_cursor(bytes)?;
        let frames=image.frames.iter().map(|f|json!({"width":f.image.width,"height":f.image.height,"hotspot":f.hotspot,"rgba":f.image.rgba})).collect::<Vec<_>>();
        ops.push(
            json!({"op":"define_cursor","id":ID,"cursor":{"frames":frames,"steps":image.steps}}),
        );
        json!({"kind":"custom","id":ID})
    } else {
        json!({"kind":"standard","shape":"default"})
    };
    ops.push(json!({"op":"set_cursor","cursor":cursor}));
    Ok(serde_json::to_vec(&json!({"ui":ops}))?)
}
impl Script {
    pub(super) fn cursor_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let mut cur = s.age.cursor;
        let mut output = Output::Frame;
        match op {
            0x7e => cur.hide_fullscreen = self.num(s, a[0])? == 0,
            0x86 | 0x87 => {
                if cur.software() {
                    output = Output::FreeSurfaces(34, 34);
                }
                cur.reset();
                if op == 0x86 {
                    cur.custom = Some(self.num(s, a[0])? as u32);
                }
            }
            0x1c9 => {
                let file = self.num(s, a[0])? as u32;
                cur.reset();
                cur.drawn = Some([self.num(s, a[1])?, self.num(s, a[2])?]);
                s.age.blank.remove(&34);
                s.age.tiles.remove(&34);
                s.age.render_targets.remove(&34);
                s.age.drop_load_color_key(34);
                output = Output::Surface(34, file);
            }
            _ => unreachable!(),
        }
        s.age.cursor = cur;
        s.scene.dirty = true;
        Ok(output)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drawn_cursor_hotspot_clips_on_pointer_exit() {
        let mut cur = Cursor {
            drawn: Some([2, 7]),
            ..Default::default()
        };
        assert!(!cur.visible(false, false));
        assert!(cur.moved(1, 22, [320, 200]));
        let mut layers = crate::scene::Layers::new();
        cur.overlay(&mut layers, Some(&("ptr.png".into(), [8, 16])));
        assert_eq!(layers[&800002]["rect"], json!([-1, 15, 8, 16]));
        assert!(!cur.moved(1, 22, [320, 200]));
        assert!(cur.moved(-1, 22, [320, 200]));
        assert!(cur.position.is_none());
        cur.hide_fullscreen = true;
        cur.reset();
        assert!(cur.visible(false, false));
        assert!(!cur.visible(true, false));
        assert!(cur.visible(true, true));
        assert!(selection(Some(b"invalid")).is_err());
    }
}
