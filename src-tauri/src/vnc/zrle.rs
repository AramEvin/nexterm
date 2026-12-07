//! ZRLE decoding (RFC 6143 §7.7.6): one zlib stream for the whole
//! connection, carrying 64×64 tiles of run-length / palette encoded pixels.
//!
//! Everything here is untrusted server input: the inflated size is bounded by
//! the rectangle, every palette index and run is checked against the tile.

use flate2::{Decompress, FlushDecompress, Status};

use super::frame::Batch;

const TILE: u16 = 64;

/// Why a ZRLE rectangle couldn't be decoded (the session ends).
#[derive(Debug, PartialEq, Eq)]
pub struct ZrleError(pub &'static str);

/// The connection's zlib stream.
pub struct Inflater {
    z: Decompress,
}

impl Default for Inflater {
    fn default() -> Self {
        Self {
            z: Decompress::new(true),
        }
    }
}

impl Inflater {
    /// Inflate one rectangle's compressed data; refuse more than `max_out` bytes.
    pub fn inflate(&mut self, input: &[u8], max_out: usize) -> Result<Vec<u8>, ZrleError> {
        let start_in = self.z.total_in();
        let mut out: Vec<u8> =
            Vec::with_capacity(max_out.min(input.len().saturating_mul(8) + 4096));
        loop {
            if out.len() == out.capacity() {
                if out.len() >= max_out {
                    return Err(ZrleError(
                        "compressed data inflates past the rectangle size",
                    ));
                }
                out.reserve((max_out - out.len()).min(256 * 1024));
            }
            let consumed = usize::try_from(self.z.total_in() - start_in).unwrap_or(usize::MAX);
            let before = out.len();
            let status = self
                .z
                .decompress_vec(
                    input.get(consumed..).unwrap_or(&[]),
                    &mut out,
                    FlushDecompress::Sync,
                )
                .map_err(|_| ZrleError("corrupt zlib data"))?;
            let consumed_now = usize::try_from(self.z.total_in() - start_in).unwrap_or(usize::MAX);
            let full = out.len() == out.capacity();
            if status == Status::StreamEnd || (consumed_now >= input.len() && !full) {
                break;
            }
            if consumed_now == consumed && out.len() == before && !full {
                return Err(ZrleError("zlib stream stalled"));
            }
        }
        if out.len() > max_out {
            return Err(ZrleError(
                "compressed data inflates past the rectangle size",
            ));
        }
        Ok(out)
    }
}

/// Upper bound of inflated ZRLE bytes for a `w`×`h` rectangle.
pub fn max_inflated(w: u16, h: u16) -> usize {
    let tiles = usize::from(w.div_ceil(TILE)) * usize::from(h.div_ceil(TILE));
    usize::from(w) * usize::from(h) * 4 + tiles * 400 + 64
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> Result<u8, ZrleError> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or(ZrleError("tile data is truncated"))?;
        self.pos += 1;
        Ok(b)
    }

    /// A compressed pixel: 3 bytes R, G, B for NexTerm's pixel format.
    fn cpixel(&mut self) -> Result<[u8; 4], ZrleError> {
        let s = self
            .data
            .get(self.pos..self.pos + 3)
            .ok_or(ZrleError("tile data is truncated"))?;
        self.pos += 3;
        Ok([s[0], s[1], s[2], 255])
    }

    /// Run length: sum of bytes while 255, plus the final byte, plus one.
    fn run(&mut self, remaining: usize) -> Result<usize, ZrleError> {
        let mut len = 1usize;
        loop {
            let b = self.u8()?;
            len += usize::from(b);
            if len > remaining {
                return Err(ZrleError("a run is longer than the tile"));
            }
            if b != 255 {
                return Ok(len);
            }
        }
    }
}

/// Decode the inflated tiles of one rectangle into pixel ops.
pub fn decode(
    data: &[u8],
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    batch: &mut Batch,
) -> Result<(), ZrleError> {
    let mut r = Reader { data, pos: 0 };
    let mut ty = 0u16;
    while ty < h {
        let th = TILE.min(h - ty);
        let mut tx = 0u16;
        while tx < w {
            let tw = TILE.min(w - tx);
            let tile = decode_tile(&mut r, usize::from(tw), usize::from(th))?;
            batch.pixels(x + tx, y + ty, tw, th, &tile);
            tx += tw;
        }
        ty += th;
    }
    Ok(())
}

