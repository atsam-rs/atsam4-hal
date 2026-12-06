//! Interrupt-driven SPI master with PDC for fixed-select, 8-bit transfers.
//!
//! Configure the clock and chip select on the blocking master before conversion.
//! For GPIO-managed chip selects, leave the hardware NPCS pin unmuxed.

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
use embedded_hal_async::spi::{ErrorType, SpiBus};

use super::{Error, SpiMaster, SpiU8};
use crate::pac::{Interrupt, SPI};

const CHUNK_SIZE: usize = 256;
const RDRF: u32 = 1;
const MODF: u32 = 1 << 2;
const OVRES: u32 = 1 << 3;
const ENDRX: u32 = 1 << 4;
const ENDTX: u32 = 1 << 5;
const TXEMPTY: u32 = 1 << 9;
const SPIENS: u32 = 1 << 16;
const ERRORS: u32 = MODF | OVRES;
const ALL_INTERRUPTS: u32 = u32::MAX;
const PDC_ENABLE: u32 = (1 << 8) | 1;
const PDC_DISABLE: u32 = (1 << 9) | (1 << 1);

struct Buffers {
    tx: UnsafeCell<[u8; CHUNK_SIZE]>,
    rx: UnsafeCell<[u8; CHUNK_SIZE]>,
}

// Access is exclusive to the owner of SPI. The handler only wakes that owner.
// The PDC never has access to any application buffer.
unsafe impl Sync for Buffers {}

static BUFFERS: Buffers = Buffers {
    tx: UnsafeCell::new([0; CHUNK_SIZE]),
    rx: UnsafeCell::new([0; CHUNK_SIZE]),
};
static WAKER: Mutex<RefCell<Option<Waker>>> = Mutex::new(RefCell::new(None));

/// Route the SPI interrupt here while an async SPI master owns the peripheral.
pub fn on_spi_interrupt() {
    // Reading SR here would consume MODF and OVRES before the future sees them.
    unsafe {
        (*SPI::ptr())
            .idr
            .write_with_zero(|w| w.bits(ALL_INTERRUPTS))
    };
    let waker = free(|cs| WAKER.borrow(cs).borrow_mut().take());
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// A PDC-backed 8-bit SPI bus. GPIO chip-select timing can be handled by an
/// async SPI device wrapper. Dropping a pending operation drains the words
/// already accepted by the transmitter.
pub struct AsyncSpi {
    master: SpiMaster<SpiU8>,
}

/// The configured blocking SPI master cannot use 8-bit fixed-select DMA.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    /// The master uses variable peripheral select.
    VariableSelect,
    /// No peripheral is selected.
    NoChipSelect,
    /// The selected peripheral is configured for wider frames.
    FrameWidth,
    /// Configure a clock divider on the selected peripheral before conversion.
    MissingClockDivider,
}

impl SpiMaster<SpiU8> {
    /// Convert a fixed-select master whose current CSR is configured for eight bits.
    ///
    /// # Safety
    ///
    /// Route the SPI interrupt to this module's handler for the entire lifetime
    /// of the returned driver. This method enables the NVIC line.
    pub unsafe fn into_pdc_async(self) -> Result<AsyncSpi, (Self, ConfigError)> {
        let mode = self.spi.mr.read();
        if mode.ps().bit() {
            return Err((self, ConfigError::VariableSelect));
        }
        let pcs = mode.pcs().bits();
        if pcs == 0xf {
            return Err((self, ConfigError::NoChipSelect));
        }
        let cs = (!pcs & 0xf).trailing_zeros() as usize;
        let settings = self.spi.csr[cs].read();
        if settings.bits_().bits() != 0 {
            return Err((self, ConfigError::FrameWidth));
        }
        if settings.scbr().bits() == 0 {
            return Err((self, ConfigError::MissingClockDivider));
        }

        let bus = AsyncSpi { master: self };
        bus.stop();
        NVIC::unpend(Interrupt::SPI);
        unsafe { NVIC::unmask(Interrupt::SPI) };
        Ok(bus)
    }
}

