//! SAM4S Timer Counter quadrature position counting.

use super::TimerCounter;
use crate::{
    clock::{Enabled, Tc0Clock, Tc1Clock},
    gpio::{Pa0, Pa1, Pa16, PfB},
    pac::TC0,
};
#[cfg(feature = "atsam4s_c")]
use crate::{
    clock::{Tc3Clock, Tc4Clock},
    gpio::{Pc23, Pc24, Pc27},
    pac::TC1,
};

/// Counter state. The position wraps at the hardware's 16-bit boundary,
/// and is cleared on each index edge when an index pin is connected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub edges: u16,
    pub revolutions: u16,
    pub direction: bool,
    pub direction_changed: bool,
    pub index: bool,
    pub phase_error: bool,
}

impl Position {
    fn from_registers(edges: u16, revolutions: u16, status: u32) -> Self {
        Self {
            edges,
            revolutions,
            direction: status & (1 << 8) != 0,
            direction_changed: status & 2 != 0,
            index: status & 1 != 0,
            phase_error: status & 4 != 0,
        }
    }
}

/// Owns the whole TC block because the quadrature decoder uses its shared
/// mode register and takes over channels zero and one.
pub struct Quadrature<T, A, B, I> {
    timer: TimerCounter<T>,
    pins: (A, B, Option<I>),
}

macro_rules! quadrature {
    ($tc:ident, $c0:ident, $c1:ident, $a:ident, $b:ident, $i:ident) => {
        impl TimerCounter<$tc> {
            /// Start counting both edges on each phase input.
            ///
            /// The optional index pin marks a revolution. Filter accepts
            /// values from zero (no filtering) to 63 peripheral clock cycles.
            pub fn into_quadrature(
                self,
                _clock0: $c0<Enabled>,
                _clock1: $c1<Enabled>,
                phase_a: $a<PfB>,
                phase_b: $b<PfB>,
                index: Option<$i<PfB>>,
                filter: u8,
            ) -> Quadrature<$tc, $a<PfB>, $b<PfB>, $i<PfB>> {
                let tc = &self._tc;
                const INPUT_MODE: u32 = 5 | (1 << 8) | (1 << 10);
                unsafe {
                    tc.cmr0().write_with_zero(|w| w.bits(INPUT_MODE));
                    tc.cmr1().write_with_zero(|w| w.bits(INPUT_MODE));
                    tc.qidr.write_with_zero(|w| w.bits(7));
                    tc.bmr.write_with_zero(|w| {
                        w.qden()
                            .set_bit()
                            .posen()
                            .set_bit()
                            .edgpha()
                            .set_bit()
                            .maxfilt()
                            .bits(filter.min(63))
                    });
                    tc.ccr0.write_with_zero(|w| w.clken().set_bit());
                    tc.ccr1.write_with_zero(|w| w.clken().set_bit());
                    tc.bcr.write_with_zero(|w| w.sync().set_bit());
                }
                let _ = tc.qisr.read();
                Quadrature {
                    timer: self,
                    pins: (phase_a, phase_b, index),
                }
            }
        }

        impl Quadrature<$tc, $a<PfB>, $b<PfB>, $i<PfB>> {
            /// Sample position and consume the event flags since the last read.
            pub fn position(&self) -> Position {
                let tc = &self.timer._tc;
                loop {
                    let revolutions = tc.cv1.read().bits() as u16;
                    let edges = tc.cv0.read().bits() as u16;
                    if revolutions == tc.cv1.read().bits() as u16 {
                        return Position::from_registers(edges, revolutions, tc.qisr.read().bits());
                    }
                }
            }

            /// Stop the decoder and return the timer block and pins.
            pub fn release(self) -> (TimerCounter<$tc>, ($a<PfB>, $b<PfB>, Option<$i<PfB>>)) {
                let tc = &self.timer._tc;
                unsafe {
                    tc.ccr0.write_with_zero(|w| w.clkdis().set_bit());
                    tc.ccr1.write_with_zero(|w| w.clkdis().set_bit());
                    tc.bmr.write_with_zero(|w| w.qden().clear_bit());
                }
                (self.timer, self.pins)
            }
        }
    };
}

quadrature!(TC0, Tc0Clock, Tc1Clock, Pa0, Pa1, Pa16);
#[cfg(feature = "atsam4s_c")]
quadrature!(TC1, Tc3Clock, Tc4Clock, Pc23, Pc24, Pc27);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_count_and_latched_flags() {
        assert_eq!(
            Position::from_registers(65535, 3, 0x105),
            Position {
                edges: 65535,
                revolutions: 3,
                direction: true,
                direction_changed: false,
                index: true,
                phase_error: true,
            }
        );
    }
}
