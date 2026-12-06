//! Interrupt-backed GPIO waits on SAM4E and SAM4S.
//!
//! Configure the pins with `Ports` first. For each port used by an async
//! input, bind the PIO interrupt to the corresponding `on_pio*_interrupt`
//! function, then call `enable_pio*_interrupt`. The dispatcher reads and
//! clears the port's shared interrupt status. Use it as the sole reader
//! for that port while asynchronous waits are in use.

use core::{
    cell::RefCell,
    future::poll_fn,
    task::{Poll, Waker},
};

use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};

#[cfg(any(feature = "atsam4s_c", feature = "atsam4e_e"))]
use crate::pac::PIOC;
#[cfg(feature = "atsam4e")]
use crate::pac::PIOD;
#[cfg(feature = "atsam4e_e")]
use crate::pac::PIOE;
use crate::pac::{Interrupt, PIOA, PIOB};

pub(super) trait InputLocation {
    fn location(&self) -> (Port, u8);
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy)]
pub(super) enum Port {
    PIOA,
    PIOB,
    #[cfg(any(feature = "atsam4s_c", feature = "atsam4e_e"))]
    PIOC,
    #[cfg(feature = "atsam4e")]
    PIOD,
    #[cfg(feature = "atsam4e_e")]
    PIOE,
}

#[derive(Clone, Copy)]
pub(super) enum Trigger {
    High,
    Low,
    Rising,
    Falling,
    EitherEdge,
}

impl Trigger {
    fn level_has_arrived(self, high: bool) -> bool {
        matches!((self, high), (Self::High, true) | (Self::Low, false))
    }
}

struct State {
    armed: u32,
    ready: u32,
    waiters: [Option<Waker>; 32],
}

impl State {
    const fn new() -> Self {
        Self {
            armed: 0,
            ready: 0,
            waiters: [const { None }; 32],
        }
    }

    fn take_events(&mut self, status: u32) -> u32 {
        let events = self.armed & status;
        self.armed &= !events;
        self.ready |= events;
        events
    }
}

static A: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State::new()));
static B: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State::new()));
#[cfg(any(feature = "atsam4s_c", feature = "atsam4e_e"))]
static C: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State::new()));
#[cfg(feature = "atsam4e")]
static D: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State::new()));
#[cfg(feature = "atsam4e_e")]
static E: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State::new()));

macro_rules! registers {
    ($port:expr, |$pio:ident| $body:expr) => {
        match $port {
            Port::PIOA => {
                let $pio = unsafe { &*PIOA::ptr() };
                $body
            }
            Port::PIOB => {
                let $pio = unsafe { &*PIOB::ptr() };
                $body
            }
            #[cfg(any(feature = "atsam4s_c", feature = "atsam4e_e"))]
            Port::PIOC => {
                let $pio = unsafe { &*PIOC::ptr() };
                $body
            }
            #[cfg(feature = "atsam4e")]
            Port::PIOD => {
                let $pio = unsafe { &*PIOD::ptr() };
                $body
            }
            #[cfg(feature = "atsam4e_e")]
            Port::PIOE => {
                let $pio = unsafe { &*PIOE::ptr() };
                $body
            }
        }
    };
}

impl Port {
    fn state(self) -> &'static Mutex<RefCell<State>> {
        match self {
            Self::PIOA => &A,
            Self::PIOB => &B,
            #[cfg(any(feature = "atsam4s_c", feature = "atsam4e_e"))]
            Self::PIOC => &C,
            #[cfg(feature = "atsam4e")]
            Self::PIOD => &D,
            #[cfg(feature = "atsam4e_e")]
            Self::PIOE => &E,
        }
    }

    fn dispatch(self, state: &mut State) {
        let status = registers!(self, |pio| pio.imr.read().bits() & pio.isr.read().bits());
        let mut triggered = state.take_events(status);
        self.disable(triggered);
        while triggered != 0 {
            let index = triggered.trailing_zeros() as usize;
            triggered &= triggered - 1;
            if let Some(waker) = state.waiters[index].take() {
                waker.wake();
            }
        }
    }

    fn configure(self, mask: u32, trigger: Trigger) {
        registers!(self, |pio| unsafe {
            if matches!(trigger, Trigger::EitherEdge) {
                pio.aimdr.write_with_zero(|w| w.bits(mask));
                return;
            }
            if matches!(trigger, Trigger::High | Trigger::Low) {
                pio.lsr.write_with_zero(|w| w.bits(mask));
            } else {
                pio.esr.write_with_zero(|w| w.bits(mask));
            }
            if matches!(trigger, Trigger::High | Trigger::Rising) {
                pio.rehlsr.write_with_zero(|w| w.bits(mask));
            } else {
                pio.fellsr.write_with_zero(|w| w.bits(mask));
            }
            pio.aimer.write_with_zero(|w| w.bits(mask));
        });
    }

    fn enable(self, mask: u32) {
        registers!(self, |pio| unsafe {
            pio.ier.write_with_zero(|w| w.bits(mask))
        });
    }

    fn disable(self, mask: u32) {
        registers!(self, |pio| unsafe {
            pio.idr.write_with_zero(|w| w.bits(mask))
        });
    }

    fn high(self, mask: u32) -> bool {
        registers!(self, |pio| pio.pdsr.read().bits() & mask != 0)
    }

    fn interrupt(self) {
        free(|cs| self.dispatch(&mut self.state().borrow(cs).borrow_mut()));
    }
}

