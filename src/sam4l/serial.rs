//! Polled USART1 for the board's EDBG virtual COM port.

use embedded_hal_nb::{
    nb,
    serial::{Error, ErrorKind, ErrorType, Read, Write},
};

use crate::{clock::Clocks, gpio::Gpio, pac::USART1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RxError {
    Overrun,
    FrameFormat,
    Parity,
}

impl Error for RxError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Overrun => ErrorKind::Overrun,
            Self::FrameFormat => ErrorKind::FrameFormat,
            Self::Parity => ErrorKind::Parity,
        }
    }
}

pub struct Usart1 {
    usart: USART1,
}

impl Usart1 {
    /// Configure the PC26/PC27 serial port for 115200 baud, 8N1.
    pub fn new(usart: USART1, clocks: &mut Clocks, gpio: &mut Gpio) -> Self {
        clocks.enable_usart1();
        usart.usart_mode_cr_usart().write(|w| {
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
        });
        usart.usart_mode_mr().write(|w| {
            w.mode()
                .normal()
                .usclks()
                .mck()
                .chrl()
                ._8()
                .par()
                .none()
                .nbstop()
                ._1()
        });
        // 12 MHz / (16 * (6 + 4/8)) is 115385 baud, about 0.16% high.
        usart.brgr.write(|w| unsafe { w.cd().bits(6).fp().bits(4) });
        usart
            .usart_mode_cr_usart()
            .write(|w| w.rxen().set_bit().txen().set_bit());
        gpio.mux_usart1();
        Self { usart }
    }
}

impl ErrorType for Usart1 {
    type Error = RxError;
}

impl Read<u8> for Usart1 {
    fn read(&mut self) -> nb::Result<u8, Self::Error> {
        let status = self.usart.usart_mode_csr_usart().read();
        let error = if status.ovre().bit_is_set() {
            Some(RxError::Overrun)
        } else if status.frame().bit_is_set() {
            Some(RxError::FrameFormat)
        } else if status.pare().bit_is_set() {
            Some(RxError::Parity)
        } else {
            None
        };

        if let Some(error) = error {
            if status.rxrdy().bit_is_set() {
                self.usart.rhr.read();
            }
            self.usart
                .usart_mode_cr_usart()
                .write(|w| w.rststa().set_bit());
            return Err(nb::Error::Other(error));
        }

        if !status.rxrdy().bit_is_set() {
            return Err(nb::Error::WouldBlock);
        }
        Ok(self.usart.rhr.read().rxchr().bits() as u8)
    }
}

impl Write<u8> for Usart1 {
    fn write(&mut self, byte: u8) -> nb::Result<(), Self::Error> {
        if !self
            .usart
            .usart_mode_csr_usart()
            .read()
            .txrdy()
            .bit_is_set()
        {
            return Err(nb::Error::WouldBlock);
        }
        self.usart
            .thr
            .write(|w| unsafe { w.txchr().bits(u16::from(byte)) });
        Ok(())
    }

    fn flush(&mut self) -> nb::Result<(), Self::Error> {
        if !self
            .usart
            .usart_mode_csr_usart()
            .read()
            .txempty()
            .bit_is_set()
        {
            return Err(nb::Error::WouldBlock);
        }
        Ok(())
    }
}
