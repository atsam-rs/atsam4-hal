//! Native SD memory-card host for SAM4S parts with HSMCI pins.
//!
//! Supports SD 2.0 standard and high-capacity cards in 1-bit or 4-bit mode,
//! with polled single-block reads and writes. The board supplies external
//! pull-ups on CMD and DAT lines and handles card detection and write protect.

pub mod asynchronous;

use crate::{
    clock::{Enabled, HsmciClock},
    gpio::{Pa26, Pa27, Pa28, Pa29, Pa30, Pa31, PfC},
    pac::HSMCI,
};

pub type Block = [u8; 512];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ClockOutOfRange,
    Timeout,
    Controller(u32),
    CardStatus(u32),
    UnsupportedCard,
    NotInitialized,
    OutOfRange,
}

/// Slot A signals, as listed in SAM4S datasheet table 38-2.
pub struct Pins {
    pub clock: Pa29<PfC>,
    pub command: Pa28<PfC>,
    pub data0: Pa30<PfC>,
    pub extra_data: Option<(Pa31<PfC>, Pa26<PfC>, Pa27<PfC>)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Card {
    /// Size in 512-byte blocks.
    pub blocks: u64,
    pub high_capacity: bool,
    address: u32,
}

pub struct Hsmci {
    peripheral: HSMCI,
    pins: Pins,
    master_hz: u32,
    card: Option<Card>,
}

const COMMAND_READY: u32 = 1;
const RX_READY: u32 = 1 << 1;
const TX_READY: u32 = 1 << 2;
const NOT_BUSY: u32 = 1 << 5;
const TRANSFER_DONE: u32 = 1 << 27;
const RESPONSE_CRC: u32 = 1 << 18;
const RESPONSE_TIMEOUT: u32 = 1 << 20;
const COMMAND_ERRORS: u32 = 0x001f_0000;
const DATA_ERRORS: u32 = 0xc0e0_0000;
const LONG_RESPONSE: u32 = 2 << 6;
const SHORT_RESPONSE: u32 = 1 << 6;
const BUSY_RESPONSE: u32 = 3 << 6;
const DATA_START: u32 = 1 << 16;
const DATA_READ: u32 = 1 << 18;

impl Hsmci {
    pub fn new(peripheral: HSMCI, clock: HsmciClock<Enabled>, pins: Pins) -> Self {
        Self {
            peripheral,
            pins,
            master_hz: clock.frequency().raw(),
            card: None,
        }
    }

    fn set_clock(&self, target: u32) -> Result<(), Error> {
        let divisor = self.master_hz.div_ceil(2 * target).max(1) - 1;
        if divisor > 255 {
            return Err(Error::ClockOutOfRange);
        }
        // Read/write proof stretches MCCK if firmware needs more time.
        self.peripheral
            .mr
            .write(|w| unsafe { w.bits(divisor | (3 << 11)) });
        Ok(())
    }

