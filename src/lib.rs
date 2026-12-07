//! HAL for the ATSAM4 series of microcontrollers
//!
//! This is an implementation of the [`embedded-hal`] traits for the ATSAM4 microcontrollers
//!
//! [`embedded-hal`]: https://github.com/japaric/embedded-hal
//!
//! # Usage
//!
//! Enable the Cargo feature for your device. The default is `atsam4e16e`.
//! Disable default features when selecting another device. Each device feature
//! enables its PAC's interrupt vectors and critical-section support.
//! See the [README] for device features, targets, and hardware validation.
//!
//! [README]: https://github.com/atsam-rs/atsam4-hal#supported-devices

//#![deny(missing_docs)]
#![no_std]

pub extern crate embedded_hal as hal;
pub extern crate embedded_hal_1 as hal_1;
pub use hal::digital::v2::*;

#[cfg(feature = "atsam4e16c")]
pub use atsam4e16c_pac as pac;
#[cfg(feature = "atsam4e16e")]
pub use atsam4e16e_pac as pac;
#[cfg(feature = "atsam4e8c")]
pub use atsam4e8c_pac as pac;
#[cfg(feature = "atsam4e8e")]
pub use atsam4e8e_pac as pac;

#[cfg(all(
    feature = "atsam4lc8c",
    any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s")
))]
compile_error!("Select only one device feature. Use --no-default-features with atsam4lc8c.");

#[cfg(all(
    feature = "atsam4lc8c",
    not(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))
))]
pub use atsam4lc8c_pac as pac;
#[cfg(all(
    feature = "atsam4lc8c",
    not(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))
))]
mod sam4l;
#[cfg(all(
    feature = "atsam4lc8c",
    not(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))
))]
pub use sam4l::{clock, gpio, serial};

#[cfg(feature = "atsam4n16b")]
pub use atsam4n16b_pac as pac;
#[cfg(feature = "atsam4n16c")]
pub use atsam4n16c_pac as pac;
#[cfg(feature = "atsam4n8a")]
pub use atsam4n8a_pac as pac;
#[cfg(feature = "atsam4n8b")]
pub use atsam4n8b_pac as pac;
#[cfg(feature = "atsam4n8c")]
pub use atsam4n8c_pac as pac;

#[cfg(feature = "atsam4s16b")]
pub use atsam4s16b_pac as pac;
#[cfg(feature = "atsam4s16c")]
pub use atsam4s16c_pac as pac;
#[cfg(feature = "atsam4s2a")]
pub use atsam4s2a_pac as pac;
#[cfg(feature = "atsam4s2b")]
pub use atsam4s2b_pac as pac;
#[cfg(feature = "atsam4s2c")]
pub use atsam4s2c_pac as pac;
#[cfg(feature = "atsam4s4a")]
pub use atsam4s4a_pac as pac;
#[cfg(feature = "atsam4s4b")]
pub use atsam4s4b_pac as pac;
#[cfg(feature = "atsam4s4c")]
pub use atsam4s4c_pac as pac;
#[cfg(feature = "atsam4s8b")]
pub use atsam4s8b_pac as pac;
#[cfg(feature = "atsam4s8c")]
pub use atsam4s8c_pac as pac;
#[cfg(feature = "atsam4sa16b")]
pub use atsam4sa16b_pac as pac;
#[cfg(feature = "atsam4sa16c")]
pub use atsam4sa16c_pac as pac;
#[cfg(feature = "atsam4sd16b")]
pub use atsam4sd16b_pac as pac;
#[cfg(feature = "atsam4sd16c")]
pub use atsam4sd16c_pac as pac;
#[cfg(feature = "atsam4sd32b")]
pub use atsam4sd32b_pac as pac;
#[cfg(feature = "atsam4sd32c")]
pub use atsam4sd32c_pac as pac;

#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
use core::mem;

#[cfg(feature = "atsam4s")]
pub mod acc;
#[cfg(feature = "atsam4e")]
pub mod aes;
// NOTE: In ASF atsam4s uses sam/drivers/adc/adc.c whereas atsam4n uses sam/drivers/adc/adc2.c
#[cfg(feature = "atsam4s")]
pub mod adc;
#[cfg(feature = "atsam4s")]
pub mod backup;
#[cfg(all(
    feature = "serial-async",
    any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s")
))]
pub mod buffered_serial;
#[cfg(any(feature = "atsam4sa", feature = "atsam4sd"))]
pub mod cache;
#[cfg(feature = "atsam4e")]
pub mod can;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod chipid;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod clock;
#[cfg(feature = "atsam4s")]
pub mod crccu;
#[cfg(all(feature = "atsam4s", not(feature = "atsam4s_a")))]
pub mod dacc;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod delay;
#[cfg(feature = "atsam4e")]
pub mod dmac;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod efc;
#[cfg(feature = "atsam4e")]
pub mod gmac;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod gpio;
#[cfg(all(feature = "atsam4s", not(feature = "atsam4s_a")))]
pub mod hsmci;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod pdc;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod prelude;
#[cfg(feature = "atsam4s")]
pub mod pwm;
#[cfg(feature = "atsam4s")]
pub mod reset;
#[cfg(feature = "atsam4s")]
pub mod rtc;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod rtt;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod serial;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod spi;
#[cfg(feature = "atsam4s")]
pub mod ssc;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod static_memory_controller;
#[cfg(feature = "atsam4s")]
pub mod supply;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod timer;
#[cfg(any(feature = "atsam4e", feature = "atsam4s"))]
pub mod twi;
#[cfg(all(feature = "usb", any(feature = "atsam4e", feature = "atsam4s")))]
pub mod udp;
#[cfg(feature = "atsam4s")]
pub mod usart;
#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
pub mod watchdog;

#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
mod sealed;

#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
/// Borrows a peripheral without checking if it has already been taken
/// # Safety
unsafe trait BorrowUnchecked {
    fn borrow_unchecked<T>(f: impl FnOnce(&mut Self) -> T) -> T;
}

#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
macro_rules! borrow_unchecked {
    ($($peripheral:ident),*) => {
        $(
            unsafe impl BorrowUnchecked for pac::$peripheral {
                fn borrow_unchecked<T>(f: impl FnOnce(&mut Self) -> T) -> T {
                    let mut p = unsafe { mem::transmute::<(), Self>(()) };
                    f(&mut p)
                }
            }
        )*
    }
}

#[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
borrow_unchecked!(TC0);

#[cfg(any(feature = "atsam4e_e", feature = "atsam4n_c", feature = "atsam4s_c"))]
borrow_unchecked!(TC1);

#[cfg(feature = "atsam4e_e")]
borrow_unchecked!(TC2);

#[cfg(all(feature = "usb", any(feature = "atsam4e", feature = "atsam4s")))]
borrow_unchecked!(PMC, UDP);
