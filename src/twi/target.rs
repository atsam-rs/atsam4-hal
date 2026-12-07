//! Interrupt-driven I²C target mode for SAM4E and SAM4S TWI.

use core::{
    cell::RefCell,
    future::poll_fn,
    task::{Poll, Waker},
};
use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};

use super::{Error, Twi, NACK, RXRDY, TXRDY};
use crate::pac::{Interrupt, TWI0, TWI1};

const SVREAD: u32 = 1 << 3;
const SVACC: u32 = 1 << 4;
const EOSACC: u32 = 1 << 11;
const EVENTS: u32 = SVACC | RXRDY | TXRDY | EOSACC | NACK;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    AddressedWrite,
    AddressedRead,
    Received(u8),
    Transmit,
    End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Access {
    Idle,
    Receiving,
    Transmitting,
}

impl Access {
    fn pending(self, status: u32) -> Decision {
        match self {
            Self::Idle if status & SVACC != 0 => {
                if status & SVREAD != 0 {
                    Decision::Start(Self::Transmitting)
                } else {
                    Decision::Start(Self::Receiving)
                }
            }
            // The last RX byte can be pending together with the STOP flag.
            Self::Receiving if status & RXRDY != 0 => Decision::Receive,
            Self::Receiving | Self::Transmitting if status & EOSACC != 0 => Decision::End,
            // The controller can NACK while SVACC remains set. Do not feed
            // THR again or recognize a new address until STOP/repeated START.
            Self::Transmitting if status & NACK != 0 => Decision::Wait(EOSACC),
            Self::Transmitting if status & (SVACC | TXRDY) == (SVACC | TXRDY) => Decision::Send,
            Self::Idle => Decision::Wait(SVACC),
            Self::Receiving => Decision::Wait(RXRDY | EOSACC),
            Self::Transmitting => Decision::Wait(TXRDY | EOSACC | NACK),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Decision {
    Start(Access),
    Receive,
    Send,
    End,
    Wait(u32),
}

struct Port {
    irq: Interrupt,
    status: fn() -> u32,
    read: fn() -> u8,
    write: fn(u8),
    enable: fn(u32),
    disable: fn(u32),
    release: fn(),
    waker: Mutex<RefCell<Option<Waker>>>,
}

impl Port {
    fn wake(&self) {
        (self.disable)(EVENTS);
        let waker = free(|cs| self.waker.borrow(cs).borrow_mut().take());
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

macro_rules! target {
    ($device:ident, $port:ident, $handler:ident) => {
        static $port: Port = Port {
            irq: Interrupt::$device,
            status: || unsafe { (*$device::ptr()).sr.read().bits() },
            read: || unsafe { (*$device::ptr()).rhr.read().bits() as u8 },
            write: |byte| unsafe {
                (*$device::ptr())
                    .thr
                    .write_with_zero(|w| w.bits(u32::from(byte)))
            },
            enable: |mask| unsafe { (*$device::ptr()).ier.write_with_zero(|w| w.bits(mask)) },
            disable: |mask| unsafe { (*$device::ptr()).idr.write_with_zero(|w| w.bits(mask)) },
            release: || unsafe {
                (*$device::ptr())
                    .cr
                    .write_with_zero(|w| w.svdis().set_bit())
            },
            waker: Mutex::new(RefCell::new(None)),
        };

        /// Route the corresponding TWI interrupt here while in target mode.
        pub fn $handler() {
            $port.wake();
        }

        impl<P> Twi<$device, P> {
            /// Switch the configured bus to 7-bit target mode.
            ///
            /// # Safety
            ///
            /// Bind the matching interrupt to this module's handler while
            /// the returned target is in use. Call this only while the bus is
            /// idle. The target can stretch the clock while waiting for service.
            pub unsafe fn into_target(self, address: u8) -> Result<Target<Self>, (Self, Error)> {
                if !(0x08..=0x77).contains(&address) {
                    return Err((self, Error::InvalidAddress));
                }
                unsafe {
                    self.peripheral.idr.write_with_zero(|w| w.bits(u32::MAX));
                    self.peripheral
                        .cr
                        .write_with_zero(|w| w.msdis().set_bit().svdis().set_bit());
                    self.peripheral
                        .smr
                        .write_with_zero(|w| w.sadr().bits(address));
                    self.peripheral.cr.write_with_zero(|w| w.sven().set_bit());
                }
                NVIC::unpend($port.irq);
                unsafe { NVIC::unmask($port.irq) };
                Ok(Target {
                    twi: self,
                    port: ActivePort(&$port),
                    access: Access::Idle,
                    ended: false,
                    nacked: false,
                })
            }
        }

        impl<P> Target<Twi<$device, P>> {
            /// Return to controller mode. Call while the bus is idle.
            pub fn into_controller(self) -> Twi<$device, P> {
                drop(self.port);
                unsafe {
                    self.twi
                        .peripheral
                        .cr
                        .write_with_zero(|w| w.msen().set_bit())
                };
                self.twi
            }
        }
    };
}

target!(TWI0, BUS0, on_twi0_interrupt);
target!(TWI1, BUS1, on_twi1_interrupt);

struct ActivePort(&'static Port);

impl Drop for ActivePort {
    fn drop(&mut self) {
        NVIC::mask(self.0.irq);
        (self.0.disable)(EVENTS);
        (self.0.release)();
        free(|cs| self.0.waker.borrow(cs).borrow_mut().take());
        NVIC::unpend(self.0.irq);
    }
}

/// Owns a configured target bus. Run its handler promptly to limit clock stretching.
pub struct Target<T> {
    twi: T,
    port: ActivePort,
    access: Access,
    ended: bool,
    nacked: bool,
}

impl<T> Target<T> {
    /// Wait for and service one target event. The callback's return value is
    /// sent when the controller requests a byte and ignored for other events.
    /// STOP and repeated START end the target access.
    pub async fn service(&mut self, callback: impl FnOnce(Event) -> u8) -> Event {
        let port = self.port.0;
        let event = poll_fn(|cx| {
            free(|cs| {
                (port.disable)(EVENTS);
                let mut status = (port.status)();
                // EOSACC and NACK both clear on read. Preserve EOSACC
                // while delivering the final RX byte and NACK until EOSACC.
                self.ended |= self.access != Access::Idle && status & EOSACC != 0;
                self.nacked |= self.access == Access::Transmitting && status & NACK != 0;
                if self.nacked {
                    status |= NACK;
                }
                if self.ended {
                    status |= EOSACC;
                }
                Poll::Ready(match self.access.pending(status) {
                    Decision::Start(access) => {
                        self.access = access;
                        if access == Access::Receiving {
                            Event::AddressedWrite
                        } else {
                            Event::AddressedRead
                        }
                    }
                    Decision::Receive => Event::Received((port.read)()),
                    Decision::Send => Event::Transmit,
                    Decision::End => {
                        self.access = Access::Idle;
                        self.ended = false;
                        self.nacked = false;
                        Event::End
                    }
                    Decision::Wait(mask) => {
                        let mut slot = port.waker.borrow(cs).borrow_mut();
                        if slot
                            .as_ref()
                            .is_none_or(|existing| !existing.will_wake(cx.waker()))
                        {
                            *slot = Some(cx.waker().clone());
                        }
                        (port.enable)(mask);
                        return Poll::Pending;
                    }
                })
            })
        })
        .await;
        let byte = callback(event);
        if event == Event::Transmit {
            (port.write)(byte);
        }
        event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_address_before_servicing_data() {
        assert_eq!(Access::Idle.pending(TXRDY), Decision::Wait(SVACC));
        assert_eq!(
            Access::Idle.pending(SVACC),
            Decision::Start(Access::Receiving)
        );
        assert_eq!(
            Access::Idle.pending(SVACC | SVREAD | TXRDY),
            Decision::Start(Access::Transmitting)
        );
    }

    #[test]
    fn handles_last_write_byte_before_end_and_stops_after_nack() {
        assert_eq!(Access::Receiving.pending(EOSACC | RXRDY), Decision::Receive);
        assert_eq!(Access::Receiving.pending(EOSACC), Decision::End);
        assert_eq!(Access::Transmitting.pending(SVACC | TXRDY), Decision::Send);
        assert_eq!(
            Access::Transmitting.pending(NACK | SVACC | TXRDY),
            Decision::Wait(EOSACC)
        );
        assert_eq!(
            Access::Transmitting.pending(NACK | EOSACC | TXRDY),
            Decision::End
        );
    }
}
