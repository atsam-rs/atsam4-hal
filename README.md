# Microchip/Atmel ATSAM4 HAL for Rust

Rust hardware abstraction layer for Microchip/Atmel ATSAM4 microcontrollers. See the [changelog](CHANGELOG.md) for release notes and EEFC migration details.

Version 0.6.0 uses the Rust 2024 edition and requires Rust 1.88 or later.

[![Build Status](https://github.com/atsam-rs/atsam4-hal/workflows/Rust/badge.svg)](https://github.com/atsam-rs/atsam4-hal/actions)
[![Docs](https://docs.rs/atsam4-hal/badge.svg)](https://docs.rs/atsam4-hal/latest/)
[![Crates.io](https://img.shields.io/crates/v/atsam4-hal.svg)](https://crates.io/crates/atsam4-hal)
[![Crates.io](https://img.shields.io/crates/l/atsam4-hal.svg)](https://crates.io/crates/atsam4-hal)
[![Crates.io](https://img.shields.io/crates/d/atsam4-hal.svg)](https://crates.io/crates/atsam4-hal)

## Supported devices

Select exactly one device feature. The default is `atsam4e16e`. Use
`--no-default-features` when choosing another device.

| Family | Package | Cargo device features | Rust target | Recorded hardware runs |
| --- | --- | --- | --- | --- |
| SAM4E | 100-pin | `atsam4e8c`, `atsam4e16c` | `thumbv7em-none-eabihf` | None listed |
| SAM4E | 144-pin | `atsam4e8e`, `atsam4e16e` | `thumbv7em-none-eabihf` | ATSAM4E16E on SAM4E Xplained Pro |
| SAM4L (draft) | 100-pin | `atsam4lc8c` | `thumbv7em-none-eabi` | Untested on hardware |
| SAM4N | 48-pin | `atsam4n8a` | `thumbv7em-none-eabi` | None listed |
| SAM4N | 64-pin | `atsam4n8b`, `atsam4n16b` | `thumbv7em-none-eabi` | None listed |
| SAM4N | 100-pin | `atsam4n8c`, `atsam4n16c` | `thumbv7em-none-eabi` | None listed |
| SAM4S | 48-pin | `atsam4s2a`, `atsam4s4a` | `thumbv7em-none-eabi` | None listed |
| SAM4S | 64-pin | `atsam4s2b`, `atsam4s4b`, `atsam4s8b`, `atsam4s16b`, `atsam4sa16b`, `atsam4sd16b`, `atsam4sd32b` | `thumbv7em-none-eabi` | ATSAM4S8B on Kira |
| SAM4S | 100-pin | `atsam4s2c`, `atsam4s4c`, `atsam4s8c`, `atsam4s16c`, `atsam4sa16c`, `atsam4sd16c`, `atsam4sd32c` | `thumbv7em-none-eabi` | ATSAM4SD32C on SAM4S Xplained Pro |

[Build CI](.github/workflows/rust.yml) checks the 25 SAM4E, SAM4N, and SAM4S
device features with and without `usb`, and cross-builds the draft
`atsam4lc8c` feature separately. The [host test workflow](.github/workflows/host-tests.yml)
runs unit tests with `atsam4s8b`, `atsam4sd32c`, `atsam4e16c`, and `atsam4e16e`.
The hardware column names the MCUs used in the recorded board runs.

## Draft SAM4L support

The main crate’s `atsam4lc8c` feature targets the 100-pin ATSAM4LC8C on
the SAM4L8 Xplained Pro. **Untested on hardware.** It starts a 12 MHz
crystal from reset, drives PC07 as a digital output, and provides polled
USART1 on PC26/PC27. Other SAM4LC and SAM4LS devices and additional
peripherals remain unimplemented.

Select the device in your application’s `Cargo.toml`.

```toml
atsam4-hal = { version = "0.5", default-features = false, features = ["atsam4lc8c"] }
```

To check the HAL from a source checkout, run the following.

```sh
rustup target add thumbv7em-none-eabi
cargo check --target thumbv7em-none-eabi --no-default-features --features atsam4lc8c
```

The [SAM4L8 Xplained Pro bring-up example](https://github.com/atsam-rs/sam_xplained/tree/17fcb27320f2945ef0880807a09de15f746d6e1b/sam4l8_xplained_pro)
builds against the integrated HAL and documents how to flash and check
the LED and serial echo.

## HAL driver support

SAM4E, SAM4N, and SAM4S have drivers for clocks, CHIPID, GPIO, delay, watchdog,
EEFC flash, basic RTT, UART0/1, and Timer Counter. TC0 is available across the
matrix. TC1 is exposed on 100-pin SAM4S and SAM4N and 144-pin SAM4E. TC2 is
exposed on 144-pin SAM4E. The drivers provide applicable embedded-hal 1.0 or
embedded-hal-nb traits alongside existing embedded-hal 0.2 interfaces.

A dash indicates that the HAL does not expose the listed driver or mode for
that family. The PAC and the device datasheet provide the register and pin
availability for each part.

| Peripheral or mode | SAM4E | SAM4N | SAM4S |
| --- | --- | --- | --- |
| Buffered async UART (`serial-async`) | UART0/1 | UART0/1 | UART0/1 |
| USART serial and loopback, optional buffered async (`serial-async`) | — | — | USART0, plus USART1 on 64- and 100-pin parts |
| SPI master and PDC (`spi-async` for async PDC) | Yes | Yes | Yes |
| SPI slave | — | — | Yes |
| 7-bit TWI/I²C controller and interrupt-driven target, optional controller PDC (`twi-pdc`) | TWI0/1 | — | TWI0/1 |
| Full-speed USB device (`usb`, `embassy-usb`) | Yes | — | Yes |
| Async GPIO input waits (`gpio-async`) | Yes | — | Yes |
| Embassy time over RTT (`embassy-time-rtt`) | Yes | — | Yes |
| ADC sequences and timer-triggered async PDC streaming (`adc-async`) | — | — | Yes |
| DACC with timer/PWM trigger and PDC transmit | — | — | 64- and 100-pin parts |
| Native SD via HSMCI, including async multi-block PDC | — | — | 64- and 100-pin parts |
| PWM with synchronized PDC updates and fault inputs | — | — | Yes |
| Timer capture and quadrature decoding | — | — | TC0 and, on 100-pin parts, TC1 |
| RTC calendar and alarms | — | — | Yes |
| Clocked SSC master, analog comparator and CRC | — | — | Yes |
| Reset status, backup registers, Backup and Wait modes | — | — | Yes |
| CMCC cache control | — | — | SAM4SA and SAM4SD only |
| Static memory controller | 144-pin parts | — | 100-pin parts |
| AES acceleration | Yes | — | — |
| Classic CAN | CAN0, plus CAN1 on 144-pin parts | — | — |
| GMAC Ethernet (MII and MDIO) | Yes | — | — |
| DMAC blocking memory copies and peripheral handshakes | Yes | — | — |

Examples of peripherals present in the PAC that still need HAL drivers
include AFEC, DACC, HSMCI, PWM, RTC, and USART on SAM4E, and ADC, DACC,
PWM, RTC, TWI, and USART on SAM4N.

Additional modes outside the current HAL include USART flow control,
RS-485, ISO 7816, IrDA and SPI mode, TWI 10-bit addressing, SDIO and MMC
over HSMCI, SSC framed audio, PIO parallel capture, SPI integration with
the SAM4E DMAC, and async or chained SAM4E DMAC transfers. See the
[SAM4S datasheet](https://ww1.microchip.com/downloads/en/DeviceDoc/Atmel-11100-32-bit%20Cortex-M4-Microcontroller-SAM4S_Datasheet.pdf)
for that family’s peripheral and pin mappings.

## Hardware validation

These are recorded runs for specific boards and modes. Open validation
items describe cases beyond those runs.

| Board | Recorded results | Validation still pending |
| --- | --- | --- |
| SAM4S Xplained Pro — USB and serial buses | USB CDC, Embassy USB control/bulk/interrupt and reset recovery, SPI master loopback and async PDC transfers with OLED1, UART0 and USART1 async loopback, SSC loopback. Both TWI controllers passed reads, writes, and repeated START as controller and target at 25 kHz. [#65](https://github.com/atsam-rs/atsam4-hal/pull/65), [#67](https://github.com/atsam-rs/atsam4-hal/pull/67), [#76](https://github.com/atsam-rs/atsam4-hal/pull/76), [#77](https://github.com/atsam-rs/atsam4-hal/pull/77), [#83](https://github.com/atsam-rs/atsam4-hal/pull/83) | External SPI slave and decoded selects, plus USART TX/RX beyond the IO1 USART1 loopback. |
| SAM4S Xplained Pro — analog, timing and power | ADC PDC sequencing, streaming and overrun recovery, DAC0 timer-triggered PDC completion, CRC, RTC ticking, RTT-backed Embassy time, GPIO waits, TC capture and quadrature, PWM synchronized output and fault/underrun recovery, and Wait mode wake via RTC and RTT. [#65](https://github.com/atsam-rs/atsam4-hal/pull/65), [#69](https://github.com/atsam-rs/atsam4-hal/pull/69), [#70](https://github.com/atsam-rs/atsam4-hal/pull/70), [#78](https://github.com/atsam-rs/atsam4-hal/pull/78), [#79](https://github.com/atsam-rs/atsam4-hal/pull/79), [#80](https://github.com/atsam-rs/atsam4-hal/pull/80), [#82](https://github.com/atsam-rs/atsam4-hal/pull/82) | DAC analog waveform and DAC1, RTC calendar write/readback and alarm IRQ in active mode, forced TC capture overrun and quadrature wrap, and Wait mode with external wake pins, USB suspend/resume, and a flash-resident application. |
| SAM4S Xplained Pro — storage | EEFC dual-bank scratch erase/write/read with restoration, Rust-only unique ID and signature reads, native SD and 4-bit async PDC single- and multi-block read/write and cancellation. [#65](https://github.com/atsam-rs/atsam4-hal/pull/65), [#75](https://github.com/atsam-rs/atsam4-hal/pull/75), [#81](https://github.com/atsam-rs/atsam4-hal/pull/81), [#90](https://github.com/atsam-rs/atsam4-hal/pull/90) | SD in 1-bit mode and EEFC special reads with swapped banks. |
| SAM4S Xplained Pro — EXT1 | IO1 temperature and EEPROM reads, light-sensor ADC, PWM filter, USART1 external loopback, and SPI microSD block 0. OLED1 display, buttons, and LEDs. [Board examples and test results](https://github.com/atsam-rs/sam_xplained/pull/3) | IO1 temperature alarm triggering. |
| Kira | TWI0 PDC wrote a 193-byte frame and read back LED controller registers. [#68](https://github.com/atsam-rs/atsam4-hal/pull/68) | Successful TWI1 transfer. |
| SAM4E Xplained Pro — Embassy | RTT time and GPIO waits, TWI0/1 NACK and timeout recovery, and 48 MHz USB clock configuration, including repeated initialization starting on PLLA. [#71](https://github.com/atsam-rs/atsam4-hal/pull/71), [#72](https://github.com/atsam-rs/atsam4-hal/pull/72), [#73](https://github.com/atsam-rs/atsam4-hal/pull/73), [#74](https://github.com/atsam-rs/atsam4-hal/pull/74), [#88](https://github.com/atsam-rs/atsam4-hal/pull/88) | TWI transfers with a responding peer and target mode. USB host enumeration, echo and reconnect. |
| SAM4E Xplained Pro — SAM4E peripherals | AES known-answer vectors, CAN1 frame queueing, Rust-only EEFC unique ID and signature reads, DMAC SRAM and peripheral transfers plus bus-error recovery, and GMAC 100 Mbps full-duplex MII loopback and UDP echo through a switch. [#84](https://github.com/atsam-rs/atsam4-hal/pull/84), [#85](https://github.com/atsam-rs/atsam4-hal/pull/85), [#86](https://github.com/atsam-rs/atsam4-hal/pull/86), [#87](https://github.com/atsam-rs/atsam4-hal/pull/87), [#90](https://github.com/atsam-rs/atsam4-hal/pull/90) | CAN0 and CAN1 peer ACK, transmit and receive with standard, extended and remote frames. |

Board support crates and examples are available in
[`sam_xplained`](https://github.com/atsam-rs/sam_xplained).

## Driver setup

### Embassy USB device support

Enable `embassy-usb` or the `embassy` alias to use
`atsam4_hal::udp::embassy::Driver` with Embassy USB 0.6. The driver supports
full-speed control, bulk, and interrupt transfers. The `usb` feature
also exposes the usb-device 0.3 API. Both USB stacks can be built together. One driver
takes ownership of the UDP peripheral at runtime.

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

The IN and OUT endpoint handles expose `is_enabled`, `is_stalled`, and
`set_stalled` for USB stack adapters that need to inspect or change the
hardware's endpoint state. Both the bus and the endpoint handles use the
same FIFO and data-toggle handling when clearing a halt.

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
The same transaction shapes as the blocking interface are supported. The
hardware repeated START takes a write prefix of up to three bytes followed
by a read. Apply an executor timeout when a device may hold the bus
indefinitely. The interrupt-driven target driver is available through
`into_target()` and uses the separate handlers in `atsam4_hal::twi::target`.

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
after programming or erasing. Unique ID and user signature reads also run
from SRAM with interrupts masked. Disable CMCC, if enabled, before a
special read so the flash window is read from the controller.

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

### Async GPIO on SAM4E and SAM4S

Enable `gpio-async` for the `embedded_hal_async::digital::Wait` trait on
typed and erased SAM4E and SAM4S inputs. This provides rising, falling, and either
edge waits as well as high and low level waits. It can be used for RMK's
interrupt-driven matrix scan.

Configure the PIO port and bind its interrupt to the matching
`atsam4_hal::gpio::asynchronous::on_pio*_interrupt()` handler. Then call
the associated `enable_pio*_interrupt()` before waiting on pins. Use
the dispatcher as the port's sole reader of PIO interrupt status while
async waits are active.

## License

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE_MIT](LICENSE_MIT) or http://opensource.org/licenses/MIT)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
