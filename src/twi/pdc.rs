//! Interrupt-driven SAM4E and SAM4S TWI master with PDC-assisted transfers.
//!
//! Use [`Twi::into_pdc_async`] and route the applicable peripheral interrupt
//! to [`on_twi0_interrupt`] or [`on_twi1_interrupt`]. The driver works with
//! Embassy and other executors. Applications can set a transfer timeout
//! using their executor's timer. Dropping an in-progress future stops DMA
//! and recovers the bus before returning control to the caller.

use core::{
    cell::{RefCell, UnsafeCell},
    future::poll_fn,
    ptr,
    task::{Poll, Waker},
};

use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};
use embedded_hal_async::i2c::I2c;

use super::{
    instance, transfer_error, Error, Operation, Transaction, Twi, ARBLST, NACK, OVRE, RXRDY, START,
    STOP, TXCOMP, TXRDY,
};
use crate::pac::{Interrupt, TWI0, TWI1};

const BUFFER_LEN: usize = 256;
const ENDRX: u32 = 1 << 12;
const ENDTX: u32 = 1 << 13;
const ENABLE_RX: u32 = 1;
const DISABLE_RX: u32 = 1 << 1;
const ENABLE_TX: u32 = 1 << 8;
const DISABLE_TX: u32 = 1 << 9;
const ERROR_INTERRUPTS: u32 = OVRE | NACK | ARBLST;
const INTERRUPTS: u32 = TXCOMP | RXRDY | TXRDY | ENDRX | ENDTX | ERROR_INTERRUPTS;

struct DmaBuffer(UnsafeCell<[u8; BUFFER_LEN]>);

// The sole owner of the corresponding TWI peripheral accesses the buffer.
// The interrupt handler only disarms the interrupt and wakes the task.
unsafe impl Sync for DmaBuffer {}

struct State {
    waker: Mutex<RefCell<Option<Waker>>>,
    buffer: DmaBuffer,
}

impl State {
    const fn new() -> Self {
        Self {
            waker: Mutex::new(RefCell::new(None)),
            buffer: DmaBuffer(UnsafeCell::new([0; BUFFER_LEN])),
        }
    }

    fn wake(&self) {
        let waker = free(|cs| self.waker.borrow(cs).borrow_mut().take());
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn buffer(&self) -> *mut u8 {
        self.buffer.0.get().cast()
    }
}

static BUS0: State = State::new();
static BUS1: State = State::new();

mod registers {
    use super::*;

    pub trait PdcInstance: instance::Instance {
        const IRQ: Interrupt;
        fn interrupts(&self, mask: u32, enable: bool);
        fn pdc_control(&self, value: u32);
        fn prepare_pdc(&self, receive: bool, address: u32, count: u32);
    }

    macro_rules! pdc_instance {
        ($device:ident) => {
            impl PdcInstance for $device {
                const IRQ: Interrupt = Interrupt::$device;

                fn interrupts(&self, mask: u32, enable: bool) {
                    unsafe {
                        if enable {
                            self.ier.write_with_zero(|w| w.bits(mask));
                        } else {
                            self.idr.write_with_zero(|w| w.bits(mask));
                        }
                    }
                }

                fn pdc_control(&self, value: u32) {
                    unsafe { self.ptcr.write_with_zero(|w| w.bits(value)) };
                }

                fn prepare_pdc(&self, receive: bool, address: u32, count: u32) {
                    unsafe {
                        if receive {
                            self.rncr.write_with_zero(|w| w.bits(0));
                            self.rpr.write_with_zero(|w| w.bits(address));
                            self.rcr.write_with_zero(|w| w.bits(count));
                        } else {
                            self.tncr.write_with_zero(|w| w.bits(0));
                            self.tpr.write_with_zero(|w| w.bits(address));
                            self.tcr.write_with_zero(|w| w.bits(count));
                        }
                    }
                }
            }
        };
    }

