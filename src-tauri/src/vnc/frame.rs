//! The binary batch format that carries screen updates to the webview.
//!
//! One batch per FramebufferUpdate, a sequence of little-endian ops:
//!
//! | op | layout | meaning |
//! | -- | ------ | ------- |
//! | 1 | `w u16, h u16` | the remote screen is now `w`×`h` (clear the canvas) |
//! | 2 | `x, y, w, h u16` + `w*h*4` bytes RGBA | paint pixels |
//! | 3 | `sx, sy, dx, dy, w, h u16` | copy a rectangle of the canvas |
//! | 4 | `len u16` + UTF-8 | desktop name (sent once) |
//!
//! Rust keeps no framebuffer: CopyRect is done on the canvas.

pub const OP_RESIZE: u8 = 1;
pub const OP_PIXELS: u8 = 2;
pub const OP_COPY: u8 = 3;
pub const OP_NAME: u8 = 4;

/// Builder for one batch.
#[derive(Debug, Default)]
pub struct Batch {
    bytes: Vec<u8>,
}

impl Batch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    fn u16(&mut self, v: u16) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn resize(&mut self, w: u16, h: u16) {
        self.bytes.push(OP_RESIZE);
        self.u16(w);
        self.u16(h);
    }

    /// `rgba` must hold exactly `w * h * 4` bytes.
    pub fn pixels(&mut self, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        debug_assert_eq!(rgba.len(), usize::from(w) * usize::from(h) * 4);
        self.bytes.reserve(9 + rgba.len());
        self.bytes.push(OP_PIXELS);
        self.u16(x);
        self.u16(y);
        self.u16(w);
        self.u16(h);
        self.bytes.extend_from_slice(rgba);
    }

    pub fn copy(&mut self, sx: u16, sy: u16, dx: u16, dy: u16, w: u16, h: u16) {
        self.bytes.push(OP_COPY);
        for v in [sx, sy, dx, dy, w, h] {
            self.u16(v);
        }
    }

    pub fn name(&mut self, name: &str) {
        let bytes = name.as_bytes();
        let len = bytes.len().min(usize::from(u16::MAX));
        self.bytes.push(OP_NAME);
        self.u16(u16::try_from(len).unwrap_or(u16::MAX));
        self.bytes.extend_from_slice(&bytes[..len]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ops_little_endian() {
        let mut b = Batch::new();
        b.resize(800, 600);
        b.pixels(1, 2, 1, 1, &[9, 8, 7, 255]);
        b.copy(0, 0, 10, 10, 4, 4);
        b.name("pc");
        assert_eq!(
            b.into_bytes(),
            vec![
                1, 0x20, 3, 0x58, 2, //
                2, 1, 0, 2, 0, 1, 0, 1, 0, 9, 8, 7, 255, //
                3, 0, 0, 0, 0, 10, 0, 10, 0, 4, 0, 4, 0, //
                4, 2, 0, b'p', b'c',
            ]
        );
    }
}
