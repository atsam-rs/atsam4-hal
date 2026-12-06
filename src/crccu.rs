//! SAM4S DMA-backed CRC calculation.

use crate::{
    clock::{CrccuClock, Enabled},
    pac::CRCCU,
};
use core::{
    cell::UnsafeCell,
    sync::atomic::{compiler_fence, Ordering},
};

#[derive(Clone, Copy, Debug)]
pub enum Polynomial {
    Ieee8023,
    Castagnoli,
    Ccitt16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    DescriptorOutsideSram,
    Timeout,
}

#[repr(C, align(512))]
struct Descriptor(UnsafeCell<[u32; 5]>);

pub struct Crc(CRCCU);

impl Crc {
    pub fn new(peripheral: CRCCU, _clock: CrccuClock<Enabled>) -> Self {
        Self(peripheral)
    }

    /// Calculates a raw hardware remainder, initialized to all ones. Bytes shift in LSB first. No final
    /// XOR or output reflection is applied. Uses a small internal-SRAM staging buffer so slices in
    /// flash and in other CPU-accessible memory can use the same API.
    pub fn checksum(&mut self, polynomial: Polynomial, data: &[u8]) -> Result<u32, Error> {
        let peripheral = &self.0;
        let descriptor = Descriptor(UnsafeCell::new([0; 5]));
        let address = descriptor.0.get() as usize;
        // A regular SAM4S stack is in SRAM. The descriptor must reside there
        // even when the caller uses a custom linker layout.
        if !(0x2000_0000..0x2002_8000).contains(&address) {
            return Err(Error::DescriptorOutsideSram);
        }
        unsafe { peripheral.cr.write_with_zero(|w| w.bits(1)) };
        peripheral
            .mr
            .write(|w| unsafe { w.bits(1 | ((polynomial as u32) << 2)) });
        peripheral.dscr.write(|w| unsafe { w.bits(address as u32) });

        let mut staging = [0; 256];
        let staging_address = staging.as_ptr() as usize;
        if !(0x2000_0000..=0x2002_8000 - staging.len()).contains(&staging_address) {
            return Err(Error::DescriptorOutsideSram);
        }
        for chunk in data.chunks(staging.len()) {
            staging[..chunk.len()].copy_from_slice(chunk);
            // SAFETY: The aligned descriptor remains in scope while the DMA
            // updates the count. Both the source and descriptor are in SRAM.
            unsafe {
                descriptor.0.get().write_volatile([
                    staging_address as u32,
                    chunk.len() as u32 | (1 << 27),
                    0,
                    0,
                    0,
                ]);
            }
            // Retain the copy even though only hardware reads staging.
            core::hint::black_box(&staging);
            compiler_fence(Ordering::Release);
            cortex_m::asm::dsb();
            unsafe { peripheral.dma_en.write_with_zero(|w| w.bits(1)) };
            let mut remaining = 100_000;
            while peripheral.dma_sr.read().bits() & 1 != 0 && remaining != 0 {
                remaining -= 1;
            }
            if remaining == 0 {
                unsafe { peripheral.dma_dis.write_with_zero(|w| w.bits(1)) };
                while peripheral.dma_sr.read().bits() & 1 != 0 {}
                return Err(Error::Timeout);
            }
            compiler_fence(Ordering::Acquire);
        }
        let remainder = peripheral.sr.read().bits();
        Ok(if matches!(polynomial, Polynomial::Ccitt16) {
            remainder & 0xffff
        } else {
            remainder
        })
    }

    pub fn release(self) -> CRCCU {
        self.0
    }
}
