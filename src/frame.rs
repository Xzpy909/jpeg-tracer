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
    /// For every block, which of its AC coefficients are not zero. Bit `k`
    /// stands for the one at `k` in zigzag order, and bit 0 has no meaning.
    pub nonzero: Vec<u64>,
    /// The same for coefficients of at least 2 and of at least 4, whatever
    /// their sign. Only the encoder has these.
    pub larger: Vec<[u64; 2]>,
}

/// A frame header (T.81, B.2.2) and the coefficients of the whole image.
///
/// `decode::render` turns a decoded frame into the pixels of libjpeg-turbo,
/// `decode::precise` into more exact ones.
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
    /// Works out all sizes once the height is known.
    pub fn set_sizes(&mut self) {
        self.mcus_x = self.width.div_ceil(8 * self.h_max);
        self.mcus_y = self.height.div_ceil(8 * self.v_max);
        for c in &mut self.components {
            c.width = (self.width * c.h).div_ceil(self.h_max);
            c.height = (self.height * c.v).div_ceil(self.v_max);
            c.blocks_x = self.mcus_x * c.h;
        }
    }

    /// Makes room for the coefficients of this many rows of MCUs, all zero.
    pub fn allocate(&mut self, mcu_rows: usize) {
        for c in &mut self.components {
            let blocks = c.blocks_x * mcu_rows * c.v;
            c.coefs = vec![[0; 64]; blocks];
            c.nonzero = vec![0; blocks];
        }
    }
}