    pdc_instance!(TWI0);
    pdc_instance!(TWI1);
}

use registers::PdcInstance;

/// Dispatch the TWI0 interrupt when using its PDC driver.
pub fn on_twi0_interrupt() {
    // Do not read SR here. Reading it clears transaction errors.
    unsafe { (*TWI0::ptr()).idr.write_with_zero(|w| w.bits(INTERRUPTS)) };
    BUS0.wake();
}

/// Dispatch the TWI1 interrupt when using its PDC driver.
pub fn on_twi1_interrupt() {
    unsafe { (*TWI1::ptr()).idr.write_with_zero(|w| w.bits(INTERRUPTS)) };
    BUS1.wake();
}

/// Async TWI master with DMA on both buses. TX uses chunks of up to 256 bytes.
/// RX uses DMA for reads through 258 bytes, then falls back to byte interrupts
/// for longer transactions so the final two bytes can be timed correctly.
pub struct AsyncTwi<T, P> {
    twi: Twi<T, P>,
    state: &'static State,
    active: bool,
}

impl<T: PdcInstance, P> Twi<T, P> {
    /// Convert a configured master to interrupt-driven I²C.
    ///
    /// # Safety
    ///
    /// Bind the matching TWI interrupt to this module's interrupt handler
    /// before calling this method. The driver controls the NVIC enable bit
    /// and the interrupt must remain bound until conversion back to blocking I²C.
    pub unsafe fn into_pdc_async(self) -> AsyncTwi<T, P> {
        let state = match T::IRQ {
            Interrupt::TWI0 => &BUS0,
            Interrupt::TWI1 => &BUS1,
            _ => unreachable!(),
        };
        self.peripheral.interrupts(INTERRUPTS, false);
        NVIC::unpend(T::IRQ);
        unsafe { NVIC::unmask(T::IRQ) };
        AsyncTwi {
            twi: self,
            state,
            active: false,
        }
    }
}

impl<T: PdcInstance, P> AsyncTwi<T, P> {
    /// Disable the async interrupt and return the blocking master.
    pub fn into_blocking(mut self) -> Twi<T, P> {
        self.recover(None);
        NVIC::mask(T::IRQ);
        NVIC::unpend(T::IRQ);
        self.twi
    }

    fn stop_dma(&self, receive: bool) {
        self.twi
            .peripheral
            .pdc_control(if receive { DISABLE_RX } else { DISABLE_TX });
        cortex_m::asm::dsb();
    }

    fn recover(&mut self, reason: Option<Error>) {
        let hw = &self.twi.peripheral;
        hw.interrupts(INTERRUPTS, false);
        free(|cs| self.state.waker.borrow(cs).borrow_mut().take());
        if !self.active {
            return;
        }
        let status = hw.status();
        let reason = reason.or_else(|| transfer_error(status));
        hw.pdc_control(DISABLE_TX | DISABLE_RX);
        cortex_m::asm::dsb();
        if !matches!(reason, Some(Error::ArbitrationLost)) {
            if !matches!(reason, Some(Error::Nack)) {
                hw.control(STOP);
            }
            // Drain any received byte so STOP can finish before a new START.
            for _ in 0..100_000 {
                let status = hw.status();
                if status & RXRDY != 0 {
                    hw.read_data();
                }
                if status & TXCOMP != 0 {
                    self.active = false;
                    return;
                }
            }
            self.twi.reset();
        }
        self.active = false;
    }

    async fn wait_for(&self, mask: u32) -> Result<(), Error> {
        poll_fn(|cx| {
            free(|cs| {
                let hw = &self.twi.peripheral;
                let status = hw.status();
                if let Some(error) = transfer_error(status) {
                    hw.interrupts(INTERRUPTS, false);
                    return Poll::Ready(Err(error));
                }
                if status & mask != 0 {
                    hw.interrupts(INTERRUPTS, false);
                    return Poll::Ready(Ok(()));
                }
                *self.state.waker.borrow(cs).borrow_mut() = Some(cx.waker().clone());
                hw.interrupts(mask | ERROR_INTERRUPTS, true);
                Poll::Pending
            })
        })
        .await
    }

    async fn dma(&self, receive: bool, len: usize) -> Result<(), Error> {
        let hw = &self.twi.peripheral;
        hw.prepare_pdc(receive, self.state.buffer() as u32, len as u32);
        cortex_m::asm::dmb();
        hw.pdc_control(if receive { ENABLE_RX } else { ENABLE_TX });
        if receive {
            hw.control(START);
        }
        let result = self.wait_for(if receive { ENDRX } else { ENDTX }).await;
        self.stop_dma(receive);
        result
    }

