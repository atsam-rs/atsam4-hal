//! SAM4S hardware interval capture on TIOA pins.

use core::{
    cell::RefCell,
    future::poll_fn,
    ptr::{read_volatile, write_volatile},
    task::{Poll, Waker},
};

use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};
use fugit::HertzU32;

use super::{ClockSource, TimerCounterChannel};
#[cfg(feature = "atsam4s_c")]
use crate::pac::TC1;
use crate::{
    gpio::*,
    pac::{Interrupt, TC0},
};

// TC channels have a 0x40 byte stride and common capture register layout.
const CCR: usize = 0x00;
const CMR: usize = 0x04;
const RA: usize = 0x14;
const RB: usize = 0x18;
const SR: usize = 0x20;
const IER: usize = 0x24;
const IDR: usize = 0x28;
const CLKDIS: u32 = 1 << 1;
const START: u32 = (1 << 2) | 1;
const LDBSTOP: u32 = 1 << 6;
const COVFS: u32 = 1;
const LOVRS: u32 = 1 << 1;
const LDRBS: u32 = 1 << 6;
const EVENTS: u32 = COVFS | LOVRS | LDRBS;

#[derive(Clone, Copy)]
struct Registers {
    base: usize,
    irq: Interrupt,
    waker: &'static Mutex<RefCell<Option<Waker>>>,
}

impl Registers {
    fn read(self, offset: usize) -> u32 {
        // Constructors bind this register set to the owning timer channel.
        unsafe { read_volatile((self.base + offset) as *const u32) }
    }

    fn write(self, offset: usize, value: u32) {
        unsafe { write_volatile((self.base + offset) as *mut u32, value) };
    }

    fn interrupt(self) {
        // Reading SR clears the pending events. The future consumes them.
        self.write(IDR, EVENTS);
        let waker = free(|cs| self.waker.borrow(cs).borrow_mut().take());
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn stop(self) {
        self.write(IDR, EVENTS);
        self.write(CCR, CLKDIS);
        free(|cs| self.waker.borrow(cs).borrow_mut().take());
        NVIC::unpend(self.irq);
    }
}

macro_rules! capture_channel {
    ($tc:ident, $ch:literal, $index:ident, $pin:ident, $handler:ident) => {
        static $index: Mutex<RefCell<Option<Waker>>> = Mutex::new(RefCell::new(None));

        /// Dispatch the matching timer-channel interrupt in capture mode.
        pub fn $handler() {
            Registers {
                base: $tc::PTR as usize + $ch * 0x40,
                irq: Interrupt::$index,
                waker: &$index,
            }
            .interrupt();
        }

        impl<CLK, const FREQ: u32> TimerCounterChannel<$tc, CLK, $ch, FREQ> {
            /// Use this timer channel and its TIOA pin for interval capture.
            ///
            /// For the slow-clock source, supply its actual frequency. The
            /// master-clock divisors derive their rate from the timer clock.
            ///
            /// # Safety
            ///
            /// Route this channel's interrupt to the matching handler in
            /// this module for as long as the capture object is in use.
            pub unsafe fn into_capture(
                self,
                pin: $pin<PfB>,
                source: ClockSource,
                slow_clock: HertzU32,
            ) -> Capture<Self, $pin<PfB>> {
                let regs = Registers {
                    base: $tc::PTR as usize + $ch * 0x40,
                    irq: Interrupt::$index,
                    waker: &$index,
                };
                regs.write(CCR, CLKDIS);
                regs.write(IDR, 0xff);
                let _ = regs.read(SR);
                NVIC::unpend(regs.irq);
                unsafe { NVIC::unmask(regs.irq) };
                let frequency = match source {
                    ClockSource::Slck32768Hz => slow_clock,
                    _ => self.freq / source.div(),
                };
                Capture {
                    channel: self,
                    pin,
                    regs,
                    source,
                    frequency,
                }
            }
        }
    };
}

capture_channel!(TC0, 0, TC0, Pa0, on_tc0_interrupt);
capture_channel!(TC0, 1, TC1, Pa15, on_tc1_interrupt);
#[cfg(not(feature = "atsam4s_a"))]
capture_channel!(TC0, 2, TC2, Pa26, on_tc2_interrupt);
#[cfg(feature = "atsam4s_c")]
capture_channel!(TC1, 0, TC3, Pc23, on_tc3_interrupt);
#[cfg(feature = "atsam4s_c")]
capture_channel!(TC1, 1, TC4, Pc26, on_tc4_interrupt);
#[cfg(feature = "atsam4s_c")]
capture_channel!(TC1, 2, TC5, Pc29, on_tc5_interrupt);

/// Transition that latches the timer value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Edge {
    Rising = 1,
    Falling = 2,
}

