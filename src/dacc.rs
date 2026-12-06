//! SAM4S 12-bit DAC, with timer-triggered and PDC-fed conversions.

use crate::{
    clock::{DaccClock, Enabled},
    gpio::{ExFn, Pb13, Pb14},
    pac::DACC,
    pdc::{Transfer, TransferPayload, TxDma, R},
};
use core::sync::atomic::{compiler_fence, Ordering};
use embedded_dma::ReadBuffer;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ClockOutOfRange,
    ChannelDisabled,
    InvalidSample,
    InvalidBufferLength,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Dac0,
    Dac1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Trigger {
    FreeRunning,
    Tc0Channel0,
    Tc0Channel1,
    Tc0Channel2,
    PwmEvent0,
    PwmEvent1,
}

/// Up to two owned analog output pins. Only supplied channels are enabled.
pub struct Dacc {
    peripheral: DACC,
    dac0: Option<Pb13<ExFn>>,
    dac1: Option<Pb14<ExFn>>,
}

impl Dacc {
    pub fn new(
        peripheral: DACC,
        clock: DaccClock<Enabled>,
        dac0: Option<Pb13<ExFn>>,
        dac1: Option<Pb14<ExFn>>,
        trigger: Trigger,
    ) -> Result<Self, Error> {
        let mck = clock.frequency().raw();
        let dac_clock = mck / 2;
        if !(1_000_000..=50_000_000).contains(&dac_clock) {
            return Err(Error::ClockOutOfRange);
        }
        let trigger = match trigger {
            Trigger::FreeRunning => 0,
            Trigger::Tc0Channel0 => 1 | (1 << 1),
            Trigger::Tc0Channel1 => 1 | (2 << 1),
            Trigger::Tc0Channel2 => 1 | (3 << 1),
            Trigger::PwmEvent0 => 1 | (4 << 1),
            Trigger::PwmEvent1 => 1 | (5 << 1),
        };
        // Select the first startup setting covering 40 us. The DAC operates
        // at MCK/2, while the STARTUP field is specified in MCK periods.
        let startup_cycles = mck.div_ceil(25_000);
        let startup = if startup_cycles <= 512 {
            8
        } else {
            8 + (startup_cycles - 512).div_ceil(64)
        };
        unsafe {
            peripheral.cr.write_with_zero(|w| w.swrst().set_bit());
            peripheral.cher.write_with_zero(|w| {
                w.bits(u32::from(dac0.is_some()) | (u32::from(dac1.is_some()) << 1))
            });
        }
        // Set the mandatory ONE bit and use tagged half-word samples.
        peripheral
            .mr
            .write(|w| unsafe { w.bits((startup << 24) | (1 << 20) | (1 << 8) | trigger) });
        peripheral
            .acr
            .write(|w| unsafe { w.bits((1 << 8) | (2 << 2) | 2) });
        Ok(Self {
            peripheral,
            dac0,
            dac1,
        })
    }

    /// Queues a sample as soon as there is room in the hardware FIFO.
    pub fn write(&mut self, channel: Channel, value: u16) -> nb::Result<(), Error> {
        if value > 0xfff {
            return Err(nb::Error::Other(Error::InvalidSample));
        }
        if (channel == Channel::Dac0 && self.dac0.is_none())
            || (channel == Channel::Dac1 && self.dac1.is_none())
        {
            return Err(nb::Error::Other(Error::ChannelDisabled));
        }
        if !self.peripheral.isr.read().txrdy().bit() {
            return Err(nb::Error::WouldBlock);
        }
        let tagged = u32::from(value) | (u32::from(channel == Channel::Dac1) << 12);
        unsafe { self.peripheral.cdr.write_with_zero(|w| w.bits(tagged)) };
        Ok(())
    }

    /// Queues an array of tagged half-word samples using the PDC. Set bit 12
    /// for DAC1 and leave it clear for DAC0. Bits 13 through 15 must be zero.
    /// DMA completion means the samples were queued into the FIFO. Timer
    /// triggers may still be needed to convert the final samples.
    pub fn start_dma<B: ReadBuffer<Word = u16>>(
        self,
        buffer: B,
    ) -> Result<Transfer<R, B, DaccDma>, (Error, Self, B)> {
        // SAFETY: The transfer retains the ReadBuffer until PDC is stopped.
        let (address, length) = unsafe { buffer.read_buffer() };
        if length == 0 || length > u16::MAX as usize {
            return Err((Error::InvalidBufferLength, self, buffer));
        }
        for index in 0..length {
            // SAFETY: ReadBuffer exposes length readable u16 values.
            let sample = unsafe { address.add(index).read() };
            let error = if sample & 0xe000 != 0 {
                Some(Error::InvalidSample)
            } else if (sample & 0x1000 == 0 && self.dac0.is_none())
                || (sample & 0x1000 != 0 && self.dac1.is_none())
            {
                Some(Error::ChannelDisabled)
            } else {
                None
            };
            if let Some(error) = error {
                return Err((error, self, buffer));
            }
        }
        let mut dma = TxDma { payload: self };
        let peripheral = &dma.payload.peripheral;
        peripheral.tpr.write(|w| unsafe { w.bits(address as u32) });
        peripheral.tcr.write(|w| unsafe { w.bits(length as u32) });
        compiler_fence(Ordering::Release);
        dma.start();
        Ok(Transfer::r(buffer, dma))
    }

    pub fn release(self) -> (DACC, Option<Pb13<ExFn>>, Option<Pb14<ExFn>>) {
        unsafe { self.peripheral.cr.write_with_zero(|w| w.swrst().set_bit()) };
        (self.peripheral, self.dac0, self.dac1)
    }
}

pub type DaccDma = TxDma<Dacc>;

impl DaccDma {
    pub fn into_dacc(self) -> Dacc {
        self.payload
    }
}

impl TransferPayload for DaccDma {
    fn start(&mut self) {
        unsafe {
            self.payload
                .peripheral
                .ptcr
                .write_with_zero(|w| w.txten().set_bit())
        };
    }

    fn stop(&mut self) {
        unsafe {
            self.payload
                .peripheral
                .ptcr
                .write_with_zero(|w| w.txtdis().set_bit())
        };
    }

    fn in_progress(&self) -> bool {
        self.payload.peripheral.tcr.read().bits() != 0
    }
}
