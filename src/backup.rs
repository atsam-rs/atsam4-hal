//! Battery-domain general-purpose backup registers.

use crate::pac::GPBR;

/// The eight 32-bit registers retained in Backup mode.
pub struct BackupRegisters(GPBR);

impl BackupRegisters {
    pub fn new(registers: GPBR) -> Self {
        Self(registers)
    }

    pub fn read(&self, index: usize) -> Option<u32> {
        self.0
            .gpbr
            .get(index)
            .map(|register| register.read().bits())
    }

    /// Writes a backup register. Returns `false` for indices outside 0..8.
    pub fn write(&mut self, index: usize, value: u32) -> bool {
        let Some(register) = self.0.gpbr.get(index) else {
            return false;
        };
        unsafe { register.write_with_zero(|w| w.bits(value)) };
        true
    }

    pub fn release(self) -> GPBR {
        self.0
    }
}
