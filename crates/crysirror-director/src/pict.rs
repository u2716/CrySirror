// SPDX-License-Identifier: MPL-2.0
//! Director picture cast members. Decode QuickDraw v2 records into shared
//! canvas commands during preparation. Do not execute unhandled transfer modes.
use super::*;
use crysirror_image::canvas2d::{Canvas2d, Source, Style};

struct Reader<'a>(&'a [u8], usize);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let b = movie::slice(self.0, self.1, n)?;
        self.1 += n;
        Ok(b)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }
    fn point(&mut self) -> Result<[i32; 2]> {
        let y = self.u16()? as i16;
        let x = self.u16()? as i16;
        Ok([x.into(), y.into()])
    }
    fn rect(&mut self) -> Result<[i32; 4]> {
        let [x, y] = self.point()?;
        let [r, b] = self.point()?;
        ensure!(r > x && b > y, "empty PICT rect");
        Ok([x, y, r - x, b - y])
    }
    fn rgb(&mut self) -> Result<[u8; 4]> {
        let c = self.take(6)?;
        Ok([c[0], c[2], c[4], 255])
    }
    fn row(&mut self, stride: usize, packed: bool, out: &mut Vec<u8>) -> Result<()> {
        if !packed || stride < 8 {
            out.extend_from_slice(self.take(stride)?);
            return Ok(());
        }
        let len = if stride > 250 {
            self.u16()? as usize
        } else {
            self.take(1)?[0] as usize
        };
        let mut row = Reader(self.take(len)?, 0);
        let end = out.len() + stride;
        while row.1 < row.0.len() {
            match row.take(1)?[0] {
                x @ 0..=127 => out.extend_from_slice(row.take(1 + x as usize)?),
                128 => continue,
                x => out.resize(out.len() + 257 - x as usize, row.take(1)?[0]),
            }
            ensure!(out.len() <= end, "PICT row overflow")
        }
        ensure!(out.len() == end, "short PICT row");
        Ok(())
    }
    fn bits(
        &mut self,
        canvas: &mut Canvas2d,
        packed: bool,
        origin: [i32; 2],
        fg: [u8; 4],
        bg: [u8; 4],
        budget: &mut usize,
    ) -> Result<()> {
        let flags = self.u16()?;
        let indexed = flags & 0x8000 != 0;
        let stride = usize::from(flags & 0x3fff);
        let [x, y, w, h] = self.rect()?;
        let (w, h) = (w as usize, h as usize);
        ensure!(
            w <= 4096
                && h <= 4096
                && (if indexed { w } else { w.div_ceil(8) }) <= stride
                && stride * h <= 8 << 20,
            "invalid PICT bitmap"
        );
        *budget = budget.checked_sub(w * h).context("PICT pixel budget")?;
        let mut colors = [[0; 4]; 256];
        if indexed {
            let header = self.take(36)?;
            ensure!(
                movie::word(header, 2)? == 0
                    && movie::word(header, 16)? == 0
                    && movie::word(header, 18)? == 8
                    && movie::word(header, 20)? == 1
                    && movie::word(header, 22)? == 8,
                "unsupported PICT pixel format"
            );
            self.take(4)?;
            let sequential = self.u16()? & 0x8000 != 0;
            let last = self.u16()?;
            ensure!(last <= 255, "PICT colour count");
            for i in 0..=last {
                let slot = self.u16()?;
                let k = if sequential { i } else { slot } as usize;
                ensure!(k < 256, "PICT colour slot");
                colors[k] = self.rgb()?;
            }
        }
        let [l, t, sw, sh] = self.rect()?;
        let [a, b, dw, dh] = self.rect()?;
        let mode = self.u16()?;
        ensure!(
            mode == 0 || (mode == 1 && !indexed && fg == [0, 0, 0, 255] && bg == [255; 4]),
            "unsupported PICT raster op {mode}"
        );
        let mut raw = Vec::with_capacity(stride * h);
        for _ in 0..h {
            self.row(stride, packed, &mut raw)?
        }
        let rgba = if indexed {
            let mut rgba = Vec::with_capacity(w * h * 4);
            for row in raw.chunks_exact(stride) {
                for &v in &row[..w] {
                    let c = colors[v as usize];
                    ensure!(c[3] != 0, "undefined PICT colour");
                    rgba.extend(c)
                }
            }
            rgba
        } else {
            let zero = if mode == 1 { [0; 4] } else { bg };
            crysirror_image::packed_pixels::mono_msb(
                [w as u32, h as u32],
                stride,
                &raw,
                [zero, fg],
            )?
            .rgba
        };
        let source = Source::from_rgba(w as u32, h as u32, &rgba)?;
        canvas.draw_image(
            &source,
            [l - x, t - y, sw, sh].map(|v| v as f32),
            [a - origin[0], b - origin[1], dw, dh].map(|v| v as f32),
        );
        Ok(())
    }
}
pub fn picture(b: &[u8], width: u32, height: u32) -> Result<Arc<[u8]>> {
    let mut p = Reader(b, 2);
    let [x, y, w, h] = p.rect()?;
    ensure!(w <= 4096 && h <= 4096 && w * h <= 8_388_608, "PICT bounds");
    ensure!(p.take(4)? == [0, 17, 2, 255], "expected PICT v2");
    let mut canvas = Canvas2d::new(w as u32, h as u32)?;
    canvas.state.anti_alias = false;
    canvas.state.smoothing = false;
    let mut fg = [0, 0, 0, 255];
    let mut bg = [255; 4];
    canvas.state.fill = Style::Color(bg);
    canvas.fill_rect(0., 0., w as f32, h as f32);
    let unclipped = canvas.state.clone();
    let mut budget = 8_388_608usize;
    for _ in 0..4096 {
        if p.1 % 2 != 0 {
            p.take(1)?;
        }
        match p.u16()? {
            0 => {}
            0x0c00 => {
                p.take(24)?;
            }
            1 => {
                ensure!(p.u16()? == 10, "non-rectangular PICT region");
                let [a, b, r, d] = p.rect()?;
                canvas.state = unclipped.clone();
                canvas.begin_path();
                canvas.rect((a - x) as f32, (b - y) as f32, r as f32, d as f32);
                canvas.clip(false);
            }
            0x1a => fg = p.rgb()?,
            0x1b => bg = p.rgb()?,
            0x20 => {
                let [a, b] = p.point()?;
                let [c, d] = p.point()?;
                canvas.begin_path();
                canvas.state.stroke = Style::Color(fg);
                canvas.move_to((a - x) as f32 + 0.5, (b - y) as f32 + 0.5);
                canvas.line_to((c - x) as f32 + 0.5, (d - y) as f32 + 0.5);
                canvas.stroke();
            }
            0x31 => {
                let [a, b, r, d] = p.rect()?;
                canvas.state.fill = Style::Color(fg);
                canvas.fill_rect((a - x) as f32, (b - y) as f32, r as f32, d as f32)
            }
            op @ (0x90 | 0x98) => p.bits(&mut canvas, op == 0x98, [x, y], fg, bg, &mut budget)?,
            0xff => {
                let rgba = canvas.to_rgba();
                if [w as u32, h as u32] == [width, height] {
                    return Ok(rgba.into());
                }
                let mut dest = Canvas2d::new(width, height)?;
                dest.state.smoothing = false;
                dest.draw_image(
                    &Source::from_rgba(w as u32, h as u32, &rgba)?,
                    [0., 0., w as f32, h as f32],
                    [0., 0., width as f32, height as f32],
                );
                return Ok(dest.to_rgba().into());
            }
            op => bail!("unsupported PICT operation {op:#x}"),
        }
    }
    bail!("PICT command budget")
}

#[test]
fn row_bounds_and_packbits_escape() -> Result<()> {
    let mut out = Vec::new();
    Reader(&[3, 128, 249, 42], 0).row(8, true, &mut out)?;
    assert_eq!(out, [42; 8]);
    assert!(Reader(&[2, 248, 0], 0).row(8, true, &mut out).is_err());
    assert!(Reader(&[2, 250, 0], 0).row(8, true, &mut out).is_err());
    Ok(())
}
