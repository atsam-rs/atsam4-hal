//! Interrupt-driven single-block SD transfers on SAM4S, using HSMCI PDC.

use core::{
    cell::{RefCell, UnsafeCell},
    future::poll_fn,
    ptr,
    sync::atomic::{compiler_fence, Ordering},
    task::{Poll, Waker},
};
use cortex_m::{
    interrupt::{free, Mutex},
    peripheral::NVIC,
};

use super::{
    Block, Error, Hsmci, COMMAND_ERRORS, COMMAND_READY, DATA_ERRORS, DATA_READ, DATA_START,
    NOT_BUSY, SHORT_RESPONSE, TRANSFER_DONE,
};
use crate::pac::{Interrupt, HSMCI};

const ENDRX: u32 = 1 << 6;
const ENDTX: u32 = 1 << 7;
const EVENTS: u32 =
    COMMAND_READY | COMMAND_ERRORS | DATA_ERRORS | NOT_BUSY | TRANSFER_DONE | ENDRX | ENDTX;

#[repr(align(4))]
struct Buffer(UnsafeCell<Block>);

// Only the HSMCI owner accesses the memory. The ISR only wakes it.
unsafe impl Sync for Buffer {}
static BUFFER: Buffer = Buffer(UnsafeCell::new([0; 512]));
static WAKER: Mutex<RefCell<Option<Waker>>> = Mutex::new(RefCell::new(None));

/// Route the HSMCI interrupt here for asynchronous block operations.
pub fn on_interrupt() {
    // Do not consume command and data error status in the handler.
    unsafe { (*HSMCI::ptr()).idr.write_with_zero(|w| w.bits(EVENTS)) };
    let waker = free(|cs| WAKER.borrow(cs).borrow_mut().take());
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// An initialized SD host with interrupt-driven PDC transfers.
pub struct AsyncHsmci {
    host: Hsmci,
    active: bool,
    irq: InterruptGuard,
}

struct InterruptGuard;
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        NVIC::mask(Interrupt::HSMCI);
        NVIC::unpend(Interrupt::HSMCI);
        free(|cs| WAKER.borrow(cs).borrow_mut().take());
    }
}

impl Hsmci {
    /// Convert a host to interrupt-driven single-block I/O. Card
    /// identification and negotiation still use the blocking initializer.
    ///
    /// # Safety
    ///
    /// Route the HSMCI interrupt to [`on_interrupt`] for the lifetime of the
    /// returned driver. The method takes control of the IRQ enables.
    pub unsafe fn into_pdc_async(self) -> AsyncHsmci {
        unsafe { self.peripheral.idr.write_with_zero(|w| w.bits(u32::MAX)) };
        NVIC::unpend(Interrupt::HSMCI);
        unsafe { NVIC::unmask(Interrupt::HSMCI) };
        AsyncHsmci {
            host: self,
            active: false,
            irq: InterruptGuard,
        }
    }
}

fn check(status: u32, mask: u32, errors: u32) -> Poll<Result<(), Error>> {
    let error = status & errors;
    if error != 0 {
        Poll::Ready(Err(Error::Controller(error)))
    } else if status & mask == mask {
        Poll::Ready(Ok(()))
    } else {
        Poll::Pending
    }
}

impl AsyncHsmci {
    fn stop(&mut self, failed: bool) {
        let p = &self.host.peripheral;
        unsafe {
            p.idr.write_with_zero(|w| w.bits(EVENTS));
            p.ptcr
                .write_with_zero(|w| w.rxtdis().set_bit().txtdis().set_bit());
        }
        cortex_m::asm::dsb();
        compiler_fence(Ordering::SeqCst);
        p.mr.modify(|_, w| w.pdcmode().clear_bit());
        if failed {
            unsafe { p.cr.write_with_zero(|w| w.swrst().set_bit()) };
            self.host.card = None;
        }
        free(|cs| WAKER.borrow(cs).borrow_mut().take());
        self.active = false;
    }

    async fn wait(&self, ready: u32, errors: u32) -> Result<(), Error> {
        poll_fn(|cx| {
            free(|cs| {
                let p = &self.host.peripheral;
                unsafe { p.idr.write_with_zero(|w| w.bits(EVENTS)) };
                let status = p.sr.read().bits();
                let result = check(status, ready, errors);
                if result.is_pending() {
                    let mut slot = WAKER.borrow(cs).borrow_mut();
                    if slot
                        .as_ref()
                        .is_none_or(|waker| !waker.will_wake(cx.waker()))
                    {
                        *slot = Some(cx.waker().clone());
                    }
                    unsafe {
                        p.ier
                            .write_with_zero(|w| w.bits((ready & !status) | errors))
                    };
                }
                result
            })
        })
        .await
    }

