//! Interrupt-driven buffered serial for UART0/1 and SAM4S USART0/1.
//!
//! Each port has a 128-byte RX queue and a 128-byte TX queue. Bind the matching
//! interrupt handler and convert your configured UART or USART. Use separate
//! borrowed halves to read and write concurrently.

use core::{
    cell::RefCell,
    future::poll_fn,
    task::{Poll, Waker},
};

use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};

use crate::pac::Interrupt;

const CAPACITY: usize = 128;
const RXRDY: u32 = 1;
const TXRDY: u32 = 1 << 1;
const OVRE: u32 = 1 << 5;
const FRAME: u32 = 1 << 6;
const PARE: u32 = 1 << 7;
const TXEMPTY: u32 = 1 << 9;
const RSTSTA: u32 = 1 << 8;
const RX_ERRORS: u32 = OVRE | FRAME | PARE;
const RX_INTERRUPTS: u32 = RXRDY | RX_ERRORS;

/// An error reported while receiving serial data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// A byte was lost because the hardware or software receive queue was full.
    Overrun,
    /// The incoming byte failed its stop-bit check.
    Framing,
    /// The incoming byte failed its parity check.
    Parity,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Overrun => "serial receive overrun",
            Self::Framing => "serial framing error",
            Self::Parity => "serial parity error",
        })
    }
}

impl core::error::Error for Error {}

impl embedded_io_async::Error for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Overrun => ErrorKind::Other,
            Self::Framing | Self::Parity => ErrorKind::InvalidData,
        }
    }
}

struct Queue {
    bytes: [u8; CAPACITY],
    head: usize,
    len: usize,
}

impl Queue {
    const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, byte: u8) -> bool {
        if self.len == CAPACITY {
            return false;
        }
        self.bytes[(self.head + self.len) % CAPACITY] = byte;
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            return None;
        }
        let byte = self.bytes[self.head];
        self.head = (self.head + 1) % CAPACITY;
        self.len -= 1;
        Some(byte)
    }
}

struct State {
    rx: Queue,
    tx: Queue,
    error: Option<Error>,
    rx_waker: Option<Waker>,
    tx_waker: Option<Waker>,
}

impl State {
    const fn new() -> Self {
        Self {
            rx: Queue::new(),
            tx: Queue::new(),
            error: None,
            rx_waker: None,
            tx_waker: None,
        }
    }

    fn receive(&mut self, status: u32, byte: Option<u8>) {
        let error = if status & OVRE != 0 {
            Some(Error::Overrun)
        } else if status & FRAME != 0 {
            Some(Error::Framing)
        } else if status & PARE != 0 {
            Some(Error::Parity)
        } else {
            None
        };
        if let Some(error) = error {
            self.error.get_or_insert(error);
        }
        // A hardware overrun loses a preceding byte. The current byte can
        // still be read if its framing and parity are valid.
        if status & (FRAME | PARE) == 0 {
            if let Some(byte) = byte {
                if !self.rx.push(byte) {
                    self.error.get_or_insert(Error::Overrun);
                }
            }
        }
    }
}

struct Port {
    irq: Interrupt,
    state: Mutex<RefCell<State>>,
    status: fn() -> u32,
    enabled: fn() -> u32,
    enable: fn(u32),
    disable: fn(u32),
    reset_status: fn(),
    take_byte: fn() -> u8,
    send_byte: fn(u8),
}

impl Port {
    fn interrupt(&self) {
        let (rx, tx) = free(|cs| {
            let status = (self.status)() & (self.enabled)();
            let mut state = self.state.borrow(cs).borrow_mut();
            let mut rx = None;
            let mut tx = None;
            if status & RX_INTERRUPTS != 0 {
                let byte = (status & RXRDY != 0).then(|| (self.take_byte)());
                if status & RX_ERRORS != 0 {
                    (self.reset_status)();
                }
                state.receive(status, byte);
                rx = state.rx_waker.take();
            }
            if status & TXRDY != 0 {
                if let Some(byte) = state.tx.pop() {
                    (self.send_byte)(byte);
                }
                if state.tx.len == 0 {
                    (self.disable)(TXRDY);
                }
                tx = state.tx_waker.take();
            }
            if status & TXEMPTY != 0 {
                (self.disable)(TXEMPTY);
                tx = tx.or_else(|| state.tx_waker.take());
            }
            (rx, tx)
        });
        for waker in [rx, tx].into_iter().flatten() {
            waker.wake();
        }
    }
}

