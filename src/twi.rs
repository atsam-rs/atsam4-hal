//! SAM4E and SAM4S two-wire master. Both buses require external pull-ups.
//!
//! The controller generates a repeated START through its internal-address
//! register. Combined transfers support up to three write bytes followed by
//! a read. Other direction changes return `UnsupportedTransaction`.

use crate::{
    clock::{Enabled, Twi0Clock, Twi1Clock},
    gpio::{Pa3, Pa4, Pb4, Pb5, PfA},
    pac::{TWI0, TWI1},
};
use embedded_hal_1::i2c::{ErrorKind, NoAcknowledgeSource, Operation};
use fugit::HertzU32;

#[cfg(feature = "twi-pdc")]
pub mod pdc;
pub mod target;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidFrequency,
    InvalidAddress,
    UnsupportedTransaction,
    ArbitrationLost,
    Overrun,
    Nack,
    Timeout,
}

impl embedded_hal_1::i2c::Error for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::ArbitrationLost => ErrorKind::ArbitrationLoss,
            Self::Overrun => ErrorKind::Overrun,
            Self::Nack => ErrorKind::NoAcknowledge(NoAcknowledgeSource::Unknown),
            _ => ErrorKind::Other,
        }
    }
}

pub struct Twi<T, P> {
    peripheral: T,
    pins: P,
    waveform: u32,
}

pub type Twi0 = Twi<TWI0, (Pa3<PfA>, Pa4<PfA>)>;
pub type Twi1 = Twi<TWI1, (Pb4<PfA>, Pb5<PfA>)>;

const TXCOMP: u32 = 1;
const RXRDY: u32 = 1 << 1;
const TXRDY: u32 = 1 << 2;
const OVRE: u32 = 1 << 6;
const NACK: u32 = 1 << 8;
const ARBLST: u32 = 1 << 9;
const START: u32 = 1;
const STOP: u32 = 2;

fn waveform(clock: u32, baud: u32) -> Result<u32, Error> {
    if baud == 0 || baud > 400_000 {
        return Err(Error::InvalidFrequency);
    }
    let period = clock.div_ceil(baud);
    // Meet Fast-mode minimum low and high times (1.3 us and 0.6 us).
    let low = (period / 2).max((u64::from(clock) * 13).div_ceil(10_000_000) as u32);
    let high = (period - low).max((u64::from(clock) * 6).div_ceil(10_000_000) as u32);
    for prescaler in 0..=7 {
        let low = low.saturating_sub(4).div_ceil(1 << prescaler);
        let high = high.saturating_sub(4).div_ceil(1 << prescaler);
        if low <= 255 && high <= 255 {
            return Ok((prescaler << 16) | (high << 8) | low);
        }
    }
    Err(Error::InvalidFrequency)
}

mod instance {
    use super::*;

    pub trait Instance {
        fn control(&self, value: u32);
        fn status(&self) -> u32;
        fn clock(&self, value: u32);
        fn mode(&self, value: u32);
        fn internal_address(&self, value: u32);
        fn read_data(&self) -> u8;
        fn write_data(&self, value: u8);
    }

    macro_rules! instance {
        ($($ty:ty),+) => {$(
            impl Instance for $ty {
                fn control(&self, value: u32) {
                    unsafe { self.cr.write_with_zero(|w| { w.bits(value) }) };
                }

                fn status(&self) -> u32 {
                    self.sr.read().bits()
                }

                fn clock(&self, value: u32) {
                    unsafe { self.cwgr.write_with_zero(|w| { w.bits(value) }) };
                }

                fn mode(&self, value: u32) {
                    unsafe { self.mmr.write_with_zero(|w| { w.bits(value) }) };
                }

                fn internal_address(&self, value: u32) {
                    unsafe { self.iadr.write_with_zero(|w| { w.bits(value) }) };
                }

                fn read_data(&self) -> u8 {
                    self.rhr.read().bits() as u8
                }

                fn write_data(&self, value: u8) {
                    unsafe { self.thr.write_with_zero(|w| { w.bits(u32::from(value)) }) };
                }
            }
        )+};
    }

    instance!(TWI0, TWI1);
}

struct Transaction {
    writes: usize,
    reads: usize,
    internal_address: u32,
}

