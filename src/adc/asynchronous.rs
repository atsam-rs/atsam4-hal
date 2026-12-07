//! Interrupt-backed PDC acquisition for a configured SAM4S ADC.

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

use super::Adc;
use crate::pac::{Interrupt, ADC};

const MAX_CHANNELS: usize = 16;
const GOVRE: u32 = 1 << 25;
const ENDRX: u32 = 1 << 27;
const RXBUFF: u32 = 1 << 28;
const INTERRUPTS: u32 = GOVRE | ENDRX;
const STREAM_INTERRUPTS: u32 = INTERRUPTS | RXBUFF;
/// Maximum number of results in one PDC buffer.
pub const STREAM_BUFFER_SAMPLES: usize = 128;

static WAKER: Mutex<RefCell<Option<Waker>>> = Mutex::new(RefCell::new(None));

struct Buffer(UnsafeCell<[u16; MAX_CHANNELS]>);

// The ADC owner exclusively manages the buffer. The ISR only wakes it.
unsafe impl Sync for Buffer {}
static BUFFER: Buffer = Buffer(UnsafeCell::new([0; MAX_CHANNELS]));

struct StreamBuffers(UnsafeCell<[[u16; STREAM_BUFFER_SAMPLES]; 2]>);

// As with the one-shot buffer, the ADC token serializes CPU ownership.
unsafe impl Sync for StreamBuffers {}
static STREAM_BUFFERS: StreamBuffers =
    StreamBuffers(UnsafeCell::new([[0; STREAM_BUFFER_SAMPLES]; 2]));

/// The ADC accepts rising edges from the first Timer Counter block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimerTrigger {
    Channel0 = 1,
    Channel1 = 2,
    Channel2 = 3,
}

/// Continuous acquisition into two alternating PDC buffers.
pub struct TimerStream {
    owner: Option<AsyncAdc>,
    samples: usize,
    next: usize,
    failed: bool,
}

/// ADC scan errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The buffer is empty, too large, or does not hold whole scans.
    Length,
    /// The ADC or PDC ran ahead of the consumer.
    Overrun,
}

/// Route the ADC interrupt here while an async ADC owns the peripheral.
pub fn on_interrupt() {
    // ADC_ISR clears GOVRE on read. Let the future inspect it.
    unsafe {
        (*ADC::ptr())
            .idr
            .write_with_zero(|w| w.bits(STREAM_INTERRUPTS))
    };
    let waker = free(|cs| WAKER.borrow(cs).borrow_mut().take());
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// Async software-triggered ADC scans using the PDC.
pub struct AsyncAdc {
    adc: Adc,
    active: bool,
    interrupt: InterruptGuard,
}

struct InterruptGuard;

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        NVIC::mask(Interrupt::ADC);
        // A forgotten future can leave a finite scan running. Its DMA target
        // has static lifetime, so it may finish even after the owner is dropped.
        free(|cs| WAKER.borrow(cs).borrow_mut().take());
        NVIC::unpend(Interrupt::ADC);
    }
}

impl Adc {
    /// Convert an idle ADC to interrupt-driven software-triggered acquisition.
    /// Set up the channels, acquisition times, gain and calibration first.
    ///
    /// # Safety
    ///
    /// Bind the ADC interrupt to [`on_interrupt`] while the returned ADC is
    /// in use. This method takes ownership of the peripheral's IRQ enables.
    pub unsafe fn into_pdc_async(self) -> AsyncAdc {
        self.adc
            .mr
            .modify(|_, w| w.trgen().clear_bit().freerun().off());
        unsafe {
            self.adc.idr.write_with_zero(|w| w.bits(u32::MAX));
            self.adc.ptcr.write_with_zero(|w| w.rxtdis().set_bit());
        }
        NVIC::unpend(Interrupt::ADC);
        unsafe { NVIC::unmask(Interrupt::ADC) };
        AsyncAdc {
            adc: self,
            active: false,
            interrupt: InterruptGuard,
        }
    }
}

fn validate_length(enabled: u16, count: usize) -> Result<(), Error> {
    if count != 0 && count == enabled.count_ones() as usize {
        Ok(())
    } else {
        Err(Error::Length)
    }
}

fn scan_status(status: u32) -> Poll<Result<(), Error>> {
    if status & GOVRE != 0 {
        Poll::Ready(Err(Error::Overrun))
    } else if status & ENDRX != 0 {
        Poll::Ready(Ok(()))
    } else {
        Poll::Pending
    }
}

