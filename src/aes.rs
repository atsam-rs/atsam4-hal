//! SAM4E hardware AES, using the peripheral's manual start mode.
//!
//! This provides raw block modes. Protocols that require authentication
//! should use an authenticated construction.

use core::hint::spin_loop;

use crate::{
    clock::{AesClock, Enabled},
    pac::AES,
};

/// AES takes 128, 192 or 256 bits of key material.
pub enum Key<'a> {
    Bits128(&'a [u8; 16]),
    Bits192(&'a [u8; 24]),
    Bits256(&'a [u8; 32]),
}

impl Key<'_> {
    fn parts(&self) -> (u32, &[u8]) {
        match self {
            Self::Bits128(bytes) => (0, &bytes[..]),
            Self::Bits192(bytes) => (1, &bytes[..]),
            Self::Bits256(bytes) => (2, &bytes[..]),
        }
    }
}

/// Chaining mode for one message.
pub enum Mode<'a> {
    Ecb,
    Cbc(&'a [u8; 16]),
    Ofb(&'a [u8; 16]),
    Cfb128(&'a [u8; 16]),
    /// The final two bytes hold the hardware's big-endian 16-bit counter.
    Ctr(&'a [u8; 16]),
}

impl Mode<'_> {
    fn parts(&self) -> (u32, Option<&[u8; 16]>) {
        match self {
            Self::Ecb => (0, None),
            Self::Cbc(iv) => (1, Some(iv)),
            Self::Ofb(iv) => (2, Some(iv)),
            Self::Cfb128(iv) => (3, Some(iv)),
            Self::Ctr(iv) => (4, Some(iv)),
        }
    }
}

/// Hardware AES operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Encrypt,
    Decrypt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The request would reuse the hardware's 16-bit CTR counter.
    CounterExhausted,
    /// The peripheral rejected a register access.
    RegisterAccess,
    /// The peripheral failed to signal completion within the polling budget.
    Timeout,
}

/// Exclusive owner of the AES engine.
pub struct Aes(AES);

impl Aes {
    pub fn new(peripheral: AES, _clock: AesClock<Enabled>) -> Self {
        let aes = Self(peripheral);
        aes.reset();
        aes
    }

    fn reset(&self) {
        unsafe { self.0.cr.write_with_zero(|w| w.swrst().set_bit()) };
    }

    /// Transform complete 16-byte blocks of one message in place.
    ///
    /// Padding and IV generation belong to the caller. A CTR message may
    /// extend up to the last value of its initial 16-bit counter. On a
    /// hardware error, any preceding blocks may have already changed.
    pub fn transform(
        &mut self,
        key: Key<'_>,
        mode: Mode<'_>,
        direction: Direction,
        blocks: &mut [[u8; 16]],
    ) -> Result<(), Error> {
        if let Mode::Ctr(counter) = &mode {
            validate_ctr(counter, blocks.len())?;
        }
        if blocks.is_empty() {
            return Ok(());
        }

        self.reset();
        let result = self.run(key, mode, direction, blocks);
        self.reset();
        result
    }

    fn run(
        &mut self,
        key: Key<'_>,
        mode: Mode<'_>,
        direction: Direction,
        blocks: &mut [[u8; 16]],
    ) -> Result<(), Error> {
        const MODE_KEY: u32 = 0xe << 20;
        let (key_size, key) = key.parts();
        let (operation, iv) = mode.parts();
        let cipher = u32::from(direction == Direction::Encrypt);
        unsafe {
            self.0.mr.write_with_zero(|w| {
                w.bits(MODE_KEY | (operation << 12) | (key_size << 10) | cipher)
            });
        }

        for (reg, word) in self.0.keywr.iter().zip(words(key)) {
            unsafe { reg.write_with_zero(|w| w.bits(word)) };
        }
        if let Some(iv) = iv {
            for (reg, word) in self.0.ivr.iter().zip(words(iv)) {
                unsafe { reg.write_with_zero(|w| w.bits(word)) };
            }
        }
        for block in blocks {
            for (reg, word) in self.0.idatar.iter().zip(words(block)) {
                unsafe { reg.write_with_zero(|w| w.bits(word)) };
            }
            unsafe { self.0.cr.write_with_zero(|w| w.start().set_bit()) };
            self.wait_ready()?;
            for (chunk, register) in block.as_chunks_mut::<4>().0.iter_mut().zip(&self.0.odatar) {
                *chunk = register.read().bits().to_le_bytes();
            }
        }
        Ok(())
    }

    fn wait_ready(&self) -> Result<(), Error> {
        for _ in 0..4096 {
            let status = self.0.isr.read();
            if status.urad().bit() {
                return Err(Error::RegisterAccess);
            }
            if status.datrdy().bit() {
                return Ok(());
            }
            spin_loop();
        }
        Err(Error::Timeout)
    }

    /// Reset the engine and return its PAC ownership.
    pub fn release(self) -> AES {
        self.reset();
        self.0
    }
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
}

fn validate_ctr(counter: &[u8; 16], blocks: usize) -> Result<(), Error> {
    let start = u16::from_be_bytes([counter[14], counter[15]]);
    if blocks > 65_536 - usize::from(start) {
        Err(Error::CounterExhausted)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_words_keep_protocol_byte_order() {
        let input = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        assert!(words(&input).eq([0x6745_2301, 0xefcd_ab89]));
    }

    #[test]
    fn counter_validation_rejects_wrap() {
        let mut ctr = [0; 16];
        assert_eq!(validate_ctr(&ctr, 65_536), Ok(()));
        assert_eq!(validate_ctr(&ctr, 65_537), Err(Error::CounterExhausted));
        ctr[14..].copy_from_slice(&[0xff, 0xfe]);
        assert_eq!(validate_ctr(&ctr, 2), Ok(()));
        assert_eq!(validate_ctr(&ctr, 3), Err(Error::CounterExhausted));
    }
}
