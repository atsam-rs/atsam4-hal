//! Delays

use cortex_m::peripheral::SYST;
use cortex_m::peripheral::syst::SystClkSource;
use fugit::HertzU32 as Hertz;
pub use hal::blocking::delay::{DelayMs, DelayUs};

use crate::clock::*;

/// System timer (SysTick) as a delay provider
pub struct Delay {
    sysclock: Hertz,
    syst: SYST,
}

impl Delay {
    /// Configures the system timer (SysTick) as a delay provider
    pub fn new(mut syst: SYST) -> Self {
        syst.set_clock_source(SystClkSource::Core);

        Delay {
            syst,
            sysclock: get_master_clock_frequency(),
        }
    }

    /// Releases the system timer (SysTick) resource
    pub fn free(self) -> SYST {
        self.syst
    }
}

impl DelayMs<u32> for Delay {
    fn delay_ms(&mut self, ms: u32) {
        self.delay_ticks((u64::from(ms) * u64::from(self.sysclock.raw())).div_ceil(1_000));
    }
}

impl DelayMs<u16> for Delay {
    fn delay_ms(&mut self, ms: u16) {
        self.delay_ms(ms as u32);
    }
}

impl DelayMs<u8> for Delay {
    fn delay_ms(&mut self, ms: u8) {
        self.delay_ms(ms as u32);
    }
}

impl DelayUs<u32> for Delay {
    fn delay_us(&mut self, us: u32) {
        self.delay_ticks((u64::from(us) * u64::from(self.sysclock.raw())).div_ceil(1_000_000));
    }
}

impl embedded_hal_1::delay::DelayNs for Delay {
    fn delay_ns(&mut self, ns: u32) {
        self.delay_ticks((u64::from(ns) * u64::from(self.sysclock.raw())).div_ceil(1_000_000_000));
    }

    fn delay_us(&mut self, us: u32) {
        DelayUs::delay_us(self, us);
    }

    fn delay_ms(&mut self, ms: u32) {
        DelayMs::delay_ms(self, ms);
    }
}

impl Delay {
    fn delay_ticks(&mut self, mut ticks: u64) {
        const MAX_TICKS: u64 = 0x0100_0000;
        while ticks != 0 {
            let count = ticks.clamp(2, MAX_TICKS);
            self.syst.set_reload((count - 1) as u32);
            self.syst.clear_current();
            self.syst.enable_counter();
            while !self.syst.has_wrapped() {}
            self.syst.disable_counter();
            ticks = ticks.saturating_sub(count);
        }
    }
}

impl DelayUs<u16> for Delay {
    fn delay_us(&mut self, us: u16) {
        self.delay_us(us as u32)
    }
}

impl DelayUs<u8> for Delay {
    fn delay_us(&mut self, us: u8) {
        self.delay_us(us as u32)
    }
}
