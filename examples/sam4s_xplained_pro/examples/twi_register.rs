#![no_std]
#![no_main]

use cortex_m_rt::entry;
use embedded_hal::i2c::I2c;
use fugit::RateExtU32;
use hal::{
    gpio::{GpioExt, Ports},
    twi::Twi0,
};
use sam4s_xplained_pro_examples::{clocks, disable_watchdog, hal};

/// Set these values to match the attached sensor's register map.
const ADDRESS: u8 = 0x50;
const REGISTER: u8 = 0;
/// 0 = pending, 1 = success, 2 = transfer failed.
#[no_mangle]
static mut TWI_STAGE: u8 = 0;
#[no_mangle]
static mut TWI_DATA: u8 = 0;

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
    let mut twi = Twi0::new(
        p.TWI0,
        clocks.twi_0.into_enabled_clock(),
        (
            pins.pa3.into_peripheral_function_a(&p.MATRIX),
            pins.pa4.into_peripheral_function_a(&p.MATRIX),
        ),
        100.kHz(),
    )
    .unwrap();
    let mut value = [0];
    let stage = if twi.write_read(ADDRESS, &[REGISTER], &mut value).is_ok() {
        unsafe { core::ptr::addr_of_mut!(TWI_DATA).write_volatile(value[0]) };
        1
    } else {
        2
    };
    unsafe { core::ptr::addr_of_mut!(TWI_STAGE).write_volatile(stage) };
    loop {
        cortex_m::asm::wfi();
    }
}
