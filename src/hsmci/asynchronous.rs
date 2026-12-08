//! Interrupt-driven SD transfers on SAM4S, using HSMCI PDC.

use core::{
    cell::{RefCell, UnsafeCell},
    future::poll_fn,
    ptr,
    sync::atomic::{Ordering, compiler_fence},
    task::{Poll, Waker},
};
use cortex_m::{
    interrupt::{Mutex, free},
    peripheral::NVIC,
};

use super::{
    BUSY_RESPONSE, Block, COMMAND_ERRORS, COMMAND_READY, DATA_ERRORS, DATA_READ, DATA_START, Error,
    Hsmci, NOT_BUSY, SHORT_RESPONSE, TRANSFER_DONE,
};
use crate::pac::{HSMCI, Interrupt};

/// Maximum number of blocks per hardware command. Larger I/O is batched.
pub const BLOCKS_PER_TRANSFER: usize = 4;
const DATA_MULTIPLE: u32 = 1 << 19;
const DATA_STOP: u32 = 2 << 16;
const ENDRX: u32 = 1 << 6;
const ENDTX: u32 = 1 << 7;
const EVENTS: u32 =
    COMMAND_READY | COMMAND_ERRORS | DATA_ERRORS | NOT_BUSY | TRANSFER_DONE | ENDRX | ENDTX;

#[repr(align(4))]
struct Buffer(UnsafeCell<[Block; BLOCKS_PER_TRANSFER]>);

// Only the HSMCI owner accesses the memory. The ISR only wakes it.
unsafe impl Sync for Buffer {}
static BUFFER: Buffer = Buffer(UnsafeCell::new([[0; 512]; BLOCKS_PER_TRANSFER]));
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
    /// Convert a host to interrupt-driven single- and multi-block I/O. Card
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

fn last_block(first: u32, count: usize) -> Result<u32, Error> {
    let span = u32::try_from(count - 1).map_err(|_| Error::OutOfRange)?;
    first.checked_add(span).ok_or(Error::OutOfRange)
}

fn data_command(write: bool, multiple: bool) -> u32 {
    let index = match (write, multiple) {
        (false, false) => 17,
        (false, true) => 18,
        (true, false) => 24,
        (true, true) => 25,
    };
    index
        | SHORT_RESPONSE
        | DATA_START
        | if write { 0 } else { DATA_READ }
        | if multiple { DATA_MULTIPLE } else { 0 }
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

    async fn transfer(
        &self,
        address: u32,
        write: bool,
        card_address: u32,
        count: usize,
    ) -> Result<(), Error> {
        let p = &self.host.peripheral;
        let buffer = BUFFER.0.get() as u32;
        let words = 128 * count as u32;
        let multiple = count > 1;
        let command = data_command(write, multiple);
        p.mr.modify(|_, w| w.pdcmode().set_bit());
        unsafe {
            p.blkr.write_with_zero(|w| w.bits(512 << 16 | count as u32));
            if write {
                p.tncr.write_with_zero(|w| w.bits(0));
                p.tpr.write_with_zero(|w| w.bits(buffer));
                p.tcr.write_with_zero(|w| w.bits(words));
            } else {
                p.rncr.write_with_zero(|w| w.bits(0));
                p.rpr.write_with_zero(|w| w.bits(buffer));
                p.rcr.write_with_zero(|w| w.bits(words));
                cortex_m::asm::dmb();
                p.ptcr.write_with_zero(|w| w.rxten().set_bit());
            }
        }
        let errors = COMMAND_ERRORS | DATA_ERRORS;
        self.command(command, address, errors).await?;
        if write {
            compiler_fence(Ordering::SeqCst);
            cortex_m::asm::dmb();
            unsafe { p.ptcr.write_with_zero(|w| w.txten().set_bit()) };
        }
        let end = if write { ENDTX } else { ENDRX };
        self.wait(end | TRANSFER_DONE, DATA_ERRORS).await?;
        if multiple {
            self.command(12 | BUSY_RESPONSE | DATA_STOP, 0, errors)
                .await?;
        }
        if write || multiple {
            self.wait(NOT_BUSY | TRANSFER_DONE, DATA_ERRORS).await?;
        }
        if write {
            self.command(13 | SHORT_RESPONSE, card_address, COMMAND_ERRORS)
                .await?;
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
        self.read_blocks(block, core::slice::from_mut(data)).await
    }

    /// Write one 512-byte block and wait until the card finishes programming.
    /// A cancelled write can leave the target block partially written.
    pub async fn write_block(&mut self, block: u32, data: &Block) -> Result<(), Error> {
        self.write_blocks(block, core::slice::from_ref(data)).await
    }

    fn validate_span(&mut self, first: u32, count: usize) -> Result<(), Error> {
        if self.active {
            self.stop(true);
        }
        let last = last_block(first, count)?;
        self.host.block_address(last)?;
        Ok(())
    }

    /// Read consecutive blocks using bounded multi-block PDC requests.
    /// Earlier batches are retained if a later batch fails.
    pub async fn read_blocks(&mut self, mut first: u32, data: &mut [Block]) -> Result<(), Error> {
        if data.is_empty() {
            return Ok(());
        }
        self.validate_span(first, data.len())?;
        let mut batches = data.chunks_mut(BLOCKS_PER_TRANSFER).peekable();
        while let Some(batch) = batches.next() {
            let (address, card) = self.host.block_address(first)?;
            let mut guard = Transfer::new(self);
            guard
                .host
                .transfer(address, false, card.address, batch.len())
                .await?;
            guard.finish();
            unsafe {
                ptr::copy_nonoverlapping(BUFFER.0.get().cast(), batch.as_mut_ptr(), batch.len())
            };
            if batches.peek().is_some() {
                first += batch.len() as u32;
            }
        }
        Ok(())
    }

    /// Write consecutive blocks using bounded multi-block PDC requests.
    /// If cancelled, the active batch may be partially written.
    pub async fn write_blocks(&mut self, mut first: u32, data: &[Block]) -> Result<(), Error> {
        if data.is_empty() {
            return Ok(());
        }
        self.validate_span(first, data.len())?;
        let mut batches = data.chunks(BLOCKS_PER_TRANSFER).peekable();
        while let Some(batch) = batches.next() {
            let (address, card) = self.host.block_address(first)?;
            unsafe { ptr::copy_nonoverlapping(batch.as_ptr(), BUFFER.0.get().cast(), batch.len()) };
            let mut guard = Transfer::new(self);
            guard
                .host
                .transfer(address, true, card.address, batch.len())
                .await?;
            guard.finish();
            if batches.peek().is_some() {
                first += batch.len() as u32;
            }
        }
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

    #[test]
    fn validates_block_span_and_commands() {
        assert_eq!(last_block(u32::MAX, 1), Ok(u32::MAX));
        assert_eq!(last_block(u32::MAX, 2), Err(Error::OutOfRange));
        assert_eq!(last_block(42, 5), Ok(46));
        assert_eq!(
            data_command(false, false),
            17 | SHORT_RESPONSE | DATA_START | DATA_READ
        );
        assert_eq!(
            data_command(true, true),
            25 | SHORT_RESPONSE | DATA_START | DATA_MULTIPLE
        );
    }

    const RESPONSE_CRC_BIT: u32 = 1 << 18;
}