impl Transaction {
    fn parse(address: u8, operations: &[Operation<'_>]) -> Result<Self, Error> {
        if address > 0x7f {
            return Err(Error::InvalidAddress);
        }
        let mut writes = 0usize;
        let mut reads = 0usize;
        let mut internal_address = 0;
        for operation in operations {
            match operation {
                Operation::Write(data) if !data.is_empty() => {
                    if reads != 0 {
                        return Err(Error::UnsupportedTransaction);
                    }
                    for &byte in data.iter().take(3usize.saturating_sub(writes)) {
                        internal_address = (internal_address << 8) | u32::from(byte);
                    }
                    writes = writes
                        .checked_add(data.len())
                        .ok_or(Error::UnsupportedTransaction)?;
                }
                Operation::Read(data) => {
                    reads = reads
                        .checked_add(data.len())
                        .ok_or(Error::UnsupportedTransaction)?;
                }
                _ => {}
            }
        }
        if reads != 0 && writes > 3 {
            return Err(Error::UnsupportedTransaction);
        }
        Ok(Self {
            writes,
            reads,
            internal_address,
        })
    }
}

fn transfer_error(status: u32) -> Option<Error> {
    if status & ARBLST != 0 {
        Some(Error::ArbitrationLost)
    } else if status & NACK != 0 {
        Some(Error::Nack)
    } else if status & OVRE != 0 {
        Some(Error::Overrun)
    } else {
        None
    }
}

impl<T: instance::Instance, P> Twi<T, P> {
    fn initialize(peripheral: T, pins: P, clock: u32, baud: HertzU32) -> Result<Self, Error> {
        let this = Self {
            peripheral,
            pins,
            waveform: waveform(clock, baud.raw())?,
        };
        this.reset();
        Ok(this)
    }

    fn reset(&self) {
        let twi = &self.peripheral;
        twi.control(1 << 7);
        twi.read_data();
        twi.clock(self.waveform);
        twi.control((1 << 5) | (1 << 2));
    }

    pub fn release(self) -> (T, P) {
        self.peripheral.control(1 << 3);
        (self.peripheral, self.pins)
    }

    fn wait(&self, ready: u32) -> Result<(), Error> {
        for _ in 0..100_000 {
            let status = self.peripheral.status();
            if let Some(error) = transfer_error(status) {
                return Err(error);
            }
            if status & ready != 0 {
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    fn run(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        let Transaction {
            writes,
            mut reads,
            internal_address,
        } = Transaction::parse(address, operations)?;
        if reads == 0 && writes == 0 {
            return Ok(());
        }

        let twi = &self.peripheral;
        let address = u32::from(address) << 16;
        let result = (|| {
            self.wait(TXCOMP)?;
            if reads == 0 {
                twi.mode(address);
                for operation in operations {
                    if let Operation::Write(data) = operation {
                        for &byte in *data {
                            twi.write_data(byte);
                            self.wait(TXRDY)?;
                        }
                    }
                }
                twi.control(STOP);
            } else {
                twi.internal_address(internal_address);
                twi.mode(address | (1 << 12) | ((writes as u32) << 8));
                twi.control(START | if reads == 1 { STOP } else { 0 });
                for operation in operations {
                    if let Operation::Read(data) = operation {
                        for byte in data.iter_mut() {
                            self.wait(RXRDY)?;
                            if reads == 2 {
                                twi.control(STOP);
                            }
                            *byte = twi.read_data();
                            reads -= 1;
                        }
                    }
                }
            }
            self.wait(TXCOMP)
        })();
        if result.is_err() {
            // NACK already requests STOP. Arbitration loss gives ownership
            // to the other master. Allow the current transaction to finish.
            if !matches!(result, Err(Error::ArbitrationLost | Error::Nack)) {
                twi.control(STOP);
            }
            if self.wait(TXCOMP).is_err() && !matches!(result, Err(Error::ArbitrationLost)) {
                self.reset();
            }
        }
        result
    }
}

impl Twi0 {
    pub fn new(
        peripheral: TWI0,
        clock: Twi0Clock<Enabled>,
        pins: (Pa3<PfA>, Pa4<PfA>),
        baud: HertzU32,
    ) -> Result<Self, Error> {
        Self::initialize(peripheral, pins, clock.frequency().raw(), baud)
    }
}

impl Twi1 {
    pub fn new(
        peripheral: TWI1,
        clock: Twi1Clock<Enabled>,
        pins: (Pb4<PfA>, Pb5<PfA>),
        baud: HertzU32,
    ) -> Result<Self, Error> {
        Self::initialize(peripheral, pins, clock.frequency().raw(), baud)
    }
}

impl<T, P> embedded_hal_1::i2c::ErrorType for Twi<T, P> {
    type Error = Error;
}

impl<T: instance::Instance, P> embedded_hal_1::i2c::I2c for Twi<T, P> {
    fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        self.run(address, operations)
    }
}

impl<T: instance::Instance, P> hal::blocking::i2c::Read for Twi<T, P> {
    type Error = Error;

    fn read(&mut self, address: u8, data: &mut [u8]) -> Result<(), Error> {
        self.run(address, &mut [Operation::Read(data)])
    }
}

impl<T: instance::Instance, P> hal::blocking::i2c::Write for Twi<T, P> {
    type Error = Error;

    fn write(&mut self, address: u8, data: &[u8]) -> Result<(), Error> {
        self.run(address, &mut [Operation::Write(data)])
    }
}

impl<T: instance::Instance, P> hal::blocking::i2c::WriteRead for Twi<T, P> {
    type Error = Error;

    fn write_read(&mut self, address: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), Error> {
        self.run(address, &mut [Operation::Write(tx), Operation::Read(rx)])
    }
}