    async fn command(&self, command: u32, address: u32, errors: u32) -> Result<(), Error> {
        self.wait(COMMAND_READY, 0).await?;
        let p = &self.host.peripheral;
        unsafe {
            p.argr.write_with_zero(|w| w.bits(address));
            p.cmdr.write_with_zero(|w| w.bits(command | (1 << 12)));
        }
        self.wait(COMMAND_READY, errors).await?;
        Hsmci::check_r1(p.rspr[0].read().bits())
    }

    async fn transfer(&self, address: u32, write: bool, card_address: u32) -> Result<(), Error> {
        let p = &self.host.peripheral;
        let buffer = BUFFER.0.get() as u32;
        p.mr.modify(|_, w| w.pdcmode().set_bit());
        unsafe {
            p.blkr.write_with_zero(|w| w.bits(512 << 16 | 1));
            if write {
                p.tncr.write_with_zero(|w| w.bits(0));
                p.tpr.write_with_zero(|w| w.bits(buffer));
                p.tcr.write_with_zero(|w| w.bits(128));
            } else {
                p.rncr.write_with_zero(|w| w.bits(0));
                p.rpr.write_with_zero(|w| w.bits(buffer));
                p.rcr.write_with_zero(|w| w.bits(128));
                cortex_m::asm::dmb();
                p.ptcr.write_with_zero(|w| w.rxten().set_bit());
            }
        }
        let errors = COMMAND_ERRORS | DATA_ERRORS;
        if write {
            self.command(24 | SHORT_RESPONSE | DATA_START, address, errors)
                .await?;
            compiler_fence(Ordering::SeqCst);
            cortex_m::asm::dmb();
            unsafe { p.ptcr.write_with_zero(|w| w.txten().set_bit()) };
            self.wait(ENDTX | TRANSFER_DONE | NOT_BUSY, DATA_ERRORS)
                .await?;
            self.command(13 | SHORT_RESPONSE, card_address, COMMAND_ERRORS)
                .await?;
        } else {
            self.command(
                17 | SHORT_RESPONSE | DATA_START | DATA_READ,
                address,
                errors,
            )
            .await?;
            self.wait(ENDRX | TRANSFER_DONE, DATA_ERRORS).await?;
        }
        Ok(())
    }

    /// Initialize or reinitialize the card synchronously.
    pub fn initialize(&mut self) -> Result<super::Card, Error> {
        if self.active {
            self.stop(true);
        }
        self.host.initialize()
    }

    /// Read one 512-byte block. Use the executor's timeout to set a deadline.
    /// A cancelled transfer invalidates the card state until reinitialization.
    pub async fn read_block(&mut self, block: u32, data: &mut Block) -> Result<(), Error> {
        if self.active {
            self.stop(true);
        }
        let (address, card) = self.host.block_address(block)?;
        let mut guard = Transfer::new(self);
        guard.host.transfer(address, false, card.address).await?;
        guard.finish();
        unsafe { ptr::copy_nonoverlapping(BUFFER.0.get(), data, 1) };
        Ok(())
    }

    /// Write one 512-byte block and wait until the card finishes programming.
    /// A cancelled write can leave the target block partially written.
    pub async fn write_block(&mut self, block: u32, data: &Block) -> Result<(), Error> {
        if self.active {
            self.stop(true);
        }
        let (address, card) = self.host.block_address(block)?;
        unsafe { ptr::copy_nonoverlapping(data, BUFFER.0.get(), 1) };
        let mut guard = Transfer::new(self);
        guard.host.transfer(address, true, card.address).await?;
        guard.finish();
        Ok(())
    }

    pub fn into_blocking(mut self) -> Hsmci {
        if self.active {
            self.stop(true);
        }
        drop(self.irq);
        self.host
    }
}

struct Transfer<'a> {
    host: &'a mut AsyncHsmci,
    finished: bool,
}

impl<'a> Transfer<'a> {
    fn new(host: &'a mut AsyncHsmci) -> Self {
        host.active = true;
        Self {
            host,
            finished: false,
        }
    }

    fn finish(&mut self) {
        self.host.stop(false);
        self.finished = true;
    }
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.host.stop(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_both_bus_and_pdc_completion() {
        let mask = ENDRX | TRANSFER_DONE;
        assert_eq!(check(ENDRX, mask, DATA_ERRORS), Poll::Pending);
        assert_eq!(check(mask, mask, DATA_ERRORS), Poll::Ready(Ok(())));
        assert_eq!(
            check(mask | RESPONSE_CRC_BIT, mask, COMMAND_ERRORS),
            Poll::Ready(Err(Error::Controller(RESPONSE_CRC_BIT)))
        );
    }

    const RESPONSE_CRC_BIT: u32 = 1 << 18;
}
