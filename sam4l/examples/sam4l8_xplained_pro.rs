#![no_std]
#![no_main]

use core::panic::PanicInfo;

use atsam4l_hal::{
    clock::{Clocks, CRYSTAL_HZ},
    gpio::Gpio,
    pac,
    serial::Usart1,
};
use cortex_m::peripheral::syst::SystClkSource;
use cortex_m_rt::entry;
use embedded_hal::digital::{OutputPin, PinState};
use embedded_hal_nb::{
    nb,
    serial::{Read, Write},
};

#[entry]
fn main() -> ! {
    let peripherals = pac::Peripherals::take().unwrap();
    let mut core = cortex_m::Peripherals::take().unwrap();
    let mut clocks =
        Clocks::from_12mhz_crystal(peripherals.PM, peripherals.SCIF, &peripherals.BPM).unwrap();
    let mut gpio = Gpio::new(peripherals.GPIO, &clocks);
    let mut serial = Usart1::new(peripherals.USART1, &mut clocks, &mut gpio);
    let mut led = gpio.pc07_output(PinState::High);
    let mut led_level = PinState::High;

    core.SYST.set_clock_source(SystClkSource::Core);
    core.SYST.set_reload(CRYSTAL_HZ / 2 - 1);
    core.SYST.clear_current();
    core.SYST.enable_counter();

    for &byte in b"SAM4L8 Xplained Pro console\r\n" {
        nb::block!(serial.write(byte)).unwrap();
    }

    loop {
        if core.SYST.has_wrapped() {
            led_level = !led_level;
            led.set_state(led_level).unwrap();
        }
        if let Ok(byte) = serial.read() {
            nb::block!(serial.write(byte)).unwrap();
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::bkpt();
    }
}
