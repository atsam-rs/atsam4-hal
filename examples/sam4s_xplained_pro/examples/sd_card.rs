#![no_std]
#![no_main]

use cortex_m_rt::entry;
use hal::{
    gpio::{GpioExt, Ports},
    hsmci::{Hsmci, Pins},
};
use sam4s_xplained_pro_examples::{clocks, disable_watchdog, hal};

/// 0 = starting, 1 = initialized, 2 = read complete, 3 = initialization failed,
/// 4 = read failed.
#[no_mangle]
static mut SD_STAGE: u32 = 0;
#[no_mangle]
static mut SD_BLOCK: [u8; 512] = [0; 512];

#[entry]
fn main() -> ! {
    let p = hal::pac::Peripherals::take().unwrap();
    disable_watchdog(p.WDT);
    let mut clocks = clocks(p.PMC, &p.SUPC, &p.EFC0, &p.EFC1).peripheral_clocks;
    let pins = Ports::new(
        (p.PIOA, clocks.pio_a.into_enabled_clock()),
        (p.PIOB, clocks.pio_b.into_enabled_clock()),
        (p.PIOC, clocks.pio_c.into_enabled_clock()),
    )
    .split();
    let mut sd = Hsmci::new(
        p.HSMCI,
        clocks.hsmci.into_enabled_clock(),
        Pins {
            clock: pins.pa29.into_peripheral_function_c(&p.MATRIX),
            command: pins.pa28.into_peripheral_function_c(&p.MATRIX),
            data0: pins.pa30.into_peripheral_function_c(&p.MATRIX),
            extra_data: Some((
                pins.pa31.into_peripheral_function_c(&p.MATRIX),
                pins.pa26.into_peripheral_function_c(&p.MATRIX),
                pins.pa27.into_peripheral_function_c(&p.MATRIX),
            )),
        },
    );
    if sd.initialize().is_err() {
        finish(3);
    }
    unsafe { core::ptr::addr_of_mut!(SD_STAGE).write_volatile(1) };
    let mut data = [0; 512];
    if sd.read_block(0, &mut data).is_err() {
        finish(4);
    }
    unsafe {
        core::ptr::addr_of_mut!(SD_BLOCK).write_volatile(data);
    }
    finish(2);
}

fn finish(stage: u32) -> ! {
    unsafe { core::ptr::addr_of_mut!(SD_STAGE).write_volatile(stage) };
    loop {
        cortex_m::asm::wfi();
    }
}
