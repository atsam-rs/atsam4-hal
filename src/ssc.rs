//! SAM4S synchronous serial controller in word-synchronous master mode.

use crate::{
    clock::{Enabled, SscClock},
    gpio::{Pa16, Pa17, Pa18, PfA},
    pac::SSC,
};
use fugit::HertzU32;

/// Clock and transmit/receive data wires. The bit clock runs during transfers.
pub struct Pins {
    pub clock: Pa16<PfA>,
    pub transmit: Pa17<PfA>,
    pub receive: Pa18<PfA>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidFrequency,
    InvalidWordLength,
    Overrun,
}

pub struct Ssc {
    peripheral: SSC,
    pins: Pins,
    frequency: HertzU32,
}

impl Ssc {
    /// Configures MSB-first transfers, changing data on the falling edge and
    /// sampling on the rising edge. Each receive word starts with a transmit
    /// word. Queue a dummy transmit word when only the received data matters.
    pub fn new(
        peripheral: SSC,
        clock: SscClock<Enabled>,
        pins: Pins,
        frequency: HertzU32,
        bits_per_word: u8,
        loopback: bool,
    ) -> Result<Self, Error> {
        if !(1..=32).contains(&bits_per_word) {
            return Err(Error::InvalidWordLength);
        }
        let mck = clock.frequency().raw();
        let target = frequency.raw();
        if target == 0 || target > mck / 2 {
            return Err(Error::InvalidFrequency);
        }
        let divider = mck.div_ceil(target * 2);
        if divider > 4095 {
            return Err(Error::InvalidFrequency);
        }
        let frame = u32::from(bits_per_word - 1) | (1 << 7);
        unsafe { peripheral.cr.write_with_zero(|w| w.swrst().set_bit()) };
        peripheral.cmr.write(|w| unsafe { w.bits(divider) });
        // TX uses the divided clock, output on TK during data transfers.
        peripheral.tcmr.write(|w| unsafe { w.bits(2 << 2) });
        // RX uses TK and starts when TX starts. CKI samples on the rising edge.
        peripheral
            .rcmr
            .write(|w| unsafe { w.bits(1 | (1 << 5) | (1 << 8)) });
        peripheral.tfmr.write(|w| unsafe { w.bits(frame) });
        peripheral
            .rfmr
            .write(|w| unsafe { w.bits(frame | (u32::from(loopback) << 5)) });
        unsafe {
            peripheral
                .cr
                .write_with_zero(|w| w.rxen().set_bit().txen().set_bit())
        };
        Ok(Self {
            peripheral,
            pins,
            frequency: HertzU32::from_raw(mck / (2 * divider)),
        })
    }

    pub fn frequency(&self) -> HertzU32 {
        self.frequency
    }

    pub fn send(&mut self, word: u32) -> nb::Result<(), Error> {
        if !self.peripheral.sr.read().txrdy().bit() {
            return Err(nb::Error::WouldBlock);
        }
        unsafe { self.peripheral.thr.write_with_zero(|w| w.tdat().bits(word)) };
        Ok(())
    }

    pub fn read(&mut self) -> nb::Result<u32, Error> {
        let status = self.peripheral.sr.read();
        if status.ovrun().bit() {
            return Err(nb::Error::Other(Error::Overrun));
        }
        if !status.rxrdy().bit() {
            return Err(nb::Error::WouldBlock);
        }
        Ok(self.peripheral.rhr.read().rdat().bits())
    }

    pub fn release(self) -> (SSC, Pins) {
        unsafe {
            self.peripheral
                .cr
                .write_with_zero(|w| w.rxdis().set_bit().txdis().set_bit())
        };
        (self.peripheral, self.pins)
    }
}