    fn wait(&self, ready: u32, errors: u32) -> Result<(), Error> {
        for _ in 0..1_000_000 {
            let status = self.peripheral.sr.read().bits();
            if status & errors != 0 {
                return Err(Error::Controller(status & errors));
            }
            if status & ready == ready {
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    fn command(&self, command: u32, argument: u32, ignore: u32) -> Result<u32, Error> {
        self.wait(COMMAND_READY, 0)?;
        self.peripheral.argr.write(|w| unsafe { w.bits(argument) });
        unsafe {
            self.peripheral
                .cmdr
                .write_with_zero(|w| w.bits(command | (1 << 12)))
        };
        // Old FIFO flow errors are reset by the next data command.
        let errors = if command & DATA_START != 0 {
            COMMAND_ERRORS | DATA_ERRORS
        } else {
            COMMAND_ERRORS
        };
        self.wait(COMMAND_READY, errors & !ignore)?;
        if command & (3 << 6) == BUSY_RESPONSE {
            self.wait(NOT_BUSY, DATA_ERRORS)?;
        }
        Ok(
            if command & LONG_RESPONSE != 0 && command & SHORT_RESPONSE == 0 {
                // A long response is read as four consecutive words from RSPR[0].
                0
            } else {
                self.peripheral.rspr[0].read().bits()
            },
        )
    }

    fn check_r1(response: u32) -> Result<(), Error> {
        if response & 0xfdff_e008 != 0 {
            return Err(Error::CardStatus(response));
        }
        Ok(())
    }

    fn app_command(&self, address: u32) -> Result<(), Error> {
        let r1 = self.command(55 | SHORT_RESPONSE, address, 0)?;
        Self::check_r1(r1)?;
        if r1 & (1 << 5) == 0 {
            return Err(Error::UnsupportedCard);
        }
        Ok(())
    }

    /// Initializes a card at 400 kHz and selects a data clock up to 12 MHz.
    /// The caller should ensure the card has finished powering up.
    pub fn initialize(&mut self) -> Result<Card, Error> {
        self.card = None;
        unsafe {
            self.peripheral.cr.write_with_zero(|w| w.swrst().set_bit());
            self.peripheral.cr.write_with_zero(|w| w.mcien().set_bit());
        }
        self.set_clock(400_000)?;
        self.peripheral.dtor.write(|w| unsafe { w.bits(0x7f) });
        self.peripheral.sdcr.write(|w| unsafe { w.bits(0) });
        self.command(1 << 8, 0, 0)?;
        self.command(0, 0, 0)?;
        match self.command(8 | SHORT_RESPONSE, 0x1aa, 0) {
            Ok(r7) if r7 & 0xfff == 0x1aa => {}
            Ok(_) | Err(Error::Controller(RESPONSE_TIMEOUT)) => return Err(Error::UnsupportedCard),
            Err(error) => return Err(error),
        }

        let mut ocr = 0;
        for _ in 0..2_000 {
            self.app_command(0)?;
            // R3 has no CRC or command index.
            ocr = self.command(41 | SHORT_RESPONSE, 0x40ff_8000, RESPONSE_CRC | (1 << 16))?;
            if ocr & (1 << 31) != 0 {
                break;
            }
        }
        if ocr & (1 << 31) == 0 {
            return Err(Error::Timeout);
        }
        if ocr & 0x00ff_8000 == 0 {
            return Err(Error::UnsupportedCard);
        }
        let high_capacity = ocr & (1 << 30) != 0;
        self.command(2 | LONG_RESPONSE, 0, 0)?;
        for _ in 0..4 {
            let _ = self.peripheral.rspr[0].read();
        }
        let r6 = self.command(3 | SHORT_RESPONSE, 0, 0)?;
        if r6 & 0xe000 != 0 || r6 >> 16 == 0 {
            return Err(Error::CardStatus(r6));
        }
        let address = r6 & 0xffff_0000;
        self.command(9 | LONG_RESPONSE, address, 0)?;
        let mut csd = 0u128;
        for _ in 0..4 {
            csd = (csd << 32) | u128::from(self.peripheral.rspr[0].read().bits());
        }
        let blocks = match (csd >> 126, high_capacity) {
            (1, true) => (((csd >> 48) & 0x3f_ffff) as u64 + 1) * 1024,
            (0, false) => {
                let read_len = (csd >> 80) & 0xf;
                let size = ((csd >> 62) & 0xfff) as u64 + 1;
                let multiplier = ((csd >> 47) & 7) + 2;
                (size << (read_len + multiplier)) / 512
            }
            _ => return Err(Error::UnsupportedCard),
        };
        Self::check_r1(self.command(7 | BUSY_RESPONSE, address, 0)?)?;
        if !high_capacity {
            Self::check_r1(self.command(16 | SHORT_RESPONSE, 512, 0)?)?;
        }
        if self.pins.extra_data.is_some() {
            self.app_command(address)?;
            Self::check_r1(self.command(6 | SHORT_RESPONSE, 2, 0)?)?;
            self.peripheral.sdcr.write(|w| unsafe { w.bits(2 << 6) });
        }
        self.set_clock(12_000_000)?;
        let card = Card {
            blocks,
            high_capacity,
            address,
        };
        self.card = Some(card);
        Ok(card)
    }

    fn block_address(&self, block: u32) -> Result<(u32, Card), Error> {
        let card = self.card.ok_or(Error::NotInitialized)?;
        if u64::from(block) >= card.blocks {
            return Err(Error::OutOfRange);
        }
        let address = if card.high_capacity {
            block
        } else {
            block.checked_mul(512).ok_or(Error::OutOfRange)?
        };
        Ok((address, card))
    }

    /// Reads one block. Reinitialize the card after a transfer error.
    pub fn read_block(&mut self, block: u32, data: &mut Block) -> Result<(), Error> {
        let (address, _) = self.block_address(block)?;
        self.peripheral
            .blkr
            .write(|w| unsafe { w.bits((512 << 16) | 1) });
        let result = (|| {
            Self::check_r1(self.command(
                17 | SHORT_RESPONSE | DATA_START | DATA_READ,
                address,
                0,
            )?)?;
            for bytes in data.as_chunks_mut::<4>().0 {
                self.wait(RX_READY, DATA_ERRORS)?;
                bytes.copy_from_slice(&self.peripheral.rdr.read().bits().to_le_bytes());
            }
            self.wait(TRANSFER_DONE, DATA_ERRORS)
        })();
        if result.is_err() {
            self.card = None;
        }
        result
    }

    /// Writes one block and waits for programming to finish.
    /// Reinitialize the card after a transfer error.
    pub fn write_block(&mut self, block: u32, data: &Block) -> Result<(), Error> {
        let (address, card) = self.block_address(block)?;
        self.peripheral
            .blkr
            .write(|w| unsafe { w.bits((512 << 16) | 1) });
        let result = (|| {
            Self::check_r1(self.command(24 | SHORT_RESPONSE | DATA_START, address, 0)?)?;
            for bytes in data.as_chunks::<4>().0 {
                self.wait(TX_READY, DATA_ERRORS)?;
                let word = u32::from_le_bytes(*bytes);
                unsafe { self.peripheral.tdr.write_with_zero(|w| w.bits(word)) };
            }
            self.wait(TRANSFER_DONE | NOT_BUSY, DATA_ERRORS)?;
            Self::check_r1(self.command(13 | SHORT_RESPONSE, card.address, 0)?)
        })();
        if result.is_err() {
            self.card = None;
        }
        result
    }

    pub fn release(self) -> (HSMCI, Pins) {
        unsafe { self.peripheral.cr.write_with_zero(|w| w.mcidis().set_bit()) };
        (self.peripheral, self.pins)
    }
}
