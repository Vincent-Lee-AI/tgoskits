//! Bounded 32-bit access to shared Rockchip system registers (GRF/SYSGRF).
//!
//! The mapping is owned by the caller; this type only enforces alignment and
//! bounds before each volatile access.

use core::ptr::NonNull;

/// Errors returned by [`Syscon`] register accesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysconError {
    /// The offset is not 4-byte aligned.
    Unaligned,
    /// The 4-byte access would leave the mapped region.
    OutOfBounds,
    /// The operation is not supported by this variant.
    Unsupported,
}

/// A bounded view over a shared register region.
#[derive(Debug, Clone, Copy)]
pub struct Syscon {
    base: NonNull<u8>,
    len: usize,
}

impl Syscon {
    /// Creates a view over `base` with `len` bytes.
    pub fn new(base: NonNull<u8>, len: usize) -> Self {
        Self { base, len }
    }

    /// Returns the mapped region length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns whether the mapped region is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn checked_offset(&self, offset: usize) -> Result<usize, SysconError> {
        if offset % 4 != 0 {
            return Err(SysconError::Unaligned);
        }
        match offset.checked_add(4) {
            Some(end) if end <= self.len => Ok(offset),
            _ => Err(SysconError::OutOfBounds),
        }
    }

    /// Reads a 32-bit register.
    pub fn read32(&self, offset: usize) -> Result<u32, SysconError> {
        let offset = self.checked_offset(offset)?;
        // SAFETY: `checked_offset` guarantees a 4-byte aligned access fully
        // inside the caller-owned mapping, and `base` remains valid for the
        // lifetime of this view.
        Ok(unsafe { (self.base.as_ptr().add(offset) as *const u32).read_volatile() })
    }

    /// Writes a 32-bit register.
    pub fn write32(&mut self, offset: usize, value: u32) -> Result<(), SysconError> {
        let offset = self.checked_offset(offset)?;
        // SAFETY: same reasoning as `read32`; the caller guarantees exclusive
        // access to this register while the write is performed.
        unsafe {
            (self.base.as_ptr().add(offset) as *mut u32).write_volatile(value);
        }
        Ok(())
    }

    /// Updates the bits selected by `mask`, preserving all other bits.
    pub fn update_bits(&mut self, offset: usize, mask: u32, value: u32) -> Result<(), SysconError> {
        let old = self.read32(offset)?;
        self.write32(offset, (old & !mask) | (value & mask))
    }

    /// Alias of [`Self::update_bits`] using Rockchip's "write mask" wording.
    pub fn write_mask(&mut self, offset: usize, mask: u32, value: u32) -> Result<(), SysconError> {
        self.update_bits(offset, mask, value)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn syscon(regs: &mut [u32]) -> Syscon {
        Syscon::new(
            NonNull::new(regs.as_mut_ptr().cast()).unwrap(),
            core::mem::size_of_val(regs),
        )
    }

    #[test]
    fn read_write_roundtrip() {
        let mut regs = vec![0u32; 8];
        let mut syscon = syscon(&mut regs);
        syscon.write32(0x4, 0x1234_5678).unwrap();
        assert_eq!(syscon.read32(0x4).unwrap(), 0x1234_5678);
        assert_eq!(regs[1], 0x1234_5678);
    }

    #[test]
    fn update_bits_preserves_other_bits() {
        let mut regs = vec![0xffff_ffffu32; 4];
        let mut syscon = syscon(&mut regs);
        syscon.update_bits(0, 0x0000_00f0, 0x0000_00a0).unwrap();
        assert_eq!(syscon.read32(0).unwrap(), 0xffff_ffaf);
    }

    #[test]
    fn write_mask_preserves_other_bits() {
        let mut regs = vec![0x1234_5678u32; 4];
        let mut syscon = syscon(&mut regs);
        syscon.write_mask(0, 0x0000_ff00, 0x0000_ab00).unwrap();
        assert_eq!(syscon.read32(0).unwrap(), 0x1234_ab78);
    }

    #[test]
    fn read_only_bit_stays_when_excluded_from_mask() {
        let mut regs = vec![0x8000_0001u32; 4];
        let mut syscon = syscon(&mut regs);
        syscon.write_mask(0, 0x0000_00ff, 0x0000_00aa).unwrap();
        assert_eq!(syscon.read32(0).unwrap(), 0x8000_00aa);
    }

    #[test]
    fn unaligned_offset_is_rejected() {
        let mut regs = vec![0u32; 4];
        let mut syscon = syscon(&mut regs);
        assert_eq!(syscon.read32(0x2), Err(SysconError::Unaligned));
        assert_eq!(syscon.write32(0x6, 1), Err(SysconError::Unaligned));
    }

    #[test]
    fn out_of_bounds_is_rejected_without_modifying_registers() {
        let mut regs = vec![0u32; 4];
        let mut syscon = syscon(&mut regs);
        assert_eq!(syscon.read32(0x10), Err(SysconError::OutOfBounds));
        assert_eq!(
            syscon.write32(0x10, 0xdead_beef),
            Err(SysconError::OutOfBounds)
        );
        assert_eq!(regs, vec![0u32; 4]);
        assert_eq!(syscon.read32(0xc).unwrap(), 0);
    }
}
