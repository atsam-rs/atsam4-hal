//! Four independent SAM4S PWM channels with high and low outputs.

pub mod synchronized;

use crate::{
    clock::{Enabled, PwmClock},
    gpio::*,
    pac::PWM,
};
use fugit::HertzU32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidClock,
    InvalidPeriod,
    InvalidDuty,
}

impl embedded_hal_1::pwm::Error for Error {
    fn kind(&self) -> embedded_hal_1::pwm::ErrorKind {
        embedded_hal_1::pwm::ErrorKind::Other
    }
}

/// PWM clock source. Prescaled master clock uses divisors 1 through 1024.
#[derive(Clone, Copy)]
pub enum Clock {
    Master { prescaler: u8 },
    A,
    B,
}

/// Shared clock divider, giving MCK / (2^prescaler * divider).
#[derive(Clone, Copy)]
pub struct Divider {
    pub prescaler: u8,
    pub divider: u8,
}

#[derive(Clone, Copy)]
pub struct Config {
    pub clock: Clock,
    pub frequency: HertzU32,
    pub center_aligned: bool,
    /// Inverts the high and low output polarities.
    pub inverted: bool,
}

pub struct Pwm {
    peripheral: PWM,
    clock_hz: u32,
    shared: [Option<Divider>; 2],
}

impl Pwm {
    pub fn new(peripheral: PWM, clock: PwmClock<Enabled>) -> Self {
        // Start with independent, disabled channels.
        unsafe { peripheral.dis.write_with_zero(|w| w.bits(0xf)) };
        while peripheral.sr.read().bits() & 0xf != 0 {}
        peripheral.scm.write(|w| unsafe { w.bits(0) });
        peripheral.smmr.write(|w| unsafe { w.bits(0) });
        unsafe { peripheral.osc.write_with_zero(|w| w.bits(0x000f_000f)) };
        Self {
            peripheral,
            clock_hz: clock.frequency().raw(),
            shared: [None, None],
        }
    }

    /// Configures both shared clocks while channels are free.
    pub fn set_shared_clocks(
        &mut self,
        a: Option<Divider>,
        b: Option<Divider>,
    ) -> Result<(), Error> {
        let encode = |divider: Option<Divider>| match divider {
            Some(d) if d.prescaler <= 10 && d.divider != 0 => {
                Ok((u32::from(d.prescaler) << 8) | u32::from(d.divider))
            }
            Some(_) => Err(Error::InvalidClock),
            None => Ok(0),
        };
        let clocks = encode(a)? | encode(b)? << 16;
        self.peripheral.clk.write(|w| unsafe { w.bits(clocks) });
        self.shared = [a, b];
        Ok(())
    }

    pub fn channels(&mut self) -> Channels<'_> {
        Channels {
            ch0: Channel { pwm: self },
            ch1: Channel { pwm: self },
            ch2: Channel { pwm: self },
            ch3: Channel { pwm: self },
        }
    }

    pub fn release(self) -> PWM {
        self.peripheral
    }
}

pub struct Channels<'a> {
    pub ch0: Channel<'a, 0>,
    pub ch1: Channel<'a, 1>,
    pub ch2: Channel<'a, 2>,
    pub ch3: Channel<'a, 3>,
}

pub struct Channel<'a, const N: u8> {
    pwm: &'a Pwm,
}

mod sealed {
    pub trait High<const N: u8> {}
    pub trait Low<const N: u8> {}
}

pub trait HighPin<const N: u8>: sealed::High<N> {}
pub trait LowPin<const N: u8>: sealed::Low<N> {}