impl AsyncSpi {
    /// Return the configured blocking master.
    pub fn into_blocking(self) -> SpiMaster<SpiU8> {
        self.stop();
        NVIC::mask(Interrupt::SPI);
        NVIC::unpend(Interrupt::SPI);
        self.master
    }

    fn disable_interrupts(&self) {
        unsafe {
            self.master
                .spi
                .idr
                .write_with_zero(|w| w.bits(ALL_INTERRUPTS))
        };
        free(|cs| WAKER.borrow(cs).borrow_mut().take());
    }

    fn stop(&self) {
        self.disable_interrupts();
        let spi = &self.master.spi;
        unsafe { spi.ptcr.write_with_zero(|w| w.bits(PDC_DISABLE)) };
        cortex_m::asm::dsb();
        compiler_fence(Ordering::SeqCst);

        // PDC can have filled TDR just before being disabled. Drain RDR while
        // waiting for the shifter so WDRBT cannot stall the final frame.
        loop {
            let status = spi.sr.read().bits();
            if status & RDRF != 0 {
                let _ = spi.rdr.read().bits();
            }
            if status & TXEMPTY != 0 || status & SPIENS == 0 {
                break;
            }
        }
    }

    async fn wait(&self, mask: u32) -> Result<(), Error> {
        poll_fn(|cx| {
            free(|cs| {
                let spi = &self.master.spi;
                let status = spi.sr.read().bits();
                if let Err(error) = check_status(status) {
                    return Poll::Ready(Err(error));
                }
                if status & mask == mask {
                    return Poll::Ready(Ok(()));
                }
                let mut waker = WAKER.borrow(cs).borrow_mut();
                if waker.as_ref().is_none_or(|w| !w.will_wake(cx.waker())) {
                    *waker = Some(cx.waker().clone());
                }
                unsafe {
                    spi.ier
                        .write_with_zero(|w| w.bits((mask & !status) | ERRORS))
                };
                Poll::Pending
            })
        })
        .await
    }

    async fn exchange(&mut self, chunk: Chunk<'_>) -> Result<(), Error> {
        let len = chunk.len();
        let tx = BUFFERS.tx.get().cast::<u8>();
        let rx = BUFFERS.rx.get().cast::<u8>();
        // Exclusive SPI ownership, with both PDC channels stopped by the caller
        // or previous chunk. Only these private buffers are exposed to the PDC.
        unsafe { fill_tx(core::slice::from_raw_parts_mut(tx, len), chunk.source()) };

        let guard = Transfer(self);
        let spi = &guard.0.master.spi;
        check_status(spi.sr.read().bits())?;
        unsafe {
            spi.rncr.write_with_zero(|w| w.bits(0));
            spi.tncr.write_with_zero(|w| w.bits(0));
            spi.rpr.write_with_zero(|w| w.bits(rx as u32));
            spi.tpr.write_with_zero(|w| w.bits(tx as u32));
            spi.rcr.write_with_zero(|w| w.bits(len as u32));
            spi.tcr.write_with_zero(|w| w.bits(len as u32));
            compiler_fence(Ordering::SeqCst);
            cortex_m::asm::dmb();
            spi.ptcr.write_with_zero(|w| w.bits(PDC_ENABLE));
        }

        // Both PDC counters have reached zero when this wait completes.
        guard.0.wait(ENDRX | ENDTX).await?;
        unsafe { spi.ptcr.write_with_zero(|w| w.bits(PDC_DISABLE)) };
        cortex_m::asm::dsb();
        compiler_fence(Ordering::SeqCst);
        guard.0.disable_interrupts();
        let dest = chunk.destination();
        unsafe { ptr::copy_nonoverlapping(rx, dest.as_mut_ptr(), dest.len()) };
        // The successful path has released DMA and acknowledged the interrupt.
        core::mem::forget(guard);
        Ok(())
    }
}