macro_rules! handler {
    ($on:ident, $enable:ident, $port:ident) => {
        /// Dispatch the interrupt assigned to this PIO port.
        pub fn $on() {
            Port::$port.interrupt();
        }

        /// Enable interrupts for this PIO port.
        ///
        /// # Safety
        ///
        /// Bind this PIO port to the corresponding dispatcher before enabling
        /// it. Configure and clock the port before using any async inputs.
        pub unsafe fn $enable() {
            unsafe { NVIC::unmask(Interrupt::$port) };
        }
    };
}

handler!(on_pioa_interrupt, enable_pioa_interrupt, PIOA);
handler!(on_piob_interrupt, enable_piob_interrupt, PIOB);
#[cfg(any(feature = "atsam4s_c", feature = "atsam4e_e"))]
handler!(on_pioc_interrupt, enable_pioc_interrupt, PIOC);
#[cfg(feature = "atsam4e")]
handler!(on_piod_interrupt, enable_piod_interrupt, PIOD);
#[cfg(feature = "atsam4e_e")]
handler!(on_pioe_interrupt, enable_pioe_interrupt, PIOE);

struct WaitGuard {
    port: Port,
    index: u8,
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        let mask = 1u32 << self.index;
        free(|cs| {
            self.port.disable(mask);
            let mut state = self.port.state().borrow(cs).borrow_mut();
            state.armed &= !mask;
            state.ready &= !mask;
            state.waiters[usize::from(self.index)] = None;
        });
    }
}

pub(super) async fn wait_for(pin: &mut impl InputLocation, trigger: Trigger) {
    let (port, index) = pin.location();
    let mask = 1u32 << index;
    let _guard = WaitGuard { port, index };
    let mut first_poll = true;
    poll_fn(|cx| {
        free(|cs| {
            let mut state = port.state().borrow(cs).borrow_mut();
            if first_poll {
                // Clearing ISR also collects pending events for other async inputs.
                // Disable this input first to discard its stale event, if any.
                port.disable(mask);
                state.armed &= !mask;
                state.ready &= !mask;
                port.configure(mask, trigger);
                port.dispatch(&mut state);
                first_poll = false;
                state.armed |= mask;
                port.enable(mask);
            }
            if state.ready & mask != 0 || trigger.level_has_arrived(port.high(mask)) {
                Poll::Ready(())
            } else {
                state.waiters[usize::from(index)] = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_latches_only_armed_pins() {
        let mut state = State::new();
        state.armed = 0b0011;
        assert_eq!(state.take_events(0b0101), 0b0001);
        assert_eq!(state.ready, 0b0001);
        assert_eq!(state.armed, 0b0010);
        assert_eq!(state.take_events(0b0010), 0b0010);
        assert_eq!(state.ready, 0b0011);
    }

    #[test]
    fn waits_on_edges_ignore_the_initial_level() {
        for trigger in [Trigger::Rising, Trigger::Falling, Trigger::EitherEdge] {
            assert!(!trigger.level_has_arrived(false));
            assert!(!trigger.level_has_arrived(true));
        }
        assert!(Trigger::High.level_has_arrived(true));
        assert!(Trigger::Low.level_has_arrived(false));
    }
}
