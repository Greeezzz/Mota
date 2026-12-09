//! An RGBA8 image buffer, the unit that flows between the CPU compositor and
//! the GPU effect passes.

/// Straight (non-premultiplied) RGBA8 pixels, row-major, top row first.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0; (width as usize) * (height as usize) * 4],
        }
    }

    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut f = Self::new(width, height);
        for px in f.data.chunks_exact_mut(4) {
            px.copy_from_slice(&rgba);
        }
        f
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y as usize) * (self.width as usize) + x as usize) * 4;
        [
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ]
    }

    #[inline]
    pub fn set(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        let i = ((y as usize) * (self.width as usize) + x as usize) * 4;
        self.data[i..i + 4].copy_from_slice(&rgba);
    }

    /// Sum of one channel over the whole image. Used by tests to check that a
    /// blur redistributes light without creating or destroying it.
    pub fn channel_sum(&self, channel: usize) -> u64 {
        self.data.chunks_exact(4).map(|px| px[channel] as u64).sum()
    }

    pub fn bytes_per_row_padded(&self) -> usize {
        // wgpu requires texture->buffer copies to use 256-byte aligned rows.
        let unpadded = self.width as usize * 4;
        unpadded.div_ceil(256) * 256
    }
}