// A pending exchange can be dropped at any await point. The caller also
// recovers at operation entry in case its previous future was forgotten.
struct Transfer<'a>(&'a AsyncSpi);

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

struct Flush<'a>(&'a AsyncSpi);

impl Drop for Flush<'_> {
    fn drop(&mut self) {
        self.0.disable_interrupts();
    }
}

enum Chunk<'a> {
    Split(&'a mut [u8], &'a [u8]),
    InPlace(&'a mut [u8]),
}

impl<'a> Chunk<'a> {
    fn len(&self) -> usize {
        match self {
            Self::Split(read, write) => read.len().max(write.len()),
            Self::InPlace(words) => words.len(),
        }
    }

    fn source(&self) -> &[u8] {
        match self {
            Self::Split(_, write) => write,
            Self::InPlace(words) => words,
        }
    }

    fn destination(self) -> &'a mut [u8] {
        match self {
            Self::Split(read, _) | Self::InPlace(read) => read,
        }
    }
}

fn fill_tx(tx: &mut [u8], source: &[u8]) {
    let (data, padding) = tx.split_at_mut(source.len());
    data.copy_from_slice(source);
    padding.fill(0);
}

fn check_status(status: u32) -> Result<(), Error> {
    if status & MODF != 0 {
        Err(Error::ModeFault)
    } else if status & OVRES != 0 {
        Err(Error::Overrun)
    } else if status & SPIENS == 0 {
        Err(Error::SpiDisabled)
    } else {
        Ok(())
    }
}

impl ErrorType for AsyncSpi {
    type Error = Error;
}

impl SpiBus<u8> for AsyncSpi {
    async fn read(&mut self, words: &mut [u8]) -> Result<(), Error> {
        self.transfer(words, &[]).await
    }

    async fn write(&mut self, words: &[u8]) -> Result<(), Error> {
        self.transfer(&mut [], words).await
    }

    async fn transfer(&mut self, mut read: &mut [u8], mut write: &[u8]) -> Result<(), Error> {
        self.stop();
        while !read.is_empty() || !write.is_empty() {
            let (rx, next_rx) = read.split_at_mut(read.len().min(CHUNK_SIZE));
            let (tx, next_tx) = write.split_at(write.len().min(CHUNK_SIZE));
            self.exchange(Chunk::Split(rx, tx)).await?;
            read = next_rx;
            write = next_tx;
        }
        Ok(())
    }

    async fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Error> {
        self.stop();
        for words in words.chunks_mut(CHUNK_SIZE) {
            self.exchange(Chunk::InPlace(words)).await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), Error> {
        let guard = Flush(self);
        self.wait(TXEMPTY).await?;
        drop(guard);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asymmetric_transfer_pads_clock_words() {
        let mut dest = [0xff; 5];
        let chunk = Chunk::Split(&mut dest, &[1, 2, 3]);
        assert_eq!(chunk.len(), 5);
        let mut tx = [0xff; 5];
        fill_tx(&mut tx, chunk.source());
        assert_eq!(tx, [1, 2, 3, 0, 0]);
        assert_eq!(chunk.destination().len(), 5);
    }

    #[test]
    fn writes_clock_every_word_and_in_place_uses_same_length() {
        assert_eq!(Chunk::Split(&mut [0], &[1, 2, 3]).len(), 3);
        let mut words = [8, 9, 10];
        let chunk = Chunk::InPlace(&mut words);
        let mut tx = [0; 3];
        fill_tx(&mut tx, chunk.source());
        assert_eq!(chunk.destination(), tx);
    }

    #[test]
    fn maps_controller_errors_before_completion() {
        assert_eq!(check_status(SPIENS | TXEMPTY), Ok(()));
        assert_eq!(check_status(MODF | TXEMPTY), Err(Error::ModeFault));
        assert_eq!(check_status(SPIENS | OVRES | ENDRX), Err(Error::Overrun));
        assert_eq!(check_status(TXEMPTY), Err(Error::SpiDisabled));
    }
}
