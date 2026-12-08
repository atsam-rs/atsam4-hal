//! SAM4S PMC Wait mode, with SRAM retention and clock restoration.

#[cfg(feature = "atsam4sd")]
use super::EFC1;
use super::{
    ClockController, EFC0, disable_plla_clock, enable_fast_rc_oscillator,
    switch_to_fast_rc_oscillator, wait_for_fast_rc_oscillator_to_stabilize,
    wait_for_main_clock_ready, wait_for_master_clock_ready, wait_for_plla_lock,
};
use cortex_m::{asm, interrupt};

const MAIN_CLOCK: u32 = 1;
const CSS: u32 = 3;
const PRESCALER: u32 = 7 << 4;
const PLL_DIVIDERS: u32 = 3 << 12;
const KEY: u32 = 0x37 << 16;
const XTAL_SELECTED: u32 = 1 << 24;
const XTAL_ENABLE: u32 = 1;
const XTAL_BYPASS: u32 = 1 << 1;
const PLLA_ONE: u32 = 1 << 29;
const PLL_MULTIPLIER: u32 = 0x7ff << 16;
const FLASH_WAIT_STATES: u32 = 0xf << 8;
const SLEEPDEEP: u32 = 1 << 2;
const SEVONPEND: u32 = 1 << 4;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum WaitFlash {
    Standby = 0,
    DeepPowerDown = 1,
    Idle = 2,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct WakeSources {
    pub high_pins: u16,
    pub low_pins: u16,
    pub rtt_alarm: bool,
    pub rtc_alarm: bool,
    pub usb_alarm: bool,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum WaitError {
    NoWakeSource,
    ConflictingPolarity,
    PmcWriteProtected,
}

impl WakeSources {
    fn registers(self, flash: WaitFlash) -> Result<(u32, u32), WaitError> {
        if self.high_pins & self.low_pins != 0 {
            return Err(WaitError::ConflictingPolarity);
        }
        let sources = u32::from(self.high_pins | self.low_pins)
            | (u32::from(self.rtt_alarm) << 16)
            | (u32::from(self.rtc_alarm) << 17)
            | (u32::from(self.usb_alarm) << 18);
        if sources == 0 {
            return Err(WaitError::NoWakeSource);
        }
        Ok((
            sources | (1 << 20) | ((flash as u32) << 21),
            u32::from(self.high_pins),
        ))
    }
}

impl ClockController {
    /// Enter PMC Wait mode and restore the clock tree before handling interrupts.
    ///
    /// WKUP polarity and PMC alarm enables apply to this call. Set up RTT/RTC,
    /// USB suspend, or WKUP pin hardware first. RTT alarm deadlines use the
    /// slow clock and continue running during Wait.
    ///
    /// # Safety
    ///
    /// Call from thread mode with every master-clock-dependent transfer and
    /// timer quiesced or prepared for clock interruption. Pause SysTick-based
    /// scheduling and arrange for an armed wake source before calling. If the
    /// USB alarm is enabled, put the USB controller and bus in suspend first.
    /// An NMI handler must tolerate the temporary clock configuration and may
    /// not modify the PMC or EFC during the transition.
    pub unsafe fn enter_wait(
        &mut self,
        efc0: &EFC0,
        #[cfg(feature = "atsam4sd")] efc1: &EFC1,
        flash: WaitFlash,
        wake: WakeSources,
    ) -> Result<(), WaitError> {
        let (fsmr, fspr) = wake.registers(flash)?;
        let pmc = &self.pmc;
        if pmc.pmc_wpmr.read().wpen().bit_is_set() {
            return Err(WaitError::PmcWriteProtected);
        }
        interrupt::free(|_| {
            let scb = unsafe { &*cortex_m::peripheral::SCB::PTR };
            let scr = scb.scr.read();
            unsafe { scb.scr.write((scr & !SLEEPDEEP) | SEVONPEND) };
            asm::sev();
            asm::wfe();

            let old_fsmr = pmc.pmc_fsmr.read().bits();
            let old_fspr = pmc.pmc_fspr.read().bits();
            let mor = pmc.ckgr_mor.read().bits();
            let mckr = pmc.pmc_mckr.read().bits();
            let plla = pmc.ckgr_pllar.read().bits();
            let pllb = pmc.ckgr_pllbr.read().bits();
            let fmr0 = efc0.fmr.read().bits();
            #[cfg(feature = "atsam4sd")]
            let fmr1 = efc1.fmr.read().bits();

            // Lower MCK before changing the PLL inputs or flash timing.
            pmc.pmc_mckr
                .write(|w| unsafe { w.bits((mckr & !CSS) | MAIN_CLOCK) });
            wait_for_master_clock_ready(pmc);
            enable_fast_rc_oscillator(pmc);
            wait_for_fast_rc_oscillator_to_stabilize(pmc);
            switch_to_fast_rc_oscillator(pmc);
            wait_for_main_clock_ready(pmc);
            disable_plla_clock(pmc);
            pmc.ckgr_pllbr.modify(|_, w| unsafe { w.mulb().bits(0) });
            pmc.ckgr_mor
                .modify(|_, w| w.key().passwd().moscxten().clear_bit());
            efc0.fmr
                .write(|w| unsafe { w.bits(fmr0 & !FLASH_WAIT_STATES) });
            #[cfg(feature = "atsam4sd")]
            efc1.fmr
                .write(|w| unsafe { w.bits(fmr1 & !FLASH_WAIT_STATES) });
            pmc.pmc_fspr.write(|w| unsafe { w.bits(fspr) });
            pmc.pmc_fsmr.write(|w| unsafe { w.bits(fsmr) });
            asm::dsb();
            asm::wfe();
            wait_for_master_clock_ready(pmc);

            pmc.pmc_fsmr.write(|w| unsafe { w.bits(old_fsmr) });
            pmc.pmc_fspr.write(|w| unsafe { w.bits(old_fspr) });
            efc0.fmr.write(|w| unsafe { w.bits(fmr0) });
            #[cfg(feature = "atsam4sd")]
            efc1.fmr.write(|w| unsafe { w.bits(fmr1) });

            // Start the crystal while remaining on the RC oscillator.
            if mor & XTAL_SELECTED != 0 {
                let rc = pmc.ckgr_mor.read().bits();
                let startup = (mor & (XTAL_ENABLE | XTAL_BYPASS | (0xff << 8)))
                    | (rc & ((7 << 4) | (1 << 3)));
                pmc.ckgr_mor.write(|w| unsafe { w.bits(startup | KEY) });
                while pmc.pmc_sr.read().moscxts().bit_is_clear() {}
            }
            pmc.ckgr_mor.write(|w| unsafe { w.bits(mor | KEY) });
            wait_for_main_clock_ready(pmc);
            if mor & XTAL_SELECTED == 0 {
                wait_for_fast_rc_oscillator_to_stabilize(pmc);
            }
            pmc.ckgr_pllar.write(|w| unsafe { w.bits(plla | PLLA_ONE) });
            pmc.ckgr_pllbr.write(|w| unsafe { w.bits(pllb) });
            if plla & PLL_MULTIPLIER != 0 && plla & 0xff != 0 {
                wait_for_plla_lock(pmc);
            }
            if pllb & PLL_MULTIPLIER != 0 && pllb & 0xff != 0 {
                while pmc.pmc_sr.read().lockb().bit_is_clear() {}
            }
            pmc.pmc_mckr.modify(|r, w| unsafe {
                let dividers = PRESCALER | PLL_DIVIDERS;
                w.bits((r.bits() & !dividers) | (mckr & dividers))
            });
            wait_for_master_clock_ready(pmc);
            pmc.pmc_mckr.write(|w| unsafe { w.bits(mckr) });
            wait_for_master_clock_ready(pmc);
            unsafe { scb.scr.write(scr) };
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_wake_sources_and_low_power_fields() {
        let mut wake = WakeSources {
            high_pins: 1 << 15,
            low_pins: 1,
            rtt_alarm: true,
            rtc_alarm: false,
            usb_alarm: false,
        };
        assert_eq!(
            wake.registers(WaitFlash::DeepPowerDown),
            Ok((0x0031_8001, 0x8000))
        );
        wake.low_pins |= 1 << 15;
        assert_eq!(
            wake.registers(WaitFlash::Idle),
            Err(WaitError::ConflictingPolarity)
        );
        wake.high_pins = 0;
        wake.low_pins = 0;
        wake.rtt_alarm = false;
        assert_eq!(
            wake.registers(WaitFlash::Standby),
            Err(WaitError::NoWakeSource)
        );
    }
}