    async fn write_payload(
        &self,
        addr: u32,
        mut remaining: usize,
        ops: &[Operation<'_>],
    ) -> Result<(), Error> {
        let hw = &self.twi.peripheral;
        hw.mode(addr);
        let single = remaining == 1;
        for op in ops {
            let Operation::Write(bytes) = op else {
                continue;
            };
            for chunk in bytes.chunks(BUFFER_LEN) {
                remaining -= chunk.len();
                let is_last = remaining == 0;
                let pdc_len = chunk.len() - usize::from(is_last);
                if pdc_len != 0 {
                    // PDC only accesses its own static buffer, even if the future is forgotten.
                    unsafe {
                        ptr::copy_nonoverlapping(chunk.as_ptr(), self.state.buffer(), pdc_len)
                    };
                    self.dma(false, pdc_len).await?;
                    self.wait_for(TXRDY).await?;
                }
                if is_last {
                    let last = chunk[pdc_len];
                    // SAM4S requires software to write the last byte and issue STOP.
                    if single {
                        hw.write_data(last);
                        hw.control(STOP);
                    } else {
                        hw.control(STOP);
                        hw.write_data(last);
                    }
                }
            }
        }
        self.wait_for(TXCOMP).await
    }

    async fn read_payload(
        &self,
        addr: u32,
        plan: Transaction,
        ops: &mut [Operation<'_>],
    ) -> Result<(), Error> {
        let hw = &self.twi.peripheral;
        hw.internal_address(plan.internal_address);
        hw.mode(addr | (1 << 12) | ((plan.writes as u32) << 8));
        let bulk = rx_dma_len(plan.reads);
        if bulk != 0 {
            self.dma(true, bulk).await?;
            self.wait_for(RXRDY).await?;
            hw.control(STOP);
            let penultimate = hw.read_data();
            self.wait_for(RXRDY).await?;
            let ending = [penultimate, hw.read_data()];
            let mut index = 0;
            let mut ending = ending.into_iter();
            for op in ops {
                let Operation::Read(bytes) = op else { continue };
                let copy = bytes.len().min(bulk - index);
                // The PDC has stopped. Distribute its prefix across the caller's buffers.
                unsafe {
                    ptr::copy_nonoverlapping(
                        self.state.buffer().add(index),
                        bytes.as_mut_ptr(),
                        copy,
                    )
                };
                index += copy;
                for (byte, value) in bytes[copy..].iter_mut().zip(ending.by_ref()) {
                    *byte = value;
                }
            }
        } else {
            let mut remaining = plan.reads;
            hw.control(START | if remaining == 1 { STOP } else { 0 });
            for op in ops {
                let Operation::Read(bytes) = op else { continue };
                for byte in bytes.iter_mut() {
                    self.wait_for(RXRDY).await?;
                    if remaining == 2 {
                        hw.control(STOP);
                    }
                    *byte = hw.read_data();
                    remaining -= 1;
                }
            }
        }
        self.wait_for(TXCOMP).await
    }
}

fn rx_dma_len(total: usize) -> usize {
    let prefix = total.saturating_sub(2);
    if prefix <= BUFFER_LEN {
        prefix
    } else {
        0
    }
}

struct ActiveTransfer<'a, T: PdcInstance, P>(&'a mut AsyncTwi<T, P>);

impl<T: PdcInstance, P> Drop for ActiveTransfer<'_, T, P> {
    fn drop(&mut self) {
        self.0.recover(None);
    }
}

impl<T, P> embedded_hal_1::i2c::ErrorType for AsyncTwi<T, P> {
    type Error = Error;
}

impl<T: PdcInstance, P> I2c for AsyncTwi<T, P> {
    async fn transaction(&mut self, addr: u8, ops: &mut [Operation<'_>]) -> Result<(), Error> {
        let plan = Transaction::parse(addr, ops)?;
        if plan.writes == 0 && plan.reads == 0 {
            return Ok(());
        }
        // A forgotten future can leave a peripheral transfer active, but PDC
        // only has access to its permanently allocated private buffer.
        if self.active {
            self.recover(None);
        }
        let transfer = ActiveTransfer(self);
        transfer.0.wait_for(TXCOMP).await?;
        transfer.0.active = true;
        let address = u32::from(addr) << 16;
        let result = if plan.reads == 0 {
            transfer.0.write_payload(address, plan.writes, ops).await
        } else {
            transfer.0.read_payload(address, plan, ops).await
        };
        match result {
            Ok(()) => transfer.0.active = false,
            Err(error) => transfer.0.recover(Some(error)),
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rx_dma_leaves_two_bytes_and_stays_inside_its_buffer() {
        assert_eq!([0, 1, 2, 3].map(rx_dma_len), [0, 0, 0, 1]);
        assert_eq!(rx_dma_len(258), 256);
        assert_eq!(rx_dma_len(259), 0);
    }

    #[test]
    fn transaction_limits_the_repeated_start_prefix() {
        let mut data = [0; 8];
        let operations = [
            Operation::Write(&[1]),
            Operation::Read(&mut []),
            Operation::Write(&[2, 3]),
            Operation::Read(&mut data),
        ];
        let plan = Transaction::parse(0x30, &operations).unwrap();
        assert_eq!(
            (plan.writes, plan.reads, plan.internal_address),
            (3, 8, 0x010203)
        );

        let operations = [Operation::Write(&[1, 2, 3, 4]), Operation::Read(&mut data)];
        assert!(matches!(
            Transaction::parse(0x30, &operations),
            Err(Error::UnsupportedTransaction)
        ));
    }
}
