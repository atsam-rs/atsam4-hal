//! SAM4S USARTs in asynchronous serial mode.

#[cfg(not(feature = "atsam4s_a"))]
use crate::{
    clock::Usart1Clock,
    gpio::{Pa21, Pa22},
    pac::USART1,
};
use crate::{
    clock::{Enabled, Usart0Clock},
    gpio::{Pa5, Pa6, PfA},
    pac::USART0,
    serial::{CharacterLength, Parity, StopBits},
};

pub struct Config {
    pub baud: u32,
    pub parity: Option<Parity>,
    pub character_length: CharacterLength,
    pub stop_bits: StopBits,
    pub local_loopback: bool,
}

impl Config {
    /// 8 data bits, no parity and one stop bit.
    pub const fn new(baud: u32) -> Self {
        Self {
            baud,
            parity: None,
            character_length: CharacterLength::EightBits,
            stop_bits: StopBits::One,
            local_loopback: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidBaud,
    Overrun,
    Framing,
    Parity,
}

impl embedded_hal_nb::serial::Error for Error {
    fn kind(&self) -> embedded_hal_nb::serial::ErrorKind {
        use embedded_hal_nb::serial::ErrorKind;
        match self {
            Self::InvalidBaud => ErrorKind::Other,
            Self::Overrun => ErrorKind::Overrun,
            Self::Framing => ErrorKind::FrameFormat,
            Self::Parity => ErrorKind::Parity,
        }
    }
}

macro_rules! usart {
    ($name:ident, $peripheral:ty, $clock:ty, $rx:ty, $tx:ty) => {
        pub struct $name {
            peripheral: $peripheral,
            pins: ($rx, $tx),
        }

        impl $name {
            pub fn new(
                peripheral: $peripheral,
                clock: $clock,
                pins: ($rx, $tx),
                config: Config,
            ) -> Result<Self, Error> {
                // Baud = MCK / (16 * (CD + FP / 8)), rounded to the nearest FP.
                let baud = u64::from(config.baud);
                if baud == 0 {
                    return Err(Error::InvalidBaud);
                }
                let divisor = (u64::from(clock.frequency().raw()) + baud) / (2 * baud);
                let integer = divisor / 8;
                if !(1..=u64::from(u16::MAX)).contains(&integer) {
                    return Err(Error::InvalidBaud);
                }
                let fraction = divisor % 8;
                let length = match config.character_length {
                    CharacterLength::FiveBits => 0,
                    CharacterLength::SixBits => 1,
                    CharacterLength::SevenBits => 2,
                    CharacterLength::EightBits => 3,
                };
                let parity = match config.parity {
                    Some(Parity::Even) => 0,
                    Some(Parity::Odd) => 1,
                    Some(Parity::Space) => 2,
                    Some(Parity::Mark) => 3,
                    None => 4,
                };
                let stop = match config.stop_bits {
                    StopBits::One => 0,
                    StopBits::OnePointFive => 1,
                    StopBits::Two => 2,
                };
                let channel_mode = if config.local_loopback { 2 } else { 0 };
                unsafe {
                    peripheral.cr().write_with_zero(|w| {
                        w.rstrx()
                            .set_bit()
                            .rsttx()
                            .set_bit()
                            .rxdis()
                            .set_bit()
                            .txdis()
                            .set_bit()
                            .rststa()
                            .set_bit()
                    })
                };
                unsafe {
                    peripheral.mr().write_with_zero(|w| {
                        w.bits(length << 6 | parity << 9 | stop << 12 | channel_mode << 14)
                    })
                };
                unsafe {
                    peripheral
                        .brgr
                        .write_with_zero(|w| w.bits(integer as u32 | (fraction as u32) << 16))
                };
                unsafe {
                    peripheral
                        .cr()
                        .write_with_zero(|w| w.rxen().set_bit().txen().set_bit())
                };
                Ok(Self { peripheral, pins })
            }

            pub fn release(self) -> ($peripheral, ($rx, $tx)) {
                unsafe {
                    self.peripheral
                        .cr()
                        .write_with_zero(|w| w.rxdis().set_bit().txdis().set_bit())
                };
                (self.peripheral, self.pins)
            }
        }

        impl embedded_hal_nb::serial::ErrorType for $name {
            type Error = Error;
        }

        impl embedded_hal_nb::serial::Read<u8> for $name {
            fn read(&mut self) -> nb::Result<u8, Error> {
                let status = self.peripheral.csr().read();
                let error = if status.ovre().bit_is_set() {
                    Some(Error::Overrun)
                } else if status.frame().bit_is_set() {
                    Some(Error::Framing)
                } else if status.pare().bit_is_set() {
                    Some(Error::Parity)
                } else {
                    None
                };
                if let Some(error) = error {
                    if status.rxrdy().bit_is_set() {
                        let _ = self.peripheral.rhr.read();
                    }
                    unsafe {
                        self.peripheral
                            .cr()
                            .write_with_zero(|w| w.rststa().set_bit())
                    };
                    return Err(nb::Error::Other(error));
                }
                if !status.rxrdy().bit_is_set() {
                    return Err(nb::Error::WouldBlock);
                }
                Ok(self.peripheral.rhr.read().bits() as u8)
            }
        }

        impl embedded_hal_nb::serial::Write<u8> for $name {
            fn write(&mut self, byte: u8) -> nb::Result<(), Error> {
                if !self.peripheral.csr().read().txrdy().bit_is_set() {
                    return Err(nb::Error::WouldBlock);
                }
                unsafe {
                    self.peripheral
                        .thr
                        .write_with_zero(|w| w.bits(u32::from(byte)))
                };
                Ok(())
            }

            fn flush(&mut self) -> nb::Result<(), Error> {
                if self.peripheral.csr().read().txempty().bit_is_set() {
                    Ok(())
                } else {
                    Err(nb::Error::WouldBlock)
                }
            }
        }

        impl hal::serial::Read<u8> for $name {
            type Error = Error;
            fn read(&mut self) -> nb::Result<u8, Error> {
                embedded_hal_nb::serial::Read::read(self)
            }
        }

        impl hal::serial::Write<u8> for $name {
            type Error = Error;
            fn write(&mut self, byte: u8) -> nb::Result<(), Error> {
                embedded_hal_nb::serial::Write::write(self, byte)
            }

            fn flush(&mut self) -> nb::Result<(), Error> {
                embedded_hal_nb::serial::Write::flush(self)
            }
        }
    };
}

usart!(Usart0, USART0, Usart0Clock<Enabled>, Pa5<PfA>, Pa6<PfA>);
#[cfg(not(feature = "atsam4s_a"))]
usart!(Usart1, USART1, Usart1Clock<Enabled>, Pa21<PfA>, Pa22<PfA>);
