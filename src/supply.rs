//! SAM4S supply controller wake-up configuration and Backup mode.

use crate::pac::SUPC;
use cortex_m::peripheral::SCB;

#[derive(Clone, Copy, Debug)]
pub enum WakeLevel {
    Low,
    High,
}

#[derive(Clone, Copy, Debug)]
pub enum Debounce {
    Immediate,
    Cycles3,
    Cycles32,
    Cycles512,
    Cycles4096,
    Cycles32768,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidWakePin;

/// Owns the supply controller. Configure the main and slow clocks before
/// handing the peripheral to this driver.
pub struct SupplyController(SUPC);

impl SupplyController {
    pub fn new(peripheral: SUPC) -> Self {
        Self(peripheral)
    }

    /// Configures a physical WKUP input by its datasheet signal number.
    /// Use `None` to disable this source.
    pub fn set_wake_pin(
        &mut self,
        index: u8,
        level: Option<WakeLevel>,
    ) -> Result<(), InvalidWakePin> {
        if index >= 16 || (cfg!(feature = "atsam4s_a") && index == 11) {
            return Err(InvalidWakePin);
        }
        let mask = 1 << index;
        let value = match level {
            None => 0,
            Some(WakeLevel::Low) => mask,
            Some(WakeLevel::High) => mask | (mask << 16),
        };
        self.0
            .wuir
            .modify(|r, w| unsafe { w.bits((r.bits() & !(mask | (mask << 16))) | value) });
        Ok(())
    }

    /// The RTC or RTT alarm must also be configured in its respective peripheral.
    pub fn set_alarm_wakeup(&mut self, rtc: bool, rtt: bool) {
        self.0.wumr.modify(|r, w| unsafe {
            w.bits((r.bits() & !0x0c) | (u32::from(rtc) << 3) | (u32::from(rtt) << 2))
        });
    }

    pub fn set_debounce(&mut self, debounce: Debounce) {
        self.0
            .wumr
            .modify(|r, w| unsafe { w.bits((r.bits() & !(7 << 12)) | ((debounce as u32) << 12)) });
    }

    /// Enters Backup mode. Configure a wake source before calling. Waking
    /// resets the CPU and its peripherals and starts execution at the vector.
    pub fn enter_backup(self, scb: &mut SCB) -> ! {
        scb.set_sleepdeep();
        cortex_m::asm::dsb();
        unsafe {
            self.0
                .cr
                .write_with_zero(|w| w.key().passwd().vroff().set_bit())
        };
        loop {
            cortex_m::asm::wfe();
        }
    }

    pub fn release(self) -> SUPC {
        self.0
    }
}