macro_rules! pins {
    ($n:literal, $kind:ident, $sealed:ident, $($(#[$cfg:meta])* $pin:ty),+ $(,)?) => {
        $($(#[$cfg])* impl $kind<$n> for $pin {} $(#[$cfg])* impl sealed::$sealed<$n> for $pin {})+
    };
}

pins!(0, HighPin, High, Pa0<PfA>, Pa11<PfB>, Pb0<PfA>, #[cfg(not(feature = "atsam4s_a"))] Pa23<PfB>, #[cfg(feature = "atsam4s_c")] Pc18<PfB>);
pins!(1, HighPin, High, Pa1<PfA>, Pa12<PfB>, Pb1<PfA>, #[cfg(not(feature = "atsam4s_a"))] Pa24<PfB>, #[cfg(feature = "atsam4s_c")] Pc19<PfB>);
pins!(2, HighPin, High, Pa2<PfA>, Pa13<PfB>, Pb4<PfB>, #[cfg(not(feature = "atsam4s_a"))] Pa25<PfB>, #[cfg(feature = "atsam4s_c")] Pc20<PfB>);
pins!(3, HighPin, High, Pa7<PfB>, Pa14<PfB>, Pa17<PfC>, #[cfg(not(feature = "atsam4s_a"))] Pb14<PfB>, #[cfg(feature = "atsam4s_c")] Pc21<PfB>);
pins!(0, LowPin, Low, Pa19<PfB>, Pb5<PfB>, #[cfg(feature = "atsam4s_c")] Pc0<PfB>, #[cfg(feature = "atsam4s_c")] Pc13<PfB>);
pins!(1, LowPin, Low, Pa20<PfB>, Pb12<PfA>, #[cfg(feature = "atsam4s_c")] Pc1<PfB>, #[cfg(feature = "atsam4s_c")] Pc15<PfB>);
pins!(2, LowPin, Low, Pa16<PfC>, #[cfg(not(feature = "atsam4s_a"))] Pa30<PfA>, #[cfg(not(feature = "atsam4s_a"))] Pb13<PfA>, #[cfg(feature = "atsam4s_c")] Pc2<PfB>);
pins!(3, LowPin, Low, Pa15<PfC>, #[cfg(feature = "atsam4s_c")] Pc3<PfB>, #[cfg(feature = "atsam4s_c")] Pc22<PfB>);

pub struct Output<'a, const N: u8, P> {
    channel: Channel<'a, N>,
    pins: Option<P>,
    period: u16,
    duty: u16,
    frequency: HertzU32,
}

impl<const N: u8, P> Output<'_, N, P> {
    pub fn frequency(&self) -> HertzU32 {
        self.frequency
    }

    pub fn is_enabled(&self) -> bool {
        self.channel.pwm.peripheral.sr.read().bits() & (1 << N) != 0
    }

    pub fn enable(&mut self) {
        unsafe {
            self.channel
                .pwm
                .peripheral
                .ena
                .write_with_zero(|w| w.bits(1 << N))
        };
    }

    pub fn disable(&mut self) {
        unsafe {
            self.channel
                .pwm
                .peripheral
                .dis
                .write_with_zero(|w| w.bits(1 << N))
        };
        while self.is_enabled() {}
    }

    pub fn release(mut self) -> P {
        self.disable();
        self.pins.take().unwrap()
    }
}

impl<const N: u8, P> Drop for Output<'_, N, P> {
    fn drop(&mut self) {
        if self.pins.is_some() {
            self.disable();
        }
    }
}

macro_rules! channel {
    ($n:literal, $mode:ident, $duty:ident, $update:ident, $period:ident, $dead_time:ident) => {
        impl<'a> Channel<'a, $n> {
            pub fn high<P: HighPin<$n>>(
                self,
                pin: P,
                config: Config,
            ) -> Result<Output<'a, $n, P>, Error> {
                self.configure(pin, config, false)
            }

            pub fn low<P: LowPin<$n>>(
                self,
                pin: P,
                config: Config,
            ) -> Result<Output<'a, $n, P>, Error> {
                self.configure(pin, config, true)
            }

            /// Binds both complementary outputs to this channel.
            pub fn complementary<H: HighPin<$n>, L: LowPin<$n>>(
                self,
                high: H,
                low: L,
                config: Config,
            ) -> Result<Output<'a, $n, (H, L)>, Error> {
                self.configure((high, low), config, false)
            }

            fn configure<P>(
                self,
                pins: P,
                config: Config,
                low_output: bool,
            ) -> Result<Output<'a, $n, P>, Error> {
                let (source, divisor) = match config.clock {
                    Clock::Master { prescaler } if prescaler <= 10 => {
                        (u32::from(prescaler), 1 << prescaler)
                    }
                    Clock::Master { .. } => return Err(Error::InvalidClock),
                    Clock::A | Clock::B => {
                        let index = usize::from(matches!(config.clock, Clock::B));
                        let shared = self.pwm.shared[index].ok_or(Error::InvalidClock)?;
                        (
                            11 + index as u32,
                            u32::from(shared.divider) << shared.prescaler,
                        )
                    }
                };
                let clock = self.pwm.clock_hz / divisor / if config.center_aligned { 2 } else { 1 };
                let frequency = config.frequency.raw();
                if frequency == 0 || frequency > clock / 2 {
                    return Err(Error::InvalidPeriod);
                }
                let period =
                    u16::try_from(clock.div_ceil(frequency)).map_err(|_| Error::InvalidPeriod)?;
                let peripheral = &self.pwm.peripheral;
                unsafe { peripheral.dis.write_with_zero(|w| w.bits(1 << $n)) };
                while peripheral.sr.read().bits() & (1 << $n) != 0 {}
                // CDTY counts from the start of the period. CPOL controls OCx's
                // starting level. Enable the complementary signal generator.
                peripheral.$mode.write(|w| unsafe {
                    w.bits(
                        source
                            | (u32::from(config.center_aligned) << 8)
                            | (u32::from(!(config.inverted ^ low_output)) << 9)
                            | (1 << 16),
                    )
                });
                peripheral.$dead_time.write(|w| unsafe { w.bits(0) });
                peripheral
                    .$period
                    .write(|w| unsafe { w.bits(u32::from(period)) });
                peripheral.$duty.write(|w| unsafe { w.bits(0) });
                Ok(Output {
                    channel: self,
                    pins: Some(pins),
                    period,
                    duty: 0,
                    frequency: HertzU32::from_raw(clock / u32::from(period)),
                })
            }
        }

        impl<P> embedded_hal_1::pwm::ErrorType for Output<'_, $n, P> {
            type Error = Error;
        }

        impl<P> embedded_hal_1::pwm::SetDutyCycle for Output<'_, $n, P> {
            fn max_duty_cycle(&self) -> u16 {
                self.period
            }

            fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Error> {
                if duty > self.period {
                    return Err(Error::InvalidDuty);
                }
                let peripheral = &self.channel.pwm.peripheral;
                if self.is_enabled() {
                    unsafe {
                        peripheral
                            .$update
                            .write_with_zero(|w| w.bits(u32::from(duty)))
                    };
                } else {
                    peripheral
                        .$duty
                        .write(|w| unsafe { w.bits(u32::from(duty)) });
                }
                self.duty = duty;
                Ok(())
            }
        }

        impl<P> hal::PwmPin for Output<'_, $n, P> {
            type Duty = u16;
            fn disable(&mut self) {
                Self::disable(self);
            }
            fn enable(&mut self) {
                Self::enable(self);
            }
            fn get_duty(&self) -> u16 {
                self.duty
            }
            fn get_max_duty(&self) -> u16 {
                self.period
            }
            fn set_duty(&mut self, duty: u16) {
                let _ =
                    embedded_hal_1::pwm::SetDutyCycle::set_duty_cycle(self, duty.min(self.period));
            }
        }
    };
}

channel!(0, cmr0, cdty0, cdtyupd0, cprd0, dt0);
channel!(1, cmr1, cdty1, cdtyupd1, cprd1, dt1);
channel!(2, cmr2, cdty2, cdtyupd2, cprd2, dt2);
channel!(3, cmr3, cdty3, cdtyupd3, cprd3, dt3);
