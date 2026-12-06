//! SAM4S analog comparator.

use crate::{
    clock::{AccClock, Enabled},
    gpio::{ExFn, Pa17, Pa18, Pa19, Pa20, Pb0, Pb1, Pb2, Pb3},
    pac::ACC,
};

pub enum Positive {
    Ad0(Pa17<ExFn>),
    Ad1(Pa18<ExFn>),
    Ad2(Pa19<ExFn>),
    Ad3(Pa20<ExFn>),
    Ad4(Pb0<ExFn>),
    Ad5(Pb1<ExFn>),
    Ad6(Pb2<ExFn>),
    Ad7(Pb3<ExFn>),
}

pub enum Negative {
    TemperatureSensor,
    AnalogReference,
    #[cfg(not(feature = "atsam4s_a"))]
    Dac0,
    #[cfg(not(feature = "atsam4s_a"))]
    Dac1,
    Ad0(Pa17<ExFn>),
    Ad1(Pa18<ExFn>),
    Ad2(Pa19<ExFn>),
    Ad3(Pa20<ExFn>),
}

#[derive(Clone, Copy, Debug)]
pub enum Edge {
    Rising,
    Falling,
    Either,
}

/// Analog hysteresis setting as defined in the device electrical characteristics.
#[derive(Clone, Copy, Debug)]
pub enum Hysteresis {
    Level0,
    Level1,
    Level2,
    Level3,
}

#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub positive_above_negative: bool,
    pub edge_detected: bool,
}

pub struct Comparator {
    peripheral: ACC,
    positive: Positive,
    negative: Negative,
}

impl Comparator {
    pub fn new(
        peripheral: ACC,
        _clock: AccClock<Enabled>,
        positive: Positive,
        negative: Negative,
        edge: Edge,
        hysteresis: Hysteresis,
        high_speed: bool,
    ) -> Self {
        let plus = match positive {
            Positive::Ad0(_) => 0,
            Positive::Ad1(_) => 1,
            Positive::Ad2(_) => 2,
            Positive::Ad3(_) => 3,
            Positive::Ad4(_) => 4,
            Positive::Ad5(_) => 5,
            Positive::Ad6(_) => 6,
            Positive::Ad7(_) => 7,
        };
        let minus = match negative {
            Negative::TemperatureSensor => 0,
            Negative::AnalogReference => 1,
            #[cfg(not(feature = "atsam4s_a"))]
            Negative::Dac0 => 2,
            #[cfg(not(feature = "atsam4s_a"))]
            Negative::Dac1 => 3,
            Negative::Ad0(_) => 4,
            Negative::Ad1(_) => 5,
            Negative::Ad2(_) => 6,
            Negative::Ad3(_) => 7,
        };
        unsafe { peripheral.cr.write_with_zero(|w| w.swrst().set_bit()) };
        peripheral
            .acr
            .write(|w| unsafe { w.bits(((hysteresis as u32) << 1) | u32::from(high_speed)) });
        peripheral
            .mr
            .write(|w| unsafe { w.bits(minus | (plus << 4) | (1 << 8) | ((edge as u32) << 9)) });
        Self {
            peripheral,
            positive,
            negative,
        }
    }

    /// Reads the settled comparator output and acknowledges the latched edge.
    pub fn status(&mut self) -> nb::Result<Status, core::convert::Infallible> {
        let status = self.peripheral.isr.read();
        if status.mask().bit() {
            return Err(nb::Error::WouldBlock);
        }
        Ok(Status {
            positive_above_negative: status.sco().bit(),
            edge_detected: status.ce().bit(),
        })
    }

    pub fn set_edge_interrupt(&mut self, enable: bool) {
        unsafe {
            if enable {
                self.peripheral.ier.write_with_zero(|w| w.ce().set_bit());
            } else {
                self.peripheral.idr.write_with_zero(|w| w.ce().set_bit());
            }
        }
    }

    pub fn release(self) -> (ACC, Positive, Negative) {
        unsafe { self.peripheral.cr.write_with_zero(|w| w.swrst().set_bit()) };
        (self.peripheral, self.positive, self.negative)
    }
}
