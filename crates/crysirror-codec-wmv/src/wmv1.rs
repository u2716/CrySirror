//! Windows Media Video 7. Blocks use the WMV2 tables. The picture header and
//! the macroblock layer follow FFmpeg n7.1, libavcodec/msmpeg4dec.c
//! (`ff_msmpeg4_decode_picture_header`, `msmpeg4v34_decode_mb`) and
//! msmpeg4.c (`ff_msmpeg4_pred_dc`).
use super::*;

/// Higher rates may select the coefficient table for each macroblock.
const MACROBLOCK_TABLES: u32 = 50 * 1024;
/// Small pictures up to this rate predict intra blocks from pixels.
const PIXEL_PREDICTION: u32 = 128 * 1024;

/// WMV1 decoder for one elementary stream with a fixed size.
pub struct Wmv1Decoder {
    size: [u32; 2],
    blocks: MacroblockDecoder,
    picture: YuvFrame,
    reference: Option<YuvFrame>,
    bit_rate: u32,
    alternate_rounding: bool,
    no_rounding: bool,
    slice_height: usize,
}

struct Header {
    intra: bool,
    qscale: i32,
    skip: bool,
    pixel_prediction: bool,
}

impl Wmv1Decoder {
    pub fn new(width: u32, height: u32) -> Self {
        // Motion vectors address the padded picture.
        let padded = [width, height].map(|n| n.next_multiple_of(16));
        let blocks = MacroblockDecoder::new(padded[0], padded[1]);
        Self {
            size: [width, height],
            slice_height: blocks.height_mb as usize,
            blocks,
            picture: YuvFrame::new(padded[0], padded[1]),
            reference: None,
            bit_rate: 0,
            alternate_rounding: false,
            no_rounding: true,
        }
    }

    /// Decode one packet. An empty packet repeats the last picture.
    pub fn decode_frame_owned(&mut self, payload: &[u8]) -> Result<Option<YuvFrame>> {
        if payload.is_empty() {
            return Ok(self.reference.as_ref().map(|r| self.cropped(r)));
        }
        let mut br = BitReader::new(payload);
        let header = self
            .header(&mut br)
            .ok_or_else(|| DecoderError::InvalidData("WMV1 picture header".into()))?;
        if !header.intra && self.reference.is_none() {
            return Ok(None);
        }
        self.macroblocks(&mut br, &header)?;
        self.reference = Some(self.picture.clone());
        Ok(Some(self.cropped(&self.picture)))
    }

    fn cropped(&self, picture: &YuvFrame) -> YuvFrame {
        let [width, height] = self.size;
        if [picture.width, picture.height] == self.size {
            return picture.clone();
        }
        let mut out = YuvFrame::new(width, height);
        let copy = |to: &mut [u8], to_row: usize, from: &[u8], from_row: usize| {
            for (to, from) in to
                .chunks_exact_mut(to_row.max(1))
                .zip(from.chunks_exact(from_row))
            {
                to.copy_from_slice(&from[..to_row]);
            }
        };
        let (row, from) = (width as usize, picture.width as usize);
        copy(&mut out.y, row, &picture.y, from);
        // The output rounds odd chroma sizes on its own.
        let chroma = [row / 2, row.div_ceil(2)]
            .into_iter()
            .find(|n| {
                let h = height as usize;
                [h / 2, h.div_ceil(2)].iter().any(|h| n * h == out.cb.len())
            })
            .unwrap_or(row / 2);
        copy(&mut out.cb, chroma, &picture.cb, from / 2);
        copy(&mut out.cr, chroma, &picture.cr, from / 2);
        out
    }

    fn header(&mut self, br: &mut BitReader<'_>) -> Option<Header> {
        let intra = match br.read_bits(2)? {
            0 => true,
            1 => false,
            _ => return None,
        };
        let qscale = br.read_bits(5)? as i32;
        if qscale == 0 {
            return None;
        }
        let mut skip = false;
        if intra {
            // 17h is one slice, 18h two slices.
            let slices = br.read_bits(5)?.checked_sub(0x16).filter(|&n| n != 0)?;
            self.slice_height = (self.blocks.height_mb / slices).max(1) as usize;
            br.read_bits(5)?; // frame rate
            self.bit_rate = br.read_bits(11)? * 1024;
            self.alternate_rounding = br.read_bit()?;
            self.no_rounding = true;
        } else {
            skip = br.read_bit()?;
            self.no_rounding = self.alternate_rounding && !self.no_rounding;
        }
        let blocks = &mut self.blocks;
        blocks.wmv2_per_mb_rl_table = self.bit_rate > MACROBLOCK_TABLES && br.read_bit()?;
        if !blocks.wmv2_per_mb_rl_table {
            if intra {
                blocks.wmv2_rl_chroma_table_index = decode012(br);
                blocks.wmv2_rl_table_index = decode012(br);
            } else {
                blocks.wmv2_rl_table_index = decode012(br);
                blocks.wmv2_rl_chroma_table_index = blocks.wmv2_rl_table_index;
            }
        }
        blocks.wmv2_dc_table_index = br.read_bit()?.into();
        if !intra {
            blocks.wmv2_mv_table_index = br.read_bit()?.into();
        }
        let [width, height] = self.size;
        Some(Header {
            intra,
            qscale,
            skip,
            pixel_prediction: !intra
                && width * height < 320 * 240
                && self.bit_rate <= PIXEL_PREDICTION,
        })
    }

