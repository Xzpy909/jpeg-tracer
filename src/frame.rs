//! A frame: its components and their coefficients. The decoder fills one from a
//! file, the encoder from pixels.

/// One color component.
pub struct Component {
    /// Identifier that scan headers refer to.
    pub id: u8,
    /// Sampling factors, 1 to 4.
    pub h: usize,
    pub v: usize,
    pub quant_index: usize,
    /// Quantization table in natural order. The decoder takes it when the
    /// component's first scan starts, because later tables may reuse the slot.
    pub quant: Option<[u16; 64]>,
    /// Size in samples, without padding.
    pub width: usize,
    pub height: usize,
    /// Blocks from one row of blocks to the next, padded to whole MCUs.
    pub blocks_x: usize,
    /// Quantized coefficients of every block, in natural order.
    pub coefs: Vec<[i16; 64]>,
}

/// A frame header (T.81, B.2.2) and the coefficients of the whole image.
///
/// How a decoded frame becomes pixels is up to `decode::render`, which leaves
/// room for renderers of higher precision.
pub struct Frame {
    pub progressive: bool,
    pub width: usize,
    pub height: usize,
    /// Largest sampling factors of all components.
    pub h_max: usize,
    pub v_max: usize,
    /// Size in MCUs of a scan with several components.
    pub mcus_x: usize,
    pub mcus_y: usize,
    pub components: Vec<Component>,
}

impl Frame {
    /// Works out all sizes once the height is known, and makes room for the
    /// coefficients.
    pub fn allocate(&mut self) {
        self.mcus_x = self.width.div_ceil(8 * self.h_max);
        self.mcus_y = self.height.div_ceil(8 * self.v_max);
        for c in &mut self.components {
            c.width = (self.width * c.h).div_ceil(self.h_max);
            c.height = (self.height * c.v).div_ceil(self.v_max);
            c.blocks_x = self.mcus_x * c.h;
            c.coefs = vec![[0; 64]; c.blocks_x * self.mcus_y * c.v];
        }
    }
}
