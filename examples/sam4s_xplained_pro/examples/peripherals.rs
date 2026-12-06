#![no_std]
#![no_main]

use cortex_m_rt::entry;
use embedded_hal::pwm::SetDutyCycle;
use embedded_hal_nb::serial::{Read, Write};
use fugit::RateExtU32;
use sam4s_xplained_pro_examples::{clocks, disable_watchdog, hal};

use hal::{
    crccu::{Crc, Polynomial},
    dacc::{Dacc, Trigger},
    gpio::{GpioExt, Ports},
    hal::spi::FullDuplex,
    pwm::{Clock, Config, Pwm},
    rtc::Rtc,
    spi::{BitWidth, ChipSelectActive, ChipSelectSettings, PeripheralSelectMode, SpiMaster, SpiU8},
    ssc::{Pins as SscPins, Ssc},
    usart::{Config as UsartConfig, Usart1},
};

/// Last successful check, visible from the debugger. 7 means all checks passed.
#[no_mangle]
static mut PERIPHERAL_STAGE: u32 = 0;

fn stage(value: u32) {
    unsafe { core::ptr::addr_of_mut!(PERIPHERAL_STAGE).write_volatile(value) };
}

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

    let mut config = UsartConfig::new(115_200);
    config.local_loopback = true;
    let mut serial = Usart1::new(
        p.USART1,
        clocks.usart_1.into_enabled_clock(),
        (
            pins.pa21.into_peripheral_function_a(io),
            pins.pa22.into_peripheral_function_a(io),
        ),
        config,
    )
    .unwrap();
    for byte in b"SAM4S" {
        nb::block!(serial.write(*byte)).unwrap();
        assert_eq!(nb::block!(serial.read()).unwrap(), *byte);
    }
    nb::block!(serial.flush()).unwrap();
    stage(1);

    let mut spi = SpiMaster::<SpiU8>::new(
        p.SPI,
        clocks.spi.into_enabled_clock(),
        pins.pa12.into_peripheral_function_a(io),
        pins.pa13.into_peripheral_function_a(io),
        pins.pa14.into_peripheral_function_a(io),
        PeripheralSelectMode::Variable,
        true,
        true,
        0,
    );
    for cs in 0..4 {
        spi.cs_setup(
            cs,
            ChipSelectSettings::new(
                hal::hal::spi::MODE_0,
                ChipSelectActive::ActiveOnConsecutiveTransfers,
                BitWidth::Width8Bit,
                1.MHz(),
                0,
                0,
            ),
        )
        .unwrap();
        spi.cs_select(cs).unwrap();
        let byte = 0xa0 + cs;
        nb::block!(spi.send(byte.into())).unwrap();
        assert_eq!(u8::from(nb::block!(spi.read()).unwrap()), byte);
    }
    stage(2);

    let rtc = Rtc::new(p.RTC);
    let first = rtc.now().unwrap();
    while rtc.now().unwrap().second == first.second {}
    stage(3);

    let mut pwm = Pwm::new(p.PWM, clocks.pwm.into_enabled_clock());
    let mut output = pwm
        .channels()
        .ch0
        .high(
            pins.pa23.into_peripheral_function_b(io),
            Config {
                clock: Clock::Master { prescaler: 0 },
                frequency: 1.kHz(),
                center_aligned: false,
                inverted: false,
            },
        )
        .unwrap();
    output.set_duty_cycle_percent(25).unwrap();
    output.enable();
    assert!(output.is_enabled());
    output.set_duty_cycle_percent(50).unwrap();
    stage(4);

    let _ = clocks.tc_0.into_enabled_clock();
    // TIOA0 rises at RC and falls at RA. The trigger stays internal to the MCU.
    unsafe {
        p.TC0.wave_eq_1_cmr0_wave_eq_1().write_with_zero(|w| {
            w.wave()
                .set_bit()
                .wavsel()
                .up_rc()
                .acpa()
                .clear()
                .acpc()
                .set()
        });
        p.TC0.ra0.write_with_zero(|w| w.bits(1500));
        p.TC0.rc0.write_with_zero(|w| w.bits(3000));
        p.TC0
            .ccr0
            .write_with_zero(|w| w.clken().set_bit().swtrg().set_bit());
    }
    let dac = Dacc::new(
        p.DACC,
        clocks.dacc.into_enabled_clock(),
        Some(pins.pb13.into_floating_input(io).into_extra_function(io)),
        None,
        Trigger::Tc0Channel0,
    )
    .unwrap();
    static WAVE: [u16; 8] = [0, 512, 1024, 2048, 4095, 2048, 1024, 512];
    let dma = match dac.start_dma(&WAVE) {
        Ok(dma) => dma,
        Err((err, _, _)) => panic!("{err:?}"),
    };
    let _ = dma.wait();
    stage(5);

    let mut ssc = Ssc::new(
        p.SSC,
        clocks.ssc.into_enabled_clock(),
        SscPins {
            clock: pins.pa16.into_peripheral_function_a(io),
            transmit: pins.pa17.into_peripheral_function_a(io),
            receive: pins.pa18.into_peripheral_function_a(io),
        },
        100.kHz(),
        16,
        true,
    )
    .unwrap();
    nb::block!(ssc.send(0xa596)).unwrap();
    assert_eq!(nb::block!(ssc.read()).unwrap(), 0xa596);
    stage(6);

    let mut crc = Crc::new(p.CRCCU, clocks.crccu.into_enabled_clock());
    let data = [0x5a; 513];
    // Compare the raw hardware remainder with the LSB-first IEEE polynomial.
    let mut expected = u32::MAX;
    for byte in data {
        expected ^= u32::from(byte);
        for _ in 0..8 {
            expected = (expected >> 1) ^ (0xedb8_8320 * (expected & 1));
        }
    }
    assert_eq!(
        crc.checksum(Polynomial::Ieee8023, &data).unwrap(),
        expected.reverse_bits()
    );
    stage(7);
    loop {
        cortex_m::asm::wfi();
    }
}
