# SAM4S Xplained Pro examples

These examples use the ATSAM4SD32C, the board's 12 MHz crystal, and the PC23 LED
mapping from [sam_xplained](https://github.com/atsam-rs/sam_xplained/tree/master/sam4s_xplained_pro).
The example package depends on the HAL in this checkout.

| Example | Board connections and expected result |
| --- | --- |
| `usb_cdc` | Connect the target USB port. Open the CDC serial port in raw mode. The firmware echoes each received byte, and the yellow LED lights once the host configures the device. The VID/PID is for local testing. |
| `peripherals` | Read `PERIPHERAL_STAGE` in the debugger. Stages 1–7 cover USART loopback, all four SPI master selections in variable mode with local loopback, RTC ticking, PWM, timer-triggered DAC DMA, SSC loopback, and CRC. PWMH0 is on EXT1 pin 7. DAC0 is on SPARE pin 10. Stage 7 means every check passed. |
| `twi_register` | Connect an I²C target with pull-ups to EXT1/EXT2 pins 11 (SDA) and 12 (SCL). Set the address and register in the example. `TWI_STAGE` is 1 on success, with the byte in `TWI_DATA`, or 2 on error. |
| `spi_slave` | Attach a mode-0 master to EXT1 pins 15 (NPCS0), 16 (MOSI), 17 (MISO), and 18 (SCK). The slave replies with `0xa5` to the first byte and echoes the previous byte on subsequent transfers. Allow time between bytes for firmware to queue each reply. |
| `sd_card` | Insert an SD 2.0 card in the board's SD slot. The example reads block 0 into `SD_BLOCK` without writing to the card. `SD_STAGE` is 2 on success, 3 if initialization fails, and 4 if the read fails. |

The board connections are documented in the [Microchip SAM4S Xplained Pro user guide](https://ww1.microchip.com/downloads/en/DeviceDoc/Atmel-42075-SAM4S-Xplained-Pro_User-Guide.pdf).

## Build and run

From this directory, install the target with `rustup target add thumbv7em-none-eabi`
and build with `cargo build --release --examples`. The resulting ELFs are linked
for flash at `0x00400000`.

To preserve an existing flash image, build with
`cargo build --release --examples --features ram`. Convert the chosen ELF to
a flat binary with `arm-none-eabi-objcopy -O binary`. In J-Link Commander,
select `ATSAM4SD32C` and SWD. Reset and halt the core, then load the binary
with `loadbin <path>, 0x20000000`. Read the first two little-endian words
of the binary. Use `wreg MSP, <word-0>` and `setpc <word-1>`, then `go`.
The runtime initializes the vector table at its SRAM address.
