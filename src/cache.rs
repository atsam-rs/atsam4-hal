//! SAM4SA and SAM4SD Cortex-M cache controller.

use crate::pac::CMCC;

#[derive(Clone, Copy, Debug)]
pub enum MonitorEvent {
    Cycles,
    InstructionHits,
    DataHits,
}

pub struct Cache(CMCC);

impl Cache {
    pub fn new(peripheral: CMCC) -> Self {
        Self(peripheral)
    }

    pub fn is_enabled(&self) -> bool {
        self.0.sr.read().csts().bit()
    }

    /// Enables the unified write-through cache.
    ///
    /// # Safety
    ///
    /// The application must invalidate any cached memory changed by DMA or
    /// flash programming before the CPU uses it again.
    pub unsafe fn enable(&mut self) {
        if !self.is_enabled() {
            self.invalidate_all();
            unsafe { self.0.ctrl.write_with_zero(|w| w.cen().set_bit()) };
            while !self.is_enabled() {}
            cortex_m::asm::dsb();
            cortex_m::asm::isb();
        }
    }

    pub fn disable(&mut self) {
        cortex_m::asm::dsb();
        unsafe { self.0.ctrl.write_with_zero(|w| w.cen().clear_bit()) };
        while self.is_enabled() {}
        cortex_m::asm::isb();
    }

    pub fn invalidate_all(&mut self) {
        cortex_m::asm::dsb();
        unsafe { self.0.maint0.write_with_zero(|w| w.invall().set_bit()) };
        cortex_m::asm::dsb();
        cortex_m::asm::isb();
    }

    pub fn start_monitor(&mut self, event: MonitorEvent) {
        self.stop_monitor();
        self.0.mcfg.write(|w| unsafe { w.bits(event as u32) });
        unsafe { self.0.mctrl.write_with_zero(|w| w.swrst().set_bit()) };
        self.0.men.write(|w| unsafe { w.bits(1) });
    }

    pub fn stop_monitor(&mut self) {
        self.0.men.write(|w| unsafe { w.bits(0) });
    }

    pub fn event_count(&self) -> u32 {
        self.0.msr.read().bits()
    }

    pub fn release(self) -> CMCC {
        self.0
    }
}