macro_rules! configure_port {
    ($serial:path, $device:ident, $handler:ident, $status:ident $($access:tt)?) => {
        static $device: Port = Port {
            irq: Interrupt::$device,
            state: Mutex::new(RefCell::new(State::new())),
            status: || unsafe { (*crate::pac::$device::ptr()).$status$($access)?.read().bits() },
            enabled: || unsafe { (*crate::pac::$device::ptr()).imr$($access)?.read().bits() },
            enable: |mask| unsafe {
                (*crate::pac::$device::ptr()).ier$($access)?.write_with_zero(|w| w.bits(mask))
            },
            disable: |mask| unsafe {
                (*crate::pac::$device::ptr()).idr$($access)?.write_with_zero(|w| w.bits(mask))
            },
            reset_status: || unsafe {
                (*crate::pac::$device::ptr()).cr$($access)?.write_with_zero(|w| w.bits(RSTSTA))
            },
            take_byte: || unsafe { (*crate::pac::$device::ptr()).rhr.read().bits() as u8 },
            send_byte: |byte| unsafe {
                (*crate::pac::$device::ptr()).thr.write_with_zero(|w| w.bits(u32::from(byte)))
            },
        };

        /// Dispatch the peripheral interrupt while using buffered serial.
        pub fn $handler() {
            $device.interrupt();
        }

        impl $serial {
            /// Enable interrupt-driven buffering with the current serial configuration.
            ///
            /// # Safety
            ///
            /// Bind the corresponding interrupt to the handler in this module
            /// before conversion and leave the binding in place until the
            /// buffered driver is dropped or returned to blocking mode.
            pub unsafe fn into_buffered_async(self) -> BufferedSerial<Self> {
                unsafe { BufferedSerial::new(self, &$device) }
            }
        }
    };
}

configure_port!(crate::serial::Uart0, UART0, on_uart0_interrupt, sr);
configure_port!(crate::serial::Uart1, UART1, on_uart1_interrupt, sr);
#[cfg(feature = "atsam4s")]
configure_port!(crate::usart::Usart0, USART0, on_usart0_interrupt, csr());
#[cfg(all(feature = "atsam4s", not(feature = "atsam4s_a")))]
configure_port!(crate::usart::Usart1, USART1, on_usart1_interrupt, csr());

struct ActivePort(&'static Port);

impl Drop for ActivePort {
    fn drop(&mut self) {
        let port = self.0;
        NVIC::mask(port.irq);
        (port.disable)(u32::MAX);
        NVIC::unpend(port.irq);
        let old = free(|cs| port.state.borrow(cs).replace(State::new()));
        drop(old);
    }
}

/// An interrupt-driven UART or USART which owns its blocking driver.
///
/// Individual read and write operations are cancel-safe. Finish transmitting
/// with `flush` before dropping this driver if all queued TX bytes must be sent.
pub struct BufferedSerial<T> {
    serial: T,
    active: ActivePort,
}

impl<T> BufferedSerial<T> {
    unsafe fn new(serial: T, port: &'static Port) -> Self {
        (port.disable)(u32::MAX);
        (port.enable)(RX_INTERRUPTS);
        NVIC::unpend(port.irq);
        unsafe { NVIC::unmask(port.irq) };
        Self {
            serial,
            active: ActivePort(port),
        }
    }

    /// Borrow the two directions independently for simultaneous RX and TX.
    pub fn split(&mut self) -> (Receiver<'_>, Transmitter<'_>) {
        (Receiver(self.active.0), Transmitter(self.active.0))
    }

    /// Flush the transmitter and return the configured blocking port.
    ///
    /// Any unread bytes still queued in software are discarded.
    pub async fn into_blocking(mut self) -> T {
        // The driver has no transmit errors.
        let _ = self.flush().await;
        drop(self.active);
        self.serial
    }
}

/// Receive half of a buffered serial port.
pub struct Receiver<'a>(&'a Port);