fn decode_tile(r: &mut Reader<'_>, tw: usize, th: usize) -> Result<Vec<u8>, ZrleError> {
    let count = tw * th;
    let mut out = Vec::with_capacity(count * 4);
    let sub = r.u8()?;
    match sub {
        0 => {
            for _ in 0..count {
                out.extend_from_slice(&r.cpixel()?);
            }
        }
        1 => {
            let p = r.cpixel()?;
            for _ in 0..count {
                out.extend_from_slice(&p);
            }
        }
        2..=16 => {
            let n = usize::from(sub);
            let palette = (0..n).map(|_| r.cpixel()).collect::<Result<Vec<_>, _>>()?;
            let bits = match n {
                2 => 1,
                3..=4 => 2,
                _ => 4,
            };
            let mask = (1u8 << bits) - 1;
            for _ in 0..th {
                let mut byte = 0u8;
                let mut left = 0u32;
                for _ in 0..tw {
                    if left == 0 {
                        byte = r.u8()?;
                        left = 8;
                    }
                    left -= bits;
                    let idx = usize::from((byte >> left) & mask);
                    out.extend_from_slice(
                        palette
                            .get(idx)
                            .ok_or(ZrleError("palette index out of range"))?,
                    );
                }
            }
        }
        128 => {
            while out.len() < count * 4 {
                let p = r.cpixel()?;
                let len = r.run(count - out.len() / 4)?;
                for _ in 0..len {
                    out.extend_from_slice(&p);
                }
            }
        }
        130..=255 => {
            let n = usize::from(sub - 128);
            let palette = (0..n).map(|_| r.cpixel()).collect::<Result<Vec<_>, _>>()?;
            while out.len() < count * 4 {
                let b = r.u8()?;
                let p = palette
                    .get(usize::from(b & 0x7f))
                    .ok_or(ZrleError("palette index out of range"))?;
                let len = if b & 0x80 != 0 {
                    r.run(count - out.len() / 4)?
                } else {
                    1
                };
                for _ in 0..len {
                    out.extend_from_slice(p);
                }
            }
        }
        _ => return Err(ZrleError("unknown tile encoding")),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    fn pixels_of(batch: Batch) -> Vec<u8> {
        // Single tile: skip the 9-byte op header.
        batch.into_bytes()[9..].to_vec()
    }

    #[test]
    fn solid_tile() {
        let mut b = Batch::new();
        decode(&[1, 10, 20, 30], 0, 0, 2, 2, &mut b).unwrap();
        assert_eq!(pixels_of(b), [10, 20, 30, 255].repeat(4));
    }

    #[test]
    fn raw_tile() {
        let mut b = Batch::new();
        decode(&[0, 1, 2, 3, 4, 5, 6], 0, 0, 2, 1, &mut b).unwrap();
        assert_eq!(pixels_of(b), vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn packed_palette_rows_start_on_a_byte() {
        // 2 colours, 1 bit per pixel, 3x2 tile: rows 101 and 010.
        let data = [2, 0, 0, 0, 255, 255, 255, 0b1010_0000, 0b0100_0000];
        let mut b = Batch::new();
        decode(&data, 0, 0, 3, 2, &mut b).unwrap();
        let w = [255, 255, 255, 255];
        let k = [0, 0, 0, 255];
        assert_eq!(pixels_of(b), [w, k, w, k, w, k].concat());
    }

    #[test]
    fn plain_rle_and_palette_rle() {
        // Plain RLE: red x3 (run byte 2), blue x1 (run byte 0).
        let mut b = Batch::new();
        decode(&[128, 255, 0, 0, 2, 0, 0, 255, 0], 0, 0, 4, 1, &mut b).unwrap();
        assert_eq!(
            pixels_of(b),
            [[255, 0, 0, 255].repeat(3), vec![0, 0, 255, 255]].concat()
        );

        // Palette RLE with 2 colours: index 1 once, index 0 run of 3.
        let mut b = Batch::new();
        decode(&[130, 1, 1, 1, 2, 2, 2, 1, 0x80, 2], 0, 0, 4, 1, &mut b).unwrap();
        assert_eq!(
            pixels_of(b),
            [vec![2, 2, 2, 255], [1, 1, 1, 255].repeat(3)].concat()
        );
    }

    #[test]
    fn hostile_tiles_are_errors_not_panics() {
        let mut b = Batch::new();
        // Run longer than the tile.
        assert!(decode(&[128, 1, 2, 3, 255, 255, 0], 0, 0, 2, 2, &mut b).is_err());
        // Palette index out of range.
        assert!(decode(&[130, 1, 1, 1, 2, 2, 2, 5, 5, 5, 5], 0, 0, 2, 2, &mut b).is_err());
        // Truncated raw tile and unknown subencodings.
        assert!(decode(&[0, 1, 2], 0, 0, 2, 2, &mut b).is_err());
        assert!(decode(&[17], 0, 0, 2, 2, &mut b).is_err());
        assert!(decode(&[129], 0, 0, 2, 2, &mut b).is_err());
        assert!(decode(&[], 0, 0, 2, 2, &mut b).is_err());
    }

    #[test]
    fn tiles_split_at_64_pixels() {
        // 70x1: two solid tiles (64 + 6 wide).
        let mut b = Batch::new();
        decode(&[1, 1, 1, 1, 1, 2, 2, 2], 5, 7, 70, 1, &mut b).unwrap();
        let bytes = b.into_bytes();
        assert_eq!(&bytes[..9], &[2, 5, 0, 7, 0, 64, 0, 1, 0]);
        let second = 9 + 64 * 4;
        assert_eq!(&bytes[second..second + 9], &[2, 69, 0, 7, 0, 6, 0, 1, 0]);
    }

    #[test]
    fn inflater_keeps_one_stream_and_bounds_output() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&[1, 9, 9, 9]).unwrap();
        enc.flush().unwrap();
        let first = enc.get_ref().len();
        enc.write_all(&[1, 7, 7, 7]).unwrap();
        enc.flush().unwrap();
        let all = enc.get_ref().clone();
        let mut inf = Inflater::default();
        assert_eq!(inf.inflate(&all[..first], 100).unwrap(), vec![1, 9, 9, 9]);
        assert_eq!(inf.inflate(&all[first..], 100).unwrap(), vec![1, 7, 7, 7]);

        // A zip bomb is cut off at the limit.
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&vec![0u8; 1_000_000]).unwrap();
        enc.flush().unwrap();
        let mut inf = Inflater::default();
        assert!(inf.inflate(enc.get_ref(), 10_000).is_err());
    }
}