/// Why the timer could not record an interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The 16-bit timer wrapped before the capture completed.
    CounterOverflow,
    /// A captured value was overwritten.
    CaptureOverrun,
}

/// An interval in hardware timer ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Interval {
    pub ticks: u16,
    pub tick_frequency: HertzU32,
}

impl Interval {
    /// Whole hertz for an interval representing one period.
    pub fn frequency(&self) -> Option<HertzU32> {
        self.tick_frequency
            .raw()
            .checked_div(u32::from(self.ticks))
            .map(HertzU32::from_raw)
    }
}

fn decode_status(status: u32) -> Poll<Result<(), Error>> {
    if status & LOVRS != 0 {
        Poll::Ready(Err(Error::CaptureOverrun))
    } else if status & COVFS != 0 {
        Poll::Ready(Err(Error::CounterOverflow))
    } else if status & LDRBS != 0 {
        Poll::Ready(Ok(()))
    } else {
        Poll::Pending
    }
}

/// Hardware interval capture on an owned timer channel.
pub struct Capture<T, P> {
    channel: T,
    pin: P,
    regs: Registers,
    source: ClockSource,
    frequency: HertzU32,
}

struct Active(Registers);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl<T, P> Capture<T, P> {
    /// Capture two successive edges. Rising-to-falling measures the high
    /// pulse width. Rising-to-rising measures the period. Choose a clock
    /// slow enough for both edges to arrive before the 16-bit counter wraps.
    pub async fn interval(&mut self, start: Edge, end: Edge) -> Result<Interval, Error> {
        let regs = self.regs;
        // Recover hardware even if a previous future was forgotten.
        regs.stop();
        let _ = regs.read(SR);
        let _ = regs.read(RA);
        let _ = regs.read(RB);
        regs.write(
            CMR,
            self.source as u32 | LDBSTOP | (start as u32) << 16 | (end as u32) << 18,
        );
        let active = Active(regs);
        regs.write(CCR, START);
        poll_fn(|cx| {
            free(|cs| {
                let result = decode_status(regs.read(SR));
                if result.is_pending() {
                    let mut slot = regs.waker.borrow(cs).borrow_mut();
                    if slot
                        .as_ref()
                        .is_none_or(|waker| !waker.will_wake(cx.waker()))
                    {
                        *slot = Some(cx.waker().clone());
                    }
                    regs.write(IER, EVENTS);
                }
                result
            })
        })
        .await?;
        let start = regs.read(RA) as u16;
        let end = regs.read(RB) as u16;
        drop(active);
        Ok(Interval {
            ticks: end.wrapping_sub(start),
            tick_frequency: self.frequency,
        })
    }

    /// Stop capture and return the channel and its TIOA pin.
    pub fn release(self) -> (T, P) {
        self.regs.stop();
        NVIC::mask(self.regs.irq);
        (self.channel, self.pin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_prioritizes_hardware_errors() {
        assert_eq!(decode_status(0), Poll::Pending);
        assert_eq!(decode_status(LDRBS), Poll::Ready(Ok(())));
        assert_eq!(
            decode_status(LDRBS | COVFS),
            Poll::Ready(Err(Error::CounterOverflow))
        );
        assert_eq!(
            decode_status(LDRBS | LOVRS),
            Poll::Ready(Err(Error::CaptureOverrun))
        );
    }

    #[test]
    fn converts_period_to_whole_hertz() {
        let interval = Interval {
            ticks: 32,
            tick_frequency: HertzU32::from_raw(32_768),
        };
        assert_eq!(interval.frequency(), Some(HertzU32::from_raw(1024)));
        assert_eq!(
            Interval {
                ticks: 0,
                ..interval
            }
            .frequency(),
            None
        );
    }
}
