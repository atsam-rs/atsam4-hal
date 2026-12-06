# Microchip/Atmel ATSAM4 HAL for Rust

This repository holds the Hardware Abstraction Layer Crate for the Microchip/Atmel `ATSAM4` microcontroller family.

[![Build Status](https://github.com/atsam4-rs/atsam4-hal/workflows/Rust/badge.svg)](https://github.com/atsam4-rs/atsam4-hal/actions)
[![Docs](https://docs.rs/atsam4-hal/badge.svg)](https://docs.rs/atsam4-hal/latest/)
[![Crates.io](https://img.shields.io/crates/v/atsam4-hal.svg)](https://crates.io/crates/atsam4-hal)
[![Crates.io](https://img.shields.io/crates/l/atsam4-hal.svg)](https://crates.io/crates/atsam4-hal)
[![Crates.io](https://img.shields.io/crates/d/atsam4-hal.svg)](https://crates.io/crates/atsam4-hal)

NOTE: This crate is still under active development.   Currently only the ATSAM4E, ATSAM4N and ATSAM4S are supported.

## SAM4S support

Select one chip feature and disable the default ATSAM4E feature for SAM4S
builds. Use the `thumbv7em-none-eabi` target. The ATSAM4SD32C board support
crate and board examples live in
[`sam_xplained/sam4s_xplained_pro`](https://github.com/atsam-rs/sam_xplained/tree/master/sam4s_xplained_pro).

| Peripheral | HAL support |
| --- | --- |
| [USART #23](https://github.com/atsam-rs/atsam4-hal/issues/23) | Asynchronous serial, configurable framing, fractional baud divisor and local loopback |
| [SPI #25](https://github.com/atsam-rs/atsam4-hal/issues/25) | Master and slave, four direct master selects, fixed and variable selection, decoded selects and existing master PDC support |
| [TWI #26](https://github.com/atsam-rs/atsam4-hal/issues/26) | 7-bit I²C master on both controllers. Hardware repeated START uses a write prefix of up to three bytes followed by a read |
| [PWM #27](https://github.com/atsam-rs/atsam4-hal/issues/27) | Four channels, high/low and complementary outputs, MCK prescaling, shared clocks A/B and buffered duty updates |
| [RTC #28](https://github.com/atsam-rs/atsam4-hal/issues/28) | 24-hour Gregorian date/time and configurable alarms |
| [HSMCI #31](https://github.com/atsam-rs/atsam4-hal/issues/31) | Native SD 2.0 memory cards with single-block reads and writes in 1-bit or 4-bit mode |
| [DACC #51](https://github.com/atsam-rs/atsam4-hal/issues/51) | 12-bit DAC, free-running or timer/PWM-triggered conversion, and tagged PDC transfers |
| Other SAM4S blocks | Analog comparator, backup registers, Backup mode wake sources, reset status, CRC, cache control on SAM4SA/SD, and clocked SSC master |

The SPI, TWI, digital I/O, delays, PWM and serial drivers expose applicable
embedded-hal 1.0 or embedded-hal-nb traits alongside the existing
embedded-hal 0.2 interfaces. The existing `usb` feature exposes the
usb-device 0.3 API.
ATSAM4S16B and ATSAM4S16C use the `atsam4s16b` and `atsam4s16c` features.

### Embassy USB device support

Enable `embassy-usb` or the `embassy` alias to use
`atsam4_hal::udp::embassy::Driver` with Embassy USB 0.6. The driver supports
full-speed control, bulk, and interrupt transfers. Both USB features can
be built together. One driver takes ownership of the UDP peripheral at
runtime.

Give the driver a mutable `State`, the UDP peripheral, the UDP clock, and
the system-function USB pins. Route the board's UDP interrupt to
`atsam4_hal::udp::embassy::on_interrupt()` before creating the driver.
Pass the driver to `embassy_usb::Builder::new`. The board provides the
executor and any time driver. See the [driver documentation](https://docs.rs/atsam4-hal/latest/atsam4_hal/udp/embassy/)
for the interrupt binding contract.

On the SAM4E Xplained Pro, use the `atsam4e16e` feature and the board's
12 MHz crystal to configure the 48 MHz UDP clock. Connect TARGET USB
to the host for USB device traffic. The DEBUG USB connector
provides the EDBG debugger and its virtual serial port.

To exercise the driver on the board, run an Embassy CDC ACM echo with a
64-byte bulk endpoint. Check that the host enumerates it and reads its
descriptors, echo binary data across multiple packets, then disconnect
and reconnect the TARGET USB cable and repeat the echo.

### Interrupt-driven TWI with PDC

Enable `twi-pdc` on SAM4E or SAM4S to convert a configured `Twi0` or `Twi1` with
`into_pdc_async`. Bind the matching interrupt to
`atsam4_hal::twi::pdc::on_twi0_interrupt()` or `on_twi1_interrupt()`.
The returned master implements `embedded_hal_async::i2c::I2c` and works
with Embassy or another async executor. The existing blocking interface
is also available.

Each controller uses a private 256-byte DMA buffer. Long writes can
span multiple DMA chunks in a single transaction. Reads through 258
bytes use DMA for their prefix, with the last two bytes handled by
software as required by SAM4S. Longer reads use byte interrupts.
The same transaction shapes as the blocking interface are supported.
Apply an executor timeout when a device may hold the bus indefinitely.

### Embassy time on SAM4E and SAM4S

Enable `embassy-time-rtt` to provide the global Embassy time driver.
Initialize the board's slow clock, bind the RTT interrupt to
`atsam4_hal::rtt::embassy_time::on_interrupt()`, and pass the RTT peripheral
to `atsam4_hal::rtt::embassy_time::init` before spawning timed tasks.

The driver reserves RTT and uses a 16-entry timer queue. A 32.768 kHz
slow clock gives a timebase of 8192 ticks per second. Use the external
slow-clock crystal where the board has one and accurate timing matters.
An application can use USB or TWI async support with a different time
driver by leaving this feature disabled.

### EEFC NOR flash storage

Pass a linker-reserved, memory-mapped flash range to the EEFC constructor.
The driver reports the capacity of that range and uses offsets relative to
its start. Reserve whole 4 KiB erase blocks. Writes take erased 8-byte units
and bytes are stored in memory order. Applications with a previously
persisted big-endian byte layout need to migrate that data.

Use `embassy_embedded_hal::adapter::BlockingAsync::new(efc)` to pass a reserved
range to code expecting async NOR flash. Programming and erasing still block
the executor until the controller completes the command. The command and
ready check run from SRAM with interrupts masked. If your application
enables the flash cache, follow the chip's cache maintenance requirements
after programming or erasing.

### Async SPI with PDC

Enable `spi-async` and configure an eight-bit `SpiMaster<SpiU8>` for fixed
peripheral select. Route the SPI IRQ to
`atsam4_hal::spi::asynchronous::on_spi_interrupt()` and convert the configured
master using `into_pdc_async()`. The driver implements
`embedded_hal_async::spi::SpiBus<u8>`, including in-place and unequal-length
transfers. Two private 256-byte buffers allow DMA to continue safely even
if a future is forgotten. Dropping a pending transfer stops DMA and drains
the transmitter. Disable mode-fault detection with
`set_mode_fault_detection(false)` before conversion if you drive NPCS0 as
GPIO chip select on a single-master bus. Use `flush().await` before
deasserting GPIO chip select.

### Buffered async serial

Enable `serial-async`. Configure a UART or SAM4S USART using its usual
constructor and route the peripheral IRQ to the matching handler in
`atsam4_hal::buffered_serial`. Convert the port with `into_buffered_async()`.

The driver implements `embedded_io_async::Read` and `Write`, with independent
128-byte RX and TX queues. Call `split()` to drive both directions
concurrently. A write queues data, while `flush().await` waits until the last
byte leaves the transmitter. Read operations report framing, parity and
overrun errors.

### Async ADC scans on SAM4S

Enable `adc-async` for interrupt-backed PDC acquisition. Initialize and
calibrate the ADC, configure the channel sequence, and bind the ADC IRQ
to `atsam4_hal::adc::asynchronous::on_interrupt()`. Convert the idle ADC
with `into_pdc_async()` and await `read_sequence()` with a buffer of one
sample per enabled channel. Channel tags remain available when enabled.
For timer-triggered acquisition, configure a waveform on TC0 channel 0,
1, or 2, and call `timer_stream()`. Each frame must hold whole channel
scans. Drain each frame before the second PDC buffer fills.

## Async GPIO on SAM4E and SAM4S

Enable `gpio-async` for the `embedded_hal_async::digital::Wait` trait on
typed and erased SAM4E and SAM4S inputs. This provides rising, falling, and either
edge waits as well as high and low level waits. It can be used for RMK's
interrupt-driven matrix scan.

Configure the PIO port and bind its interrupt to the matching
`atsam4_hal::gpio::asynchronous::on_pio*_interrupt()` handler. Then call
the associated `enable_pio*_interrupt()` before waiting on pins. Use
the dispatcher as the port's sole reader of PIO interrupt status while
async waits are active.

Advanced peripheral modes remain outside the current HAL, including
USART smart-card/IrDA, TWI slave, SDIO/MMC and HSMCI DMA, SSC framed audio,
PWM synchronization and fault inputs, Wait mode, and the PIO parallel capture
controller. The [SAM4S datasheet](https://ww1.microchip.com/downloads/en/DeviceDoc/Atmel-11100-32-bit%20Cortex-M4-Microcontroller-SAM4S_Datasheet.pdf)
has the register and pin mappings for those modes.

## License

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
