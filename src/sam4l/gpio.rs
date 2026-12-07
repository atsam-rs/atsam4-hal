//! GPIO and mux settings used for SAM4L8 Xplained Pro bring-up.

use core::convert::Infallible;

use crate::{
    clock::Clocks,
    hal_1::digital::{ErrorType, OutputPin, PinState},
    pac::GPIO,
};

pub struct Gpio {
    gpio: GPIO,
}

impl Gpio {
    pub fn new(gpio: GPIO, _clocks: &Clocks) -> Self {
        Self { gpio }
    }

    /// Configure PC07 as a push-pull output and preload the initial level.
    pub fn pc07_output(&mut self, initial: PinState) -> Pc07<'_> {
        let mut output = Pc07 { gpio: &self.gpio };
        let _ = output.set_state(initial);
        self.gpio.odmerc2.write(|w| w.p7().set_bit());
        self.gpio.gpers2.write(|w| w.p7().set_bit());
        self.gpio.oders2.write(|w| w.p7().set_bit());
        output
    }

    pub(crate) fn mux_usart1(&mut self) {
        // PC26 is USART1 RXD and PC27 is USART1 TXD, both on function A.
        self.gpio
            .oderc2
            .write(|w| w.p26().set_bit().p27().set_bit());
        self.gpio
            .pmr0c2
            .write(|w| w.p26().set_bit().p27().set_bit());
        self.gpio
            .pmr1c2
            .write(|w| w.p26().set_bit().p27().set_bit());
        self.gpio
            .pmr2c2
            .write(|w| w.p26().set_bit().p27().set_bit());
        self.gpio
            .gperc2
            .write(|w| w.p26().set_bit().p27().set_bit());
    }
}

pub struct Pc07<'a> {
    gpio: &'a GPIO,
}

impl ErrorType for Pc07<'_> {
    type Error = Infallible;
}

impl OutputPin for Pc07<'_> {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        self.gpio.ovrc2.write(|w| w.p7().set_bit());
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.gpio.ovrs2.write(|w| w.p7().set_bit());
        Ok(())
    }
}
