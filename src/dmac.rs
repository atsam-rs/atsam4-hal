//! SAM4E general-purpose DMA controller.

use core::{
    hint::spin_loop,
    ptr::{read_volatile, write_volatile},
    sync::atomic::{compiler_fence, Ordering},
};

use crate::{
    clock::{DmacClock, Enabled},
    pac::DMAC,
};

const BUFFER_LIMIT: usize = u16::MAX as usize;
const NO_DESCRIPTORS: u32 = (1 << 16) | (1 << 20);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidChannel,
    InvalidLength,
    Bus,
}

/// The four-channel SAM4E DMA controller. This driver owns the global event
/// status register so that clear-on-read events cannot be lost by other users.
pub struct Dmac(DMAC);

impl Dmac {
    pub fn new(peripheral: DMAC, _clock: DmacClock<Enabled>) -> Self {
        unsafe {
            peripheral
                .wpmr
                .write_with_zero(|w| w.wpkey().passwd().wpen().clear_bit());
            peripheral.ebcidr.write_with_zero(|w| w.bits(0x000f_0f0f));
            peripheral.chdr.write_with_zero(|w| w.bits(0xf));
        }
        while peripheral.chsr.read().bits() & 0xf != 0 {
            spin_loop();
        }
        unsafe { peripheral.en.write_with_zero(|w| w.enable().set_bit()) };
        Self(peripheral)
    }

    /// Copy an equal-length byte buffer using a DMA channel.
    ///
    /// The method waits until the controller no longer accesses either
    /// buffer. On hardware bus error the destination may be partly updated.
    pub fn copy(&mut self, channel: u8, source: &[u8], dest: &mut [u8]) -> Result<(), Error> {
        if channel >= 4 {
            return Err(Error::InvalidChannel);
        }
        if source.len() != dest.len() {
            return Err(Error::InvalidLength);
        }

        let (width, bytes_per_transfer) = transfer_width(
            source.as_ptr() as usize,
            dest.as_ptr() as usize,
            source.len(),
        );
        let max_bytes = BUFFER_LIMIT * bytes_per_transfer;
        for (source, dest) in source.chunks(max_bytes).zip(dest.chunks_mut(max_bytes)) {
            transfer(
                &self.0,
                channel,
                source.as_ptr() as u32,
                dest.as_mut_ptr() as u32,
                (source.len() / bytes_per_transfer) as u32,
                width,
            )?;
        }
        Ok(())
    }

    /// Disable the global controller and return its PAC ownership.
    pub fn release(self) -> DMAC {
        unsafe { self.0.en.write_with_zero(|w| w.enable().clear_bit()) };
        self.0
    }
}

fn transfer_width(source: usize, dest: usize, len: usize) -> (u32, usize) {
    let alignment = source | dest | len;
    if alignment & 3 == 0 {
        (2, 4)
    } else if alignment & 1 == 0 {
        (1, 2)
    } else {
        (0, 1)
    }
}

fn transfer(
    dmac: &DMAC,
    channel: u8,
    source: u32,
    dest: u32,
    count: u32,
    width: u32,
) -> Result<(), Error> {
    const SADDR0: usize = 0x3c;
    const CHANNEL_STRIDE: usize = 0x28;
    let base = DMAC::PTR as usize + SADDR0 + usize::from(channel) * CHANNEL_STRIDE;
    let _ = dmac.ebcisr.read().bits();
    let mask = 1 << channel;
    // Each channel contains SADDR, DADDR, DSCR, CTRLA, CTRLB and CFG.
    let config = [
        source,
        dest,
        0,
        count | (width << 24) | (width << 28),
        NO_DESCRIPTORS,
        0,
    ];
    for (index, value) in config.into_iter().enumerate() {
        unsafe { write_volatile((base as *mut u32).wrapping_add(index), value) };
    }
    compiler_fence(Ordering::SeqCst);
    cortex_m::asm::dmb();
    unsafe { dmac.cher.write_with_zero(|w| w.bits(mask)) };

    let result = loop {
        let status = dmac.ebcisr.read().bits();
        if status & (mask << 16) != 0 {
            break Err(Error::Bus);
        }
        if status & (mask << 8) != 0
            || unsafe { read_volatile((base + 0x0c) as *const u32) } >> 31 != 0
        {
            break Ok(());
        }
        spin_loop();
    };
    // The active bus access is terminated by CHDR. Wait for hardware
    // acknowledgement before releasing the borrowed memory.
    unsafe { dmac.chdr.write_with_zero(|w| w.bits(mask)) };
    while dmac.chsr.read().bits() & mask != 0 {
        spin_loop();
    }
    cortex_m::asm::dsb();
    compiler_fence(Ordering::SeqCst);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_width_accounts_for_both_addresses_and_the_tail() {
        assert_eq!(transfer_width(0x2000, 0x3000, 8), (2, 4));
        assert_eq!(transfer_width(0x2002, 0x3000, 8), (1, 2));
        assert_eq!(transfer_width(0x2000, 0x3001, 8), (0, 1));
        assert_eq!(transfer_width(0x2000, 0x3000, 7), (0, 1));
        assert_eq!(transfer_width(0x2000, 0x3000, 6), (1, 2));
    }
}
