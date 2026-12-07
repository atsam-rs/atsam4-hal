//! Startup from the reset clock using the board's 12 MHz crystal.

use crate::pac::{BPM, PM, SCIF};
use cortex_m::interrupt;

const UNLOCK_KEY: u8 = 0xaa;
const MCCTRL_OFFSET: u16 = 0x00;
const PBAMASK_OFFSET: u16 = 0x28;
const OSCCTRL0_OFFSET: u16 = 0x20;
const OSCILLATOR_READY_POLLS: u32 = 100_000;

pub const CRYSTAL_HZ: u32 = 12_000_000;

#[derive(Debug, PartialEq, Eq)]
pub enum ClockError {
    UnexpectedClockConfiguration,
    CrystalDidNotStart,
    ClockSwitchFailed,
}

/// Owns the power manager after selecting the external crystal as the main clock.
pub struct Clocks {
    pm: PM,
    _scif: SCIF,
}

impl Clocks {
    /// Switch from the undivided reset clock in Power Scaling Mode 0 to a
    /// connected 12 MHz crystal. Call before starting the peripheral drivers.
    pub fn from_12mhz_crystal(pm: PM, scif: SCIF, bpm: &BPM) -> Result<Self, ClockError> {
        let power = bpm.pmcon.read();
        if power.ps().bits() != 0
            || power.pscreq().bit_is_set()
            || power.fastwkup().bit_is_set()
            || pm.mcctrl.read().mcsel().bits() != 0
            || pm.cpusel.read().cpudiv().bit_is_set()
            || pm.pbasel.read().pbdiv().bit_is_set()
            || !pm.pbcmask.read().gpio_().bit_is_set()
        {
            return Err(ClockError::UnexpectedClockConfiguration);
        }

        // Protected writes must immediately follow the unlock access.
        interrupt::free(|_| {
            scif.unlock
                .write(|w| unsafe { w.key().bits(UNLOCK_KEY).addr().bits(OSCCTRL0_OFFSET) });
            // Gain G3 covers 8–16 MHz. Startup value 4 allows 4096 RCSYS cycles.
            scif.oscctrl0.write(|w| unsafe {
                w.mode()
                    .set_bit()
                    .gain()
                    .bits(3)
                    .startup()
                    .bits(4)
                    .oscen()
                    .set_bit()
            });
        });

        for _ in 0..OSCILLATOR_READY_POLLS {
            if scif.pclksr.read().osc0rdy().bit_is_set() {
                interrupt::free(|_| {
                    pm.unlock
                        .write(|w| unsafe { w.key().bits(UNLOCK_KEY).addr().bits(MCCTRL_OFFSET) });
                    // MCSEL 1 selects OSC0.
                    pm.mcctrl.write(|w| unsafe { w.mcsel().bits(1) });
                });
                if pm.mcctrl.read().mcsel().bits() == 1 {
                    return Ok(Self { pm, _scif: scif });
                }
                return Err(ClockError::ClockSwitchFailed);
            }
        }

        Err(ClockError::CrystalDidNotStart)
    }

    pub(crate) fn enable_usart1(&mut self) {
        interrupt::free(|_| {
            let enabled = self.pm.pbamask.read().bits();
            self.pm
                .unlock
                .write(|w| unsafe { w.key().bits(UNLOCK_KEY).addr().bits(PBAMASK_OFFSET) });
            self.pm
                .pbamask
                .write(|w| unsafe { w.bits(enabled).usart1_().set_bit() });
        });
    }
}