/// Transmit half of a buffered serial port.
pub struct Transmitter<'a>(&'a Port);

impl<T> ErrorType for BufferedSerial<T> {
    type Error = Error;
}

impl<T> Read for BufferedSerial<T> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        Receiver(self.active.0).read(buf).await
    }
}

impl<T> Write for BufferedSerial<T> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Error> {
        Transmitter(self.active.0).write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Error> {
        Transmitter(self.active.0).flush().await
    }
}

impl ErrorType for Receiver<'_> {
    type Error = Error;
}

impl ErrorType for Transmitter<'_> {
    type Error = Error;
}

fn register(slot: &mut Option<Waker>, waker: &Waker) {
    if slot
        .as_ref()
        .is_none_or(|existing| !existing.will_wake(waker))
    {
        *slot = Some(waker.clone());
    }
}

impl Read for Receiver<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        poll_fn(|cx| {
            free(|cs| {
                let mut state = self.0.state.borrow(cs).borrow_mut();
                if let Some(error) = state.error.take() {
                    return Poll::Ready(Err(error));
                }
                let count = buf.len().min(state.rx.len);
                if count == 0 {
                    register(&mut state.rx_waker, cx.waker());
                    return Poll::Pending;
                }
                for byte in &mut buf[..count] {
                    *byte = state.rx.pop().unwrap();
                }
                Poll::Ready(Ok(count))
            })
        })
        .await
    }
}

impl Write for Transmitter<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        poll_fn(|cx| {
            free(|cs| {
                let mut state = self.0.state.borrow(cs).borrow_mut();
                let count = buf.len().min(CAPACITY - state.tx.len);
                if count == 0 {
                    register(&mut state.tx_waker, cx.waker());
                    return Poll::Pending;
                }
                // A previous flush future can have been cancelled.
                (self.0.disable)(TXEMPTY);
                for &byte in &buf[..count] {
                    state.tx.push(byte);
                }
                (self.0.enable)(TXRDY);
                Poll::Ready(Ok(count))
            })
        })
        .await
    }

    async fn flush(&mut self) -> Result<(), Error> {
        poll_fn(|cx| {
            free(|cs| {
                let mut state = self.0.state.borrow(cs).borrow_mut();
                if state.tx.len == 0 && (self.0.status)() & TXEMPTY != 0 {
                    (self.0.disable)(TXEMPTY);
                    return Poll::Ready(Ok(()));
                }
                register(&mut state.tx_waker, cx.waker());
                if state.tx.len == 0 {
                    (self.0.enable)(TXEMPTY);
                }
                Poll::Pending
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_preserves_order_across_wrap_and_full() {
        let mut queue = Queue::new();
        for i in 0..CAPACITY {
            assert!(queue.push(i as u8));
        }
        assert!(!queue.push(255));
        for i in 0..16 {
            assert_eq!(queue.pop(), Some(i));
            assert!(queue.push(i + 128));
        }
        for i in 16..144 {
            assert_eq!(queue.pop(), Some(i));
        }
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn reports_bad_frames_and_keeps_valid_bytes_after_an_overrun() {
        let mut state = State::new();
        state.receive(FRAME, Some(1));
        assert_eq!(state.error.take(), Some(Error::Framing));
        assert_eq!(state.rx.pop(), None);
        state.receive(PARE, Some(2));
        assert_eq!(state.error.take(), Some(Error::Parity));
        state.receive(OVRE, Some(3));
        assert_eq!(state.error.take(), Some(Error::Overrun));
        assert_eq!(state.rx.pop(), Some(3));
    }

    #[test]
    fn preserves_queued_data_when_an_extra_byte_is_lost() {
        let mut state = State::new();
        for i in 0..=CAPACITY {
            state.receive(0, Some(i as u8));
        }
        assert_eq!(state.error.take(), Some(Error::Overrun));
        assert_eq!(state.rx.len, CAPACITY);
        for i in 0..CAPACITY {
            assert_eq!(state.rx.pop(), Some(i as u8));
        }
    }
}
