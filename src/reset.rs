//! ATSAM4S processor reset cause and external reset control.

use crate::pac::RSTC;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    PowerOn,
    BackupWakeup,
    Watchdog,
    Software,
    ResetPin,
    Unknown(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub cause: Cause,
    pub reset_pin_high: bool,
    pub reset_pin_event: bool,
    pub reset_in_progress: bool,
}

pub struct ResetController(RSTC);

impl ResetController {
    pub fn new(peripheral: RSTC) -> Self {
        Self(peripheral)
    }

    /// Reads reset status and acknowledges a latched reset pin transition.
    pub fn status(&mut self) -> Status {
        let state = self.0.sr.read();
        Status {
            cause: match state.rsttyp().bits() {
                0 => Cause::PowerOn,
                1 => Cause::BackupWakeup,
                2 => Cause::Watchdog,
                3 => Cause::Software,
                4 => Cause::ResetPin,
                value => Cause::Unknown(value),
            },
            reset_pin_high: state.nrstl().bit(),
            reset_pin_event: state.ursts().bit(),
            reset_in_progress: state.srcmp().bit(),
        }
    }

    /// Resets the processor and its peripherals without driving NRST low.
    pub fn reset(&mut self) -> ! {
        unsafe { self.0.cr.write_with_zero(|w| w.bits((0xa5 << 24) | 0b101)) };
        loop {
            cortex_m::asm::nop();
        }
    }

    pub fn release(self) -> RSTC {
        self.0
    }
}
