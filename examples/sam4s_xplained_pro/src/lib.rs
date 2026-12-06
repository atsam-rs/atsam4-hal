#![no_std]

pub use atsam4_hal as hal;
use hal::hal::watchdog::WatchdogDisable;
use hal::{clock::*, gpio::*, pac, watchdog::Watchdog};
use paste::paste;

hal::define_pin_map! {
    /// Board connections from the sam_xplained SAM4S Xplained Pro pin map.
    struct BoardPins,
    pin led0 = c23<Output<OpenDrain>, into_open_drain_output>,
    pin usb_dm = b10<SysFn, into_system_function>,
    pin usb_dp = b11<SysFn, into_system_function>,
}

pub fn clocks(
    pmc: pac::PMC,
    supc: &pac::SUPC,
    efc0: &pac::EFC0,
    efc1: &pac::EFC1,
) -> ClockController {
    ClockController::new(
        pmc,
        supc,
        efc0,
        efc1,
        MainClock::Crystal12MhzMck60Mhz,
        SlowClock::RcOscillator32Khz,
    )
}

pub fn disable_watchdog(wdt: pac::WDT) {
    Watchdog::new(wdt).disable();
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    // Leave the debugger able to inspect a failed example.
    loop {
        cortex_m::asm::wfi();
    }
}