impl AsyncAdc {
    /// Arm both PDC buffers, then enable the selected TC0 TIOA trigger.
    ///
    /// Configure the timer channel in waveform mode. Each rising edge must
    /// be separated by more than the maximum ADC scan duration. Start the
    /// timer after this call if the trigger phase matters. The application
    /// must drain each buffer before the other buffer fills.
    pub async fn timer_stream(
        mut self,
        trigger: TimerTrigger,
        samples: usize,
    ) -> Result<TimerStream, Error> {
        let channels = self.adc.adc.chsr.read().bits().count_ones() as usize;
        validate_stream_length(channels, samples)?;
        if self.active {
            let _ = poll_fn(|cx| self.poll_scan(cx.waker())).await;
            self.finish();
        }
        let p = &self.adc.adc;
        for channel in &p.cdr {
            let _ = channel.read().bits();
        }
        let _ = p.lcdr.read().bits();
        let _ = p.isr.read().bits();
        unsafe {
            p.rpr.write_with_zero(|w| w.bits(stream_buffer(0) as u32));
            p.rcr.write_with_zero(|w| w.bits(samples as u32));
            p.rnpr.write_with_zero(|w| w.bits(stream_buffer(1) as u32));
            p.rncr.write_with_zero(|w| w.bits(samples as u32));
            cortex_m::asm::dmb();
            p.ptcr.write_with_zero(|w| w.rxten().set_bit());
            p.mr.modify(|r, w| w.bits((r.bits() & !0xf) | ((trigger as u32) << 1) | 1));
        }
        Ok(TimerStream {
            owner: Some(self),
            samples,
            next: 0,
            failed: false,
        })
    }

    fn poll_scan(&self, waker: &Waker) -> Poll<Result<(), Error>> {
        free(|cs| {
            let result = scan_status(self.adc.adc.isr.read().bits());
            if result.is_pending() {
                let mut slot = WAKER.borrow(cs).borrow_mut();
                if slot
                    .as_ref()
                    .is_none_or(|current| !current.will_wake(waker))
                {
                    *slot = Some(waker.clone());
                }
                unsafe { self.adc.adc.ier.write_with_zero(|w| w.bits(INTERRUPTS)) };
            }
            result
        })
    }

    fn finish(&mut self) {
        unsafe {
            self.adc.adc.idr.write_with_zero(|w| w.bits(INTERRUPTS));
            self.adc.adc.ptcr.write_with_zero(|w| w.rxtdis().set_bit());
        }
        cortex_m::asm::dsb();
        compiler_fence(Ordering::SeqCst);
        free(|cs| WAKER.borrow(cs).borrow_mut().take());
        self.active = false;
    }

    /// Read one sample per enabled channel in the configured sequence order.
    /// Channel tags are preserved if they were enabled on the blocking ADC.
    ///
    /// If cancelled, the ADC can finish that scan in its private buffer. The
    /// next call waits for it before starting a new scan.
    pub async fn read_sequence(&mut self, dest: &mut [u16]) -> Result<(), Error> {
        let enabled = self.adc.adc.chsr.read().bits() as u16;
        validate_length(enabled, dest.len())?;
        if self.active {
            let _ = poll_fn(|cx| self.poll_scan(cx.waker())).await;
            self.finish();
        }

        let buffer = BUFFER.0.get().cast::<u16>();
        // PDC reads LCDR, but channel-local ready flags are cleared by
        // reading CDRx. Clear both sets before starting the next scan.
        for channel in &self.adc.adc.cdr {
            let _ = channel.read().bits();
        }
        let _ = self.adc.adc.lcdr.read().bits();
        let _ = self.adc.adc.isr.read().bits();
        unsafe {
            self.adc.adc.rncr.write_with_zero(|w| w.bits(0));
            self.adc.adc.rpr.write_with_zero(|w| w.bits(buffer as u32));
            self.adc
                .adc
                .rcr
                .write_with_zero(|w| w.bits(dest.len() as u32));
            compiler_fence(Ordering::SeqCst);
            cortex_m::asm::dmb();
            self.adc.adc.ptcr.write_with_zero(|w| w.rxten().set_bit());
        }
        self.active = true;
        self.adc.start_conversion();

        let result = poll_fn(|cx| self.poll_scan(cx.waker())).await;
        self.finish();
        result?;
        // PDC is stopped and no other ADC owner can access this buffer.
        unsafe { ptr::copy_nonoverlapping(buffer, dest.as_mut_ptr(), dest.len()) };
        Ok(())
    }

    /// Drain any in-flight scan and return the configured blocking ADC.
    pub async fn into_blocking(mut self) -> Adc {
        if self.active {
            let _ = poll_fn(|cx| self.poll_scan(cx.waker())).await;
            self.finish();
        }
        drop(self.interrupt);
        self.adc
    }
}