    fn macroblocks(&mut self, br: &mut BitReader<'_>, header: &Header) -> Result<()> {
        let blocks = &mut self.blocks;
        let (columns, rows) = (blocks.width_mb as usize, blocks.height_mb as usize);
        blocks.wmv2_dc_pred = Wmv2DcPredBuffer::new(columns, rows);
        blocks.wmv2_coded_block.fill(0);
        blocks.wmv2_motion.fill((0, 0));
        blocks.wmv2_mspel = false;
        blocks.wmv2_reset_picture_state();
        for row in 0..rows {
            let first_line = row % self.slice_height == 0;
            for column in 0..columns {
                if br.bits_left() <= 0 {
                    return Err(DecoderError::InvalidData("truncated WMV1 picture".into()));
                }
                let mut motion = (0, 0);
                let mut intra = header.intra;
                let mut pattern = 0;
                if header.intra {
                    let code = blocks
                        .wmv2_mb_i_vlc
                        .decode(br)
                        .ok_or_else(|| DecoderError::InvalidData("WMV1 intra block".into()))?;
                    for i in 0..6 {
                        let mut coded = (code >> (5 - i) & 1) as u8;
                        if i < 4 {
                            coded ^= blocks.wmv2_coded_block_pred(row, column, i);
                            blocks.wmv2_coded_block_store(row, column, i, coded);
                        }
                        pattern |= coded << (5 - i);
                    }
                } else if !(header.skip && br.read_bit().unwrap_or(false)) {
                    let code = blocks.wmv2_mb_non_intra_vlc[3]
                        .decode(br)
                        .ok_or_else(|| DecoderError::InvalidData("WMV1 inter block".into()))?;
                    intra = code & 0x40 == 0;
                    pattern = (code & 0x3f) as u8;
                    if !intra {
                        table(blocks, br, pattern);
                        let predicted = blocks.wmv2_pred_motion(br, row, column, first_line);
                        motion = blocks.wmv2_decode_motion_ref(br, predicted);
                    }
                }
                if !intra {
                    blocks.wmv2_motion_set(row, column, motion);
                    if let Some(reference) = &self.reference {
                        predict(
                            &mut self.picture,
                            reference,
                            [column, row],
                            motion,
                            self.no_rounding,
                        );
                    }
                    for blk in (0..6).filter(|blk| pattern >> (5 - blk) & 1 != 0) {
                        let mut data = blocks.wmv2_decode_block_inter_ref(
                            br,
                            blk,
                            true,
                            header.qscale,
                            &FF_WMV1_SCANTABLE[0],
                        )?;
                        let (plane, at, stride) = target(&mut self.picture, row, column, blk);
                        ffidct::ff_simple_idct_add_int16_8bit(plane, at, stride, &mut data);
                    }
                    continue;
                }
                let ac = br.read_bit().unwrap_or(false);
                let direction = if header.pixel_prediction {
                    // 0, 10, 110 and 111.
                    (0..3)
                        .find(|_| !br.read_bit().unwrap_or(false))
                        .unwrap_or(3)
                } else {
                    0
                };
                table(blocks, br, pattern);
                for blk in 0..6 {
                    if header.pixel_prediction {
                        let scale = wmv2_dc_scale(header.qscale, blk < 4);
                        blocks.wmv1_dc = Some(dc_from_pixels(
                            &blocks.wmv2_dc_pred,
                            &mut self.picture,
                            [column, row],
                            blk,
                            direction,
                            scale,
                        ));
                    }
                    let coded = pattern >> (5 - blk) & 1 != 0;
                    let mut data = blocks.wmv2_decode_block_intra_ref(
                        br,
                        row,
                        column,
                        blk,
                        coded,
                        header.qscale,
                        ac,
                    )?;
                    ffidct::ff_simple_idct_int16_8bit(&mut data);
                    let (plane, at, stride) = target(&mut self.picture, row, column, blk);
                    for (line, values) in data.chunks_exact(8).enumerate() {
                        let at = at + line * stride;
                        for (to, value) in plane[at..at + 8].iter_mut().zip(values) {
                            *to = (*value).clamp(0, 255) as u8;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn table(blocks: &mut MacroblockDecoder, br: &mut BitReader<'_>, pattern: u8) {
    if blocks.wmv2_per_mb_rl_table && pattern != 0 {
        blocks.wmv2_rl_table_index = decode012(br);
        blocks.wmv2_rl_chroma_table_index = blocks.wmv2_rl_table_index;
    }
}

/// Plane, offset and stride of one block in the padded picture.
fn target(
    picture: &mut YuvFrame,
    row: usize,
    column: usize,
    blk: usize,
) -> (&mut [u8], usize, usize) {
    let stride = picture.width as usize;
    match blk {
        0..=3 => {
            let (x, y) = (column * 16 + (blk & 1) * 8, row * 16 + (blk >> 1) * 8);
            (&mut picture.y, y * stride + x, stride)
        }
        _ => {
            let stride = stride / 2;
            let at = row * 8 * stride + column * 8;
            let plane = if blk == 4 {
                &mut picture.cb
            } else {
                &mut picture.cr
            };
            (plane, at, stride)
        }
    }
}

/// Level and direction (0 left, 1 top) of an intra block in a small picture.
fn dc_from_pixels(
    stored: &Wmv2DcPredBuffer,
    picture: &mut YuvFrame,
    [column, row]: [usize; 2],
    blk: usize,
    direction: u8,
    scale: i32,
) -> (i32, i32) {
    let level = |v: i32| (v + (scale >> 1)) / scale;
    if (1..=3).contains(&blk) {
        let (left, corner, top) = stored.neighbours(row, column, blk);
        let (left, corner, top) = (level(left), level(corner), level(top));
        let use_top = match blk {
            1 => false,
            2 => true,
            _ => (left - corner).abs() < (corner - top).abs(),
        };
        return if use_top { (top, 1) } else { (left, 0) };
    }
    let use_top = match direction {
        0 => false,
        1 => blk == 0,
        2 => blk != 0,
        _ => true,
    };
    let edge = if use_top { row == 0 } else { column == 0 };
    if edge {
        return (level(1024), use_top.into());
    }
    let (plane, at, stride) = target(picture, row, column, blk);
    let from = if use_top { at - 8 * stride } else { at - 8 };
    let sum: i32 = (0..8)
        .flat_map(|line| &plane[from + line * stride..][..8])
        .map(|&v| i32::from(v))
        .sum();
    let scale = scale * 8;
    ((sum + (scale >> 1)) / scale, use_top.into())
}

fn predict(
    to: &mut YuvFrame,
    from: &YuvFrame,
    [column, row]: [usize; 2],
    (x, y): (i32, i32),
    no_rounding: bool,
) {
    let (width, height) = (from.width as usize, from.height as usize);
    let half = [x & 1 != 0, y & 1 != 0];
    let at = [column * 16, row * 16];
    let motion = [x >> 1, y >> 1];
    copy(&mut to.y, &from.y, [width, height], at, motion, half, 16, no_rounding);
    // Any remaining fraction selects the half position.
    let half = [x & 3 != 0, y & 3 != 0];
    let (size, at, motion) = (
        [width / 2, height / 2],
        [column * 8, row * 8],
        [x >> 2, y >> 2],
    );
    copy(&mut to.cb, &from.cb, size, at, motion, half, 8, no_rounding);
    copy(&mut to.cr, &from.cr, size, at, motion, half, 8, no_rounding);
}

#[allow(clippy::too_many_arguments)]
fn copy(
    to: &mut [u8],
    from: &[u8],
    [width, height]: [usize; 2],
    [column, row]: [usize; 2],
    [dx, dy]: [i32; 2],
    [half_x, half_y]: [bool; 2],
    size: usize,
    no_rounding: bool,
) {
    // One more row and column for the half positions.
    let mut source = [[0u16; 17]; 17];
    let clamp = |at: usize, delta: i32, limit: usize| {
        (at as i64 + i64::from(delta)).clamp(0, limit as i64 - 1) as usize
    };
    for (y, line) in source.iter_mut().enumerate().take(size + 1) {
        let start = clamp(row + y, dy, height) * width;
        for (x, value) in line.iter_mut().enumerate().take(size + 1) {
            *value = from[start + clamp(column + x, dx, width)].into();
        }
    }
    let less = u16::from(no_rounding);
    for y in 0..size {
        let line = &mut to[(row + y) * width + column..][..size];
        for (x, value) in line.iter_mut().enumerate() {
            let a = source[y][x];
            *value = match (half_x, half_y) {
                (false, false) => a,
                (true, false) => (a + source[y][x + 1] + 1 - less) >> 1,
                (false, true) => (a + source[y + 1][x] + 1 - less) >> 1,
                (true, true) => {
                    (a + source[y][x + 1] + source[y + 1][x] + source[y + 1][x + 1] + 2 - less) >> 2
                }
            } as u8;
        }
    }
}
