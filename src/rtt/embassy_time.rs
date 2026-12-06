//! Global Embassy time driver for the SAM4E and SAM4S Real-time Timer.
//!
//! Enable `embassy-time-rtt` and call [`init`] before starting timed tasks.
//! It reserves RTT and uses a 16-entry timer queue. A 32.768 kHz slow clock
//! gives 8192 ticks per second. With the internal RC oscillator, timing
//! accuracy depends on the actual slow-clock frequency.

use core::{cell::RefCell, task::Waker};

use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};
use embassy_time_driver::Driver;
use embassy_time_queue_utils::queue_generic::ConstGenericQueue;

use crate::pac::{Interrupt, RTT};

const PRESCALER: u16 = 4;
// Observe the counter at least twice per wrap, even when the queue is empty.
const CHECKPOINT: u64 = 1 << 31;

struct Counter {
    last: u32,
    high: u64,
}

impl Counter {
    const fn new() -> Self {
        Self { last: 0, high: 0 }
    }

    fn sample(&mut self, low: u32) -> u64 {
        if low < self.last {
            self.high += 1 << 32;
        }
        self.last = low;
        self.high | u64::from(low)
    }
}

struct State {
    rtt: RTT,
    counter: Counter,
}

impl State {
    fn now(&mut self) -> u64 {
        let mut low = self.rtt.vr.read().bits();
        loop {
            let next = self.rtt.vr.read().bits();
            if next == low {
                return self.counter.sample(low);
            }
            low = next;
        }
    }

    fn arm(&mut self, deadline: u64) {
        self.rtt.mr.write(|w| unsafe { w.rtpres().bits(PRESCALER) });
        self.rtt.sr.read();
        // ALMS is visible once the counter advances past ALMV.
        self.rtt
            .ar
            .write(|w| unsafe { w.almv().bits(alarm_value(deadline)) });
        self.rtt
            .mr
            .write(|w| unsafe { w.rtpres().bits(PRESCALER).almien().set_bit() });
    }

    fn schedule(&mut self, queue: &mut ConstGenericQueue<16>) {
        loop {
            let now = self.now();
            let deadline = queue.next_expiration(now).min(now + CHECKPOINT);
            self.arm(deadline);
            if self.now() < deadline {
                return;
            }
        }
    }
}

fn alarm_value(deadline: u64) -> u32 {
    (deadline as u32).wrapping_sub(1)
}

struct TimeDriver {
    state: Mutex<RefCell<Option<State>>>,
    queue: Mutex<RefCell<ConstGenericQueue<16>>>,
}

embassy_time_driver::time_driver_impl!(static DRIVER: TimeDriver = TimeDriver {
    state: Mutex::new(RefCell::new(None)),
    queue: Mutex::new(RefCell::new(ConstGenericQueue::new())),
});

impl Driver for TimeDriver {
    fn now(&self) -> u64 {
        free(|cs| {
            self.state
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .map_or(0, State::now)
        })
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        free(|cs| {
            let mut queue = self.queue.borrow(cs).borrow_mut();
            if queue.schedule_wake(at, waker) {
                if let Some(state) = self.state.borrow(cs).borrow_mut().as_mut() {
                    state.schedule(&mut queue);
                }
            }
        });
    }
}

/// Consume RTT and start the global timebase. Bind the RTT interrupt to
/// [`on_interrupt`] before calling this function.
///
/// # Safety
///
/// The RTT interrupt must remain bound to [`on_interrupt`].
pub unsafe fn init(rtt: RTT) {
    free(|cs| {
        NVIC::mask(Interrupt::RTT);
        let shared = &mut *DRIVER.state.borrow(cs).borrow_mut();
        assert!(shared.is_none());
        rtt.mr.write(|w| w.rttdis().set_bit());
        rtt.mr
            .write(|w| unsafe { w.rtpres().bits(PRESCALER).rttrst().set_bit() });
        let mut state = State {
            rtt,
            counter: Counter::new(),
        };
        state.schedule(&mut DRIVER.queue.borrow(cs).borrow_mut());
        *shared = Some(state);
        NVIC::unpend(Interrupt::RTT);
        unsafe { NVIC::unmask(Interrupt::RTT) };
    });
}

/// Dispatch the RTT alarm to the Embassy timer queue.
pub fn on_interrupt() {
    free(|cs| {
        if let Some(state) = DRIVER.state.borrow(cs).borrow_mut().as_mut() {
            state.schedule(&mut DRIVER.queue.borrow(cs).borrow_mut());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_extends_across_rtt_wrap() {
        let mut counter = Counter::new();
        assert_eq!(counter.sample(u32::MAX - 1), u64::from(u32::MAX - 1));
        assert_eq!(counter.sample(0), 1 << 32);
        assert_eq!(counter.sample(11), (1 << 32) + 11);
    }

    #[test]
    fn alarm_comparison_precedes_the_requested_tick() {
        assert_eq!(alarm_value(42), 41);
        assert_eq!(alarm_value(1 << 32), u32::MAX);
    }
}