fn stream_buffer(index: usize) -> *mut u16 {
    STREAM_BUFFERS
        .0
        .get()
        .cast::<u16>()
        .wrapping_add(index * STREAM_BUFFER_SAMPLES)
}

fn validate_stream_length(channels: usize, samples: usize) -> Result<(), Error> {
    if channels == 0
        || samples == 0
        || samples > STREAM_BUFFER_SAMPLES
        || !samples.is_multiple_of(channels)
    {
        Err(Error::Length)
    } else {
        Ok(())
    }
}

fn stream_status(status: u32) -> Poll<Result<(), Error>> {
    if status & RXBUFF != 0 {
        Poll::Ready(Err(Error::Overrun))
    } else {
        scan_status(status)
    }
}

impl TimerStream {
    fn stop_dma(&mut self) {
        if let Some(owner) = &mut self.owner {
            owner.adc.adc.mr.modify(|_, w| w.trgen().clear_bit());
            unsafe {
                owner
                    .adc
                    .adc
                    .idr
                    .write_with_zero(|w| w.bits(STREAM_INTERRUPTS))
            };
            owner.finish();
        }
    }

    /// Copy the completed frame and return its PDC slot to the producer.
    /// If both slots fill, sampling stops and the call reports an overrun.
    /// Cancelling this future leaves the stream active for the next call.
    pub async fn read(&mut self, dest: &mut [u16]) -> Result<(), Error> {
        if dest.len() != self.samples {
            return Err(Error::Length);
        }
        if self.failed {
            return Err(Error::Overrun);
        }
        let p = &self.owner.as_ref().unwrap().adc.adc;
        let result = poll_fn(|cx| {
            free(|cs| {
                let result = stream_status(p.isr.read().bits());
                if result.is_pending() {
                    *WAKER.borrow(cs).borrow_mut() = Some(cx.waker().clone());
                    unsafe { p.ier.write_with_zero(|w| w.bits(STREAM_INTERRUPTS)) };
                }
                result
            })
        })
        .await;
        let buffer = stream_buffer(self.next);
        if result.is_ok() {
            // This slot is no longer a DMA target until RNCR is reloaded.
            cortex_m::asm::dmb();
            compiler_fence(Ordering::SeqCst);
            unsafe { ptr::copy_nonoverlapping(buffer, dest.as_mut_ptr(), dest.len()) };
            if !matches!(stream_status(p.isr.read().bits()), Poll::Ready(Err(_))) {
                unsafe {
                    p.rnpr.write_with_zero(|w| w.bits(buffer as u32));
                    p.rncr.write_with_zero(|w| w.bits(self.samples as u32));
                }
                self.next ^= 1;
                return Ok(());
            }
        }
        self.stop_dma();
        self.failed = true;
        Err(Error::Overrun)
    }

    /// Recover the ADC. Stop the timer and allow the final scan to finish
    /// before calling this method.
    ///
    /// # Safety
    ///
    /// The selected trigger must be stopped and the ADC must be idle.
    pub unsafe fn into_adc(mut self) -> AsyncAdc {
        self.stop_dma();
        self.owner.take().unwrap()
    }
}

impl Drop for TimerStream {
    fn drop(&mut self) {
        self.stop_dma();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_exact_length_for_sparse_and_full_sequences() {
        assert_eq!(validate_length(0x8101, 3), Ok(()));
        assert_eq!(validate_length(u16::MAX, 16), Ok(()));
        assert_eq!(validate_length(0, 0), Err(Error::Length));
        assert_eq!(validate_length(1, 2), Err(Error::Length));
        assert_eq!(validate_length(3, 1), Err(Error::Length));
    }

    #[test]
    fn checks_whole_stream_frames_and_detects_a_starved_pdc() {
        assert_eq!(validate_stream_length(3, 126), Ok(()));
        assert_eq!(validate_stream_length(3, 128), Err(Error::Length));
        assert_eq!(validate_stream_length(1, 129), Err(Error::Length));
        assert_eq!(stream_status(ENDRX), Poll::Ready(Ok(())));
        assert_eq!(
            stream_status(ENDRX | RXBUFF),
            Poll::Ready(Err(Error::Overrun))
        );
    }

    #[test]
    fn treats_overrun_as_an_error_even_at_dma_completion() {
        assert_eq!(scan_status(0), Poll::Pending);
        assert_eq!(scan_status(ENDRX), Poll::Ready(Ok(())));
        assert_eq!(scan_status(GOVRE), Poll::Ready(Err(Error::Overrun)));
        assert_eq!(scan_status(ENDRX | GOVRE), Poll::Ready(Err(Error::Overrun)));
    }
}
