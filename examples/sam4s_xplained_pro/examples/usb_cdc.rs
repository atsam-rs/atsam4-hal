#![no_std]
#![no_main]

use cortex_m_rt::entry;
use embedded_hal::digital::OutputPin;
use sam4s_xplained_pro_examples::{clocks, disable_watchdog, hal, BoardPins};
use usb_device::{bus::UsbBusAllocator, device::StringDescriptors, prelude::*};
use usbd_serial::{SerialPort, USB_CLASS_CDC};

#[entry]
fn main() -> ! {
    let p = hal::pac::Peripherals::take().unwrap();
    disable_watchdog(p.WDT);
    let mut clocks = clocks(p.PMC, &p.SUPC, &p.EFC0, &p.EFC1).peripheral_clocks;
    let ports = hal::gpio::Ports::new(
        (p.PIOA, clocks.pio_a.into_enabled_clock()),
        (p.PIOB, clocks.pio_b.into_enabled_clock()),
        (p.PIOC, clocks.pio_c.into_enabled_clock()),
    );
    let mut pins = BoardPins::new(ports, &p.MATRIX);
    let bus = UsbBusAllocator::new(hal::udp::UdpBus::new(
        p.UDP,
        clocks.udp,
        pins.usb_dm,
        pins.usb_dp,
    ));
    let mut serial = SerialPort::new(&bus);
    let mut device = UsbDeviceBuilder::new(&bus, UsbVidPid(0x1209, 0x0001))
        .strings(&[StringDescriptors::default().product("SAM4S Xplained Pro CDC echo")])
        .unwrap()
        .device_class(USB_CLASS_CDC)
        .build();

    let mut data = [0; 64];
    let (mut sent, mut received) = (0, 0);
    loop {
        device.poll(&mut [&mut serial]);
        let _ = pins
            .led0
            .set_state((device.state() != UsbDeviceState::Configured).into());
        if device.state() != UsbDeviceState::Configured {
            sent = 0;
            received = 0;
            continue;
        }
        if sent == received {
            received = serial.read(&mut data).unwrap_or(0);
            sent = 0;
        }
        if sent < received {
            if let Ok(written) = serial.write(&data[sent..received]) {
                sent += written;
            }
        }
    }
}
