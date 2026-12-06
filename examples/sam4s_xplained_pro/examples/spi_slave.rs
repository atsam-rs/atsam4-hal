#![no_std]
#![no_main]

use cortex_m_rt::entry;
use hal::{
    gpio::{GpioExt, Ports},
    hal::spi::{FullDuplex, MODE_0},
    spi::{BitWidth, SpiSlave},
};
use sam4s_xplained_pro_examples::{clocks, disable_watchdog, hal};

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
    let io = &p.MATRIX;
    let mut spi = SpiSlave::new(
        p.SPI,
        clocks.spi.into_enabled_clock(),
        (
            pins.pa12.into_peripheral_function_a(io),
            pins.pa13.into_peripheral_function_a(io),
            pins.pa14.into_peripheral_function_a(io),
            pins.pa11.into_peripheral_function_a(io),
        ),
        MODE_0,
        BitWidth::Width8Bit,
    );
    nb::block!(spi.send(0xa5)).unwrap();
    loop {
        if let Ok(word) = spi.read() {
            let _ = nb::block!(spi.send(word));
        }
    }
}
