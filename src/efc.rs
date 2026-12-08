//! HAL interface to the Enhanced Embedded Flash Controller (EEFC) peripheral
//!
//! Loosely based off of <https://github.com/nrf-rs/nrf-hal/blob/master/nrf-hal-common/src/nvmc.rs>
//! Many of the functions are named the same as ASF (minus flash_) and should be mostly equivalent.

#[cfg(any(feature = "atsam4e", feature = "atsam4n"))]
use crate::pac::efc;

#[cfg(any(feature = "atsam4e", feature = "atsam4n"))]
use crate::pac::EFC;

#[cfg(feature = "atsam4s")]
use crate::pac::efc0 as efc;

#[cfg(feature = "atsam4s")]
use crate::pac::EFC0 as EFC;

#[cfg(feature = "atsam4sd")]
use crate::pac::EFC1;

use cortex_m::interrupt;
use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

// Common EEFC constants for sam4-hal
const FLASH_PAGE_SIZE: u32 = 512;
const USER_SIG_FLASH_SIZE: u32 = 512;
const FLASH_LOCK_REGION_SIZE: u32 = 8192;
const FLASH_READ_SIZE: u32 = 4;
// Programming an erased 64-bit word is the smallest supported partial write.
const FLASH_WRITE_SIZE: usize = 8;
const FLASH_ERASE_SIZE: usize = 8 * FLASH_PAGE_SIZE as usize;
const FLASH_SIZE: usize = FLASH_PARAMS.flash0_size as usize;
#[cfg(feature = "atsam4sd")]
const FLASH_CAPACITY: usize = FLASH_SIZE + FLASH_PARAMS.flash1_size as usize;
#[cfg(not(feature = "atsam4sd"))]
const FLASH_CAPACITY: usize = FLASH_SIZE;

struct FlashParameters {
    gpnvm_num_max: u8,
    flash0_addr: u32,
    flash0_size: u32,
    #[cfg(feature = "atsam4sd")]
    flash1_addr: u32,
    #[cfg(feature = "atsam4sd")]
    flash1_size: u32,
}

#[cfg(any(feature = "atsam4e8c", feature = "atsam4e8e"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00080000,
};

#[cfg(any(feature = "atsam4e16c", feature = "atsam4e16e"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00100000,
};

#[cfg(any(feature = "atsam4n8a", feature = "atsam4n8b", feature = "atsam4n8c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00080000,
};

#[cfg(any(feature = "atsam4n16b", feature = "atsam4n16c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00100000,
};

#[cfg(any(feature = "atsam4s2a", feature = "atsam4s2b", feature = "atsam4s2c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00020000,
};

#[cfg(any(feature = "atsam4s4a", feature = "atsam4s4b", feature = "atsam4s4c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00040000,
};

#[cfg(any(feature = "atsam4s8b", feature = "atsam4s8c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x0080000,
};

#[cfg(any(
    feature = "atsam4s16b",
    feature = "atsam4s16c",
    feature = "atsam4sa16b",
    feature = "atsam4sa16c"
))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 2,
    flash0_addr: 0x00400000,
    flash0_size: 0x00100000,
};

#[cfg(any(feature = "atsam4sd16b", feature = "atsam4sd16c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 3,
    flash0_addr: 0x00400000,
    flash0_size: 0x00080000,
    flash1_addr: 0x00480000,
    flash1_size: 0x00080000,
};

#[cfg(any(feature = "atsam4sd32b", feature = "atsam4sd32c"))]
const FLASH_PARAMS: FlashParameters = FlashParameters {
    gpnvm_num_max: 3,
    flash0_addr: 0x00400000,
    flash0_size: 0x00100000,
    flash1_addr: 0x00500000,
    flash1_size: 0x00100000,
};

// The controller cannot serve flash accesses until FRDY returns. Keep the
// complete command-and-poll sequence in SRAM, including in debug builds.
#[cfg(target_arch = "arm")]
#[inline(never)]
#[unsafe(link_section = ".data.ramfunc")]
unsafe fn efc_perform_fcr(efc: *const u32, command: u32) -> u32 {
    let status: u32;
    unsafe {
        core::arch::asm!(
            "str {command}, [{efc}, #4]",
            "2:",
            "ldr {status}, [{efc}, #8]",
            "tst {status}, #1",
            "beq 2b",
            "dsb",
            efc = in(reg) efc,
            command = in(reg) command,
            status = out(reg) status,
            options(nostack),
        );
    }
    status
}

#[cfg(not(target_arch = "arm"))]
unsafe fn efc_perform_fcr(_efc: *const u32, _command: u32) -> u32 {
    unreachable!("EEFC commands require an ATSAM4 target")
}

// While FRDY is low, flash exposes the special read window. Keep the
// entire transaction in SRAM, with no calls or data fetches from flash
// other than the requested words.
#[cfg(target_arch = "arm")]
#[inline(never)]
#[unsafe(link_section = ".data.ramfunc")]
unsafe fn efc_read_words(
    efc: *const u32,
    start_command: u32,
    stop_command: u32,
    destination: *mut u32,
    words: usize,
    source: *const u32,
) -> u32 {
    let status: u32;
    unsafe {
        core::arch::asm!(
            // Disable sequential read optimization for the special window.
            "ldr {saved_mode}, [{efc}]",
            "orr {scratch}, {saved_mode}, #0x10000",
            "str {scratch}, [{efc}]",
            "str {start_command}, [{efc}, #4]",
            "2:",
            "ldr {status}, [{efc}, #8]",
            "tst {status}, #1",
            "beq 3f",
            // A rejected start command leaves FRDY set. Return its error.
            "tst {status}, #0x0e",
            "bne 5f",
            "b 2b",
            "3:",
            "ldr {scratch}, [{source}], #4",
            "str {scratch}, [{destination}], #4",
            "subs {words}, #1",
            "bne 3b",
            "str {stop_command}, [{efc}, #4]",
            "4:",
            "ldr {status}, [{efc}, #8]",
            "tst {status}, #1",
            "beq 4b",
            "5:",
            "str {saved_mode}, [{efc}]",
            "dsb",
            efc = in(reg) efc,
            start_command = in(reg) start_command,
            stop_command = in(reg) stop_command,
            source = inout(reg) source => _,
            destination = inout(reg) destination => _,
            words = inout(reg) words => _,
            saved_mode = out(reg) _,
            scratch = out(reg) _,
            status = out(reg) status,
            options(nostack),
        );
    }
    status
}

#[cfg(not(target_arch = "arm"))]
unsafe fn efc_read_words(
    _efc: *const u32,
    _start_command: u32,
    _stop_command: u32,
    _destination: *mut u32,
    _words: usize,
    _source: *const u32,
) -> u32 {
    unreachable!("EEFC reads require an ATSAM4 target")
}

/// Interface to an EFC instance
///
/// NOR flash offsets are relative to the memory-mapped slice supplied at construction.
/// Provide a range reserved for storage in the linker script. Align the range to
/// 4 KiB erase blocks when it will be used with `NorFlash`.
///
/// NOR flash reads expose bytes in memory order. Writes must use erased 64-bit
/// units. Erase the affected blocks before writing an already programmed unit.
///
/// Example memory.x configuration (atsam4s8b)
/// ```
/// MEMORY
/// {
///   FLASH (rx) : ORIGIN = 0x00400000, LENGTH = 512K
///   RAM (xrw)  : ORIGIN = 0x20000000, LENGTH = 128K
///   CS0 (xrw)  : ORIGIN = 0x60000000, LENGTH = 16M
///   CS1 (xrw)  : ORIGIN = 0x61000000, LENGTH = 16M
///   CS2 (xrw)  : ORIGIN = 0x62000000, LENGTH = 16M
///   CS3 (xrw)  : ORIGIN = 0x63000000, LENGTH = 16M
/// }
///
/// _flash = ORIGIN(FLASH);
/// ```
///
/// ```rust
/// // 512K flash (unfortunately we need this at compile-time, not link time)
/// const FLASH_CONFIG_SIZE: usize = 524288 / core::mem::size_of::<u32>();
/// extern "C" {
///     #[link_name = "_flash"]
///     static mut FLASH_CONFIG: [u32; FLASH_CONFIG_SIZE];
/// }
///
/// use hal::efc::Efc;
/// use atsam4_hal::pac::Peripherals;
///
/// let peripherals = Peripherals::take().unwrap();
/// // Clock configuration will also do a small bit of the EFC init
/// let _clocks = ClockController::new(
///     peripherals.PMC,
///     &peripherals.SUPC,
///     &peripherals.EFC0,
///     MainClock::Crystal12Mhz,
///     SlowClock::RcOscillator32Khz,
/// );
///
/// // Setup efc driver
/// // FLASH_CONFIG indicates where the usable flash starts
/// let mut efc = Efc::new(peripherals.EFC0, unsafe { &mut FLASH_CONFIG });
///
/// // Retrieve the uid from the efc
/// let uid = efc.read_unique_id().unwrap();
///
/// // Erase user signature
/// efc.erase_user_signature().unwrap();
///
/// // Write to the user signature (max 512 bytes)
/// efc.write_user_signature(&[1,2,3]).unwrap();
///
/// // Read back the user signatfure
/// let mut sig: [u32; 3];
/// efc.read_user_signature(&mut sig, sig.len()).unwrap();
/// ```
pub struct Efc {
    #[cfg(any(feature = "atsam4e", feature = "atsam4n", feature = "atsam4s"))]
    efc: EFC,
    #[cfg(feature = "atsam4sd")]
    efc1: EFC1,
    storage: &'static mut [u32],
}

impl Efc {
    /// Takes ownership of the peripheral and storage area.
    ///
    /// The slice must point into the chip's physical flash mapping.
    #[cfg(any(
        feature = "atsam4e",
        feature = "atsam4n",
        feature = "atsam4s_",
        feature = "atsam4sa"
    ))]
    pub fn new(efc: EFC, storage: &'static mut [u32]) -> Efc {
        Self { efc, storage }
    }

    /// Takes ownership of the peripheral and storage area.
    ///
    /// The slice must point into the chip's physical flash mapping.
    #[cfg(feature = "atsam4sd")]
    pub fn new(efc0: EFC, efc1: EFC1, storage: &'static mut [u32]) -> Efc {
        Self {
            efc: efc0,
            efc1,
            storage,
        }
    }

    /// Consumes `self` and returns back the raw peripheral and associated storage
    #[cfg(not(feature = "atsam4sd"))]
    pub fn free(self) -> (EFC, &'static mut [u32]) {
        (self.efc, self.storage)
    }

    /// Consumes `self` and returns back the raw peripheral and associated storage
    #[cfg(feature = "atsam4sd")]
    pub fn free(self) -> (EFC, EFC1, &'static mut [u32]) {
        (self.efc, self.efc1, self.storage)
    }

    fn storage_start(&self) -> usize {
        self.storage.as_ptr() as usize
    }

    #[inline]
    fn wait_ready(&self) {
        while !self.efc.fsr.read().frdy().bit() {}
        #[cfg(feature = "atsam4sd")]
        while !self.efc1.fsr.read().frdy().bit() {}
    }

    /// Translate the given flash address to page and offset values
    /// Returns: (page, offset, bank)
    #[cfg(feature = "atsam4sd")]
    fn translate_address(&self, address: u32) -> Result<(u16, u16, u8), EfcError> {
        if !(FLASH_PARAMS.flash0_addr..=FLASH_PARAMS.flash1_addr + FLASH_PARAMS.flash1_size)
            .contains(&address)
        {
            return Err(EfcError::AddressBoundsError);
        }

        // Check if the bank swap gpnvm bit is set
        let gpnvm2 = self.is_gpnvm_set(2)?;
        Ok(dual_bank_address(address, gpnvm2))
    }

    /// Translate the given flash address to page and offset values
    /// Returns: (page, offset, bank)
    #[cfg(not(feature = "atsam4sd"))]
    fn translate_address(&self, address: u32) -> Result<(u16, u16, u8), EfcError> {
        if !(FLASH_PARAMS.flash0_addr..=FLASH_PARAMS.flash0_addr + FLASH_PARAMS.flash0_size)
            .contains(&address)
        {
            return Err(EfcError::AddressBoundsError);
        }

        let page = (address - FLASH_PARAMS.flash0_addr) / FLASH_PAGE_SIZE;
        let offset = (address - FLASH_PARAMS.flash0_addr) % FLASH_PAGE_SIZE;
        Ok((page as u16, offset as u16, 0))
    }

    /* XXX (HaaTa): Wasn't needed? Probably can just remove this
    /// Compute the address of a flash by the given page and offset
    #[cfg(feature = "atsam4sd")]
    fn compute_address(&self, bank: u8, page: u16, offset: u16) -> Result<u32, EfcError> {
        // Check if the bank swap gpnvm bit is set
        let gpnvm2 = self.is_gpnvm_set(2)?;

        // Determine the address
        Ok(if bank == 0 {
            if gpnvm2 {
                FLASH_PARAMS.flash1_addr + page * FLASH_PAGE_SIZE + offset
            } else {
                FLASH_PARAMS.flash0_addr + page * FLASH_PAGE_SIZE + offset
            }
        } else {
            if gpnvm2 {
                FLASH_PARAMS.flash0_addr + page * FLASH_PAGE_SIZE + offset
            } else {
                FLASH_PARAMS.flash1_addr + page * FLASH_PAGE_SIZE + offset
            }
        })
    }

    /// Compute the address of a flash by the given page and offset
    #[cfg(not(feature = "atsam4sd"))]
    fn compute_address(&self, _bank: u8, page: u16, offset: u16) -> Result<u32, EfcError> {
        Ok(FLASH_PARAMS.flash0_addr + page as u32 * FLASH_PAGE_SIZE + offset as u32)
    }
    */

    /// Compute the lock range associated with the given address range
    /// Returns: (actual_start, actual_end)
    fn compute_lock_range(&self, start: u32, end: u32) -> (u32, u32) {
        let actual_start = start - (start % FLASH_LOCK_REGION_SIZE);
        let actual_end = end - (end % FLASH_LOCK_REGION_SIZE) + FLASH_LOCK_REGION_SIZE - 1;
        (actual_start, actual_end)
    }

    /// Lock all the regions in the given address range.
    /// The actual lock range is reported through two output parameters.
    /// Returns: (actual_start, actual_end)
    pub fn lock(&self, start: u32, end: u32) -> Result<(u32, u32), EfcError> {
        let num_pages_in_region = (FLASH_LOCK_REGION_SIZE / FLASH_PAGE_SIZE) as u16;

        // Compute actual lock range
        let (actual_start, actual_end) = self.compute_lock_range(start, end);

        // Determine page numbers
        let (mut start_page, _, bank) = self.translate_address(actual_start)?;
        let (_, end_page, _) = self.translate_address(actual_end)?;

        // Lock computed pages
        while start_page < end_page {
            self.efc_perform_command(bank, efc::fcr::FCMD_AW::SLB, start_page)?;
            start_page += num_pages_in_region;
        }

        Ok((actual_start, actual_end))
    }

    /// Unlock all the regions in the given address range.
    /// The actual unlock range is reported through two output parameters.
    pub fn unlock(&self, start: u32, end: u32) -> Result<(u32, u32), EfcError> {
        let num_pages_in_region = (FLASH_LOCK_REGION_SIZE / FLASH_PAGE_SIZE) as u16;

        // Compute actual unlock range
        let (actual_start, actual_end) = self.compute_lock_range(start, end);

        // Determine page numbers
        let (mut start_page, _, bank) = self.translate_address(actual_start)?;
        let (_, end_page, _) = self.translate_address(actual_end)?;

        // Unlock computed pages
        while start_page < end_page {
            self.efc_perform_command(bank, efc::fcr::FCMD_AW::CLB, start_page)?;
            start_page += num_pages_in_region;
        }

        Ok((actual_start, actual_end))
    }

    /// Get the number of locked regions inside the given address range.
    pub fn is_locked(&self, start: u32, end: u32) -> Result<u32, EfcError> {
        if end < start
            || start < FLASH_PARAMS.flash0_addr
            || end > FLASH_PARAMS.flash0_addr + FLASH_PARAMS.flash0_size
        {
            return Err(EfcError::AddressBoundsError);
        }

        // Compute page numbers
        let (start_page, _, bank) = self.translate_address(start)?;
        let (_, end_page, _) = self.translate_address(end)?;

        // Compute region numbers
        let num_pages_in_region = FLASH_LOCK_REGION_SIZE / FLASH_PAGE_SIZE;
        let start_region = start_page as u32 / num_pages_in_region;
        let end_region = end_page as u32 / num_pages_in_region;

        // Retrieve lock status
        self.efc_perform_command(bank, efc::fcr::FCMD_AW::GLB, 0)?;

        // Skip unrequested regions (if necessary)
        let mut count = 0;
        let mut status = self.efc_get_result(bank);
        while count <= start_region && start_region < count + 32 {
            status = self.efc_get_result(bank);
            count += 32;
        }

        let mut bit = start_region - count;
        count = end_region - start_region + 1;
        let mut num_locked_regions = 0;

        while count > 0 {
            if status & (1 << bit) != 0 {
                num_locked_regions += 1;
            }

            count -= 1;
            bit += 1;
            if bit == 32 {
                status = self.efc_get_result(bank);
                bit = 0;
            }
        }

        Ok(num_locked_regions)
    }

    /// Set the given GPNVM bit
    pub fn set_gpnvm(&self, gpnvm: u8) -> Result<(), EfcError> {
        // Make sure this is a valid gpnvm bit
        if gpnvm >= FLASH_PARAMS.gpnvm_num_max {
            return Err(EfcError::InvalidGpnvmBitError);
        }

        // Check to see if the bit is already set
        if self.is_gpnvm_set(gpnvm)? {
            return Ok(());
        }

        // Attempt to set the bit
        self.efc_perform_command(0, efc::fcr::FCMD_AW::SGPB, gpnvm as u16)
    }

    /// Clear the given GPNVM bit
    pub fn clear_gpnvm(&self, gpnvm: u8) -> Result<(), EfcError> {
        // Make sure this is a valid gpnvm bit
        if gpnvm >= FLASH_PARAMS.gpnvm_num_max {
            return Err(EfcError::InvalidGpnvmBitError);
        }

        // Check to see if the bit is already clear
        if !self.is_gpnvm_set(gpnvm)? {
            return Ok(());
        }

        // Attempt to set the bit
        self.efc_perform_command(0, efc::fcr::FCMD_AW::CGPB, gpnvm as u16)
    }

    /// Check if the given GPNVM bit is set or not
    pub fn is_gpnvm_set(&self, gpnvm: u8) -> Result<bool, EfcError> {
        // Make sure this is a valid gpnvm bit
        if gpnvm >= FLASH_PARAMS.gpnvm_num_max {
            return Err(EfcError::InvalidGpnvmBitError);
        }

        // Retrieve bit status
        self.efc_perform_command(0, efc::fcr::FCMD_AW::GGPB, gpnvm as u16)?;
        let gpnvm_bits = self.efc_get_result(0);

        // Check bit
        Ok(gpnvm_bits & (1 << gpnvm) != 0)
    }

    /// Set security bit
    pub fn enable_security_bit(&self) -> Result<(), EfcError> {
        self.set_gpnvm(0)
    }

    /// Check if security bit is enabled
    pub fn is_security_bit_enabled(&self) -> Result<bool, EfcError> {
        self.is_gpnvm_set(0)
    }

    /// Read the flash unique ID.
    ///
    /// If the application enables CMCC, disable it before entering the flash
    /// read sequence so the special flash window cannot hit a cached code line.
    pub fn read_unique_id(&self) -> Result<[u32; 4], EfcError> {
        // Read into uid
        let mut uid: [u32; 4] = [0; 4];
        self.efc_perform_read_sequence(
            efc::fcr::FCMD_AW::STUI,
            efc::fcr::FCMD_AW::SPUI,
            &mut uid,
            4,
        )?;

        Ok(uid)
    }

    /// Read the flash user signature.
    ///
    /// If the application enables CMCC, disable it before entering the flash
    /// read sequence so the special flash window cannot hit a cached code line.
    pub fn read_user_signature(&self, data: &mut [u32], len: usize) -> Result<(), EfcError> {
        // Make sure we're only reading at most 512 bytes
        if len > USER_SIG_FLASH_SIZE as usize / core::mem::size_of::<u32>() {
            return Err(EfcError::InvalidUserSignatureSizeError);
        }

        // Read user signature into the buffer
        self.efc_perform_read_sequence(efc::fcr::FCMD_AW::STUS, efc::fcr::FCMD_AW::SPUS, data, len)
    }

    /// Write the flash user signature
    pub fn write_user_signature(&mut self, data: &[u32]) -> Result<(), EfcError> {
        // Make sure the signature does not exceed the max size
        if data.len() > USER_SIG_FLASH_SIZE as usize / core::mem::size_of::<u32>() {
            return Err(EfcError::InvalidUserSignatureSizeError);
        }

        let address = self.flash0_address()?;

        // Initialize the full bank-0 latch even when NOR storage uses a different region.
        let words = data.iter().copied().chain(core::iter::repeat(u32::MAX));
        for (index, word) in words.take(USER_SIG_FLASH_SIZE as usize / 4).enumerate() {
            unsafe { core::ptr::write_volatile((address as *mut u32).add(index), word) };
        }

        // Send the write signature command
        self.efc_perform_command(0, efc::fcr::FCMD_AW::WUS, 0)
    }

    /// Erase the flash user signature
    pub fn erase_user_signature(&self) -> Result<(), EfcError> {
        self.efc_perform_command(0, efc::fcr::FCMD_AW::EUS, 0)
    }

    /// Get result of last executed EFC command
    #[cfg(not(feature = "atsam4sd"))]
    fn efc_get_result(&self, _bank: u8) -> u32 {
        self.efc.frr.read().fvalue().bits()
    }

    /// Get result of last executed EFC command
    #[cfg(feature = "atsam4sd")]
    fn efc_get_result(&self, bank: u8) -> u32 {
        if bank == 0 {
            self.efc.frr.read().fvalue().bits()
        } else {
            self.efc1.frr.read().fvalue().bits()
        }
    }

    /// Perform the given command and wait until its completion (or an error).
    ///
    /// NOTE: Unique ID commands are not supported, use efc_perform_read_sequence.
    fn efc_perform_command(
        &self,
        bank: u8,
        command: efc::fcr::FCMD_AW,
        argument: u16,
    ) -> Result<(), EfcError> {
        // Unique ID commands are not supported
        match command {
            efc::fcr::FCMD_AW::STUI | efc::fcr::FCMD_AW::SPUI => {
                return Err(EfcError::UnsupportedCommandError);
            }
            _ => {}
        }

        self.efc_fcr_command(bank, command, argument)
    }

    /// Run a flash command with interrupts masked until the controller is ready.
    fn efc_fcr_command(
        &self,
        bank: u8,
        command: efc::fcr::FCMD_AW,
        argument: u16,
    ) -> Result<(), EfcError> {
        // Combine the write key, command argument, and opcode.
        let fcr_cmd: u32 = ((efc::fcr::FKEY_AW::PASSWD as u32) << 24)
            | ((argument as u32) << 8)
            | (command as u32);

        // Select the flash bank
        #[cfg(not(feature = "atsam4sd"))]
        let efc_ptr = {
            let _ = bank;
            EFC::PTR as *const _
        };
        #[cfg(feature = "atsam4sd")]
        let efc_ptr = if bank == 0 {
            EFC::PTR as *const _
        } else if bank == 1 {
            EFC1::PTR as *const _
        } else {
            return Err(EfcError::InvalidFlashBank);
        };

        // Force processor to flush any pending flash transactions
        cortex_m::asm::dsb();
        cortex_m::asm::isb();

        // Call RAM function
        let status = interrupt::free(|_| unsafe { efc_perform_fcr(efc_ptr, fcr_cmd) });

        Self::check_status(status)
    }

    fn check_status(status: u32) -> Result<(), EfcError> {
        if status & (1 << 1) != 0 {
            Err(EfcError::CommandError)
        } else if status & (1 << 2) != 0 {
            Err(EfcError::LockError)
        } else if status & (1 << 3) != 0 {
            Err(EfcError::FlashError)
        } else {
            Ok(())
        }
    }

    // This is the logical address of the physical plane attached to EFC0.
    fn flash0_address(&self) -> Result<u32, EfcError> {
        #[cfg(feature = "atsam4sd")]
        if self.is_gpnvm_set(2)? {
            return Ok(FLASH_PARAMS.flash1_addr);
        }
        Ok(FLASH_PARAMS.flash0_addr)
    }

    /// Read the unique ID or user signature from the bank-zero controller.
    fn efc_perform_read_sequence(
        &self,
        start_cmd: efc::fcr::FCMD_AW,
        stop_cmd: efc::fcr::FCMD_AW,
        words: &mut [u32],
        len: usize,
    ) -> Result<(), EfcError> {
        if words.len() < len {
            return Err(EfcError::InvalidBufferSizeError);
        }
        if len == 0 {
            return Ok(());
        }

        let address = self.flash0_address()?;
        let key = (efc::fcr::FKEY_AW::PASSWD as u32) << 24;
        let status = interrupt::free(|_| {
            cortex_m::asm::dsb();
            cortex_m::asm::isb();
            // The count is nonzero and bounded by the destination slice.
            unsafe {
                efc_read_words(
                    EFC::PTR as *const _,
                    key | start_cmd as u32,
                    key | stop_cmd as u32,
                    words.as_mut_ptr(),
                    len,
                    address as *const u32,
                )
            }
        });
        Self::check_status(status)
    }
}

impl ErrorType for Efc {
    type Error = EfcError;
}

#[cfg(feature = "atsam4sd")]
fn dual_bank_address(address: u32, swapped: bool) -> (u16, u16, u8) {
    let (offset, high_bank) = if address >= FLASH_PARAMS.flash1_addr {
        (address - FLASH_PARAMS.flash1_addr, true)
    } else {
        (address - FLASH_PARAMS.flash0_addr, false)
    };
    (
        (offset / FLASH_PAGE_SIZE) as u16,
        (offset % FLASH_PAGE_SIZE) as u16,
        u8::from(high_bank ^ swapped),
    )
}

fn storage_capacity(start: usize, len: usize) -> usize {
    let flash_start = FLASH_PARAMS.flash0_addr as usize;
    let flash_end = flash_start + FLASH_CAPACITY;
    if (flash_start..flash_end).contains(&start) {
        len.min(flash_end - start)
    } else {
        0
    }
}

fn checked_offset(
    base: usize,
    capacity: usize,
    offset: u32,
    len: usize,
    alignment: usize,
) -> Result<usize, EfcError> {
    let offset = offset as usize;
    if offset > capacity || len > capacity - offset {
        return Err(EfcError::AddressBoundsError);
    }
    if !offset.is_multiple_of(alignment) || !base.is_multiple_of(alignment) {
        return Err(EfcError::Unaligned);
    }
    Ok(offset)
}

fn page_chunk(address: usize, remaining: usize) -> (usize, usize) {
    let in_page = address % FLASH_PAGE_SIZE as usize;
    (in_page, remaining.min(FLASH_PAGE_SIZE as usize - in_page))
}

fn latch_words(in_page: usize, data: &[u8]) -> impl Iterator<Item = u32> + '_ {
    let data = data
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes);
    core::iter::repeat_n(u32::MAX, in_page / 4)
        .chain(data)
        .chain(core::iter::repeat(u32::MAX))
        .take(FLASH_PAGE_SIZE as usize / 4)
}

impl ReadNorFlash for Efc {
    const READ_SIZE: usize = FLASH_READ_SIZE as usize;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let offset = checked_offset(
            self.storage_start(),
            self.capacity(),
            offset,
            bytes.len(),
            Self::READ_SIZE,
        )?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.wait_ready();
        for (source, dest) in self.storage[offset / Self::READ_SIZE..]
            .iter()
            .zip(bytes.chunks_mut(Self::READ_SIZE))
        {
            // The controller exposes flash as little-endian memory-mapped words.
            let word = unsafe { core::ptr::read_volatile(source) }.to_le_bytes();
            dest.copy_from_slice(&word[..dest.len()]);
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        storage_capacity(self.storage_start(), core::mem::size_of_val(self.storage))
    }
}

impl NorFlash for Efc {
    const WRITE_SIZE: usize = FLASH_WRITE_SIZE;
    const ERASE_SIZE: usize = FLASH_ERASE_SIZE;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        let len = to.checked_sub(from).ok_or(EfcError::AddressBoundsError)? as usize;
        let base = self.storage_start();
        let from = checked_offset(base, self.capacity(), from, len, Self::ERASE_SIZE)?;
        if !len.is_multiple_of(Self::ERASE_SIZE) {
            return Err(EfcError::Unaligned);
        }
        for offset in (from..from + len).step_by(Self::ERASE_SIZE) {
            let (page, _, bank) = self.translate_address((base + offset) as u32)?;
            // FARG[1:0] = 1 selects eight pages. The first page is eight-page aligned.
            self.efc_perform_command(bank, efc::fcr::FCMD_AW::EPA, page | 1)?;
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, mut bytes: &[u8]) -> Result<(), Self::Error> {
        let base = self.storage_start();
        let offset = checked_offset(base, self.capacity(), offset, bytes.len(), Self::WRITE_SIZE)?;
        if !bytes.len().is_multiple_of(Self::WRITE_SIZE) {
            return Err(EfcError::Unaligned);
        }

        let mut address = base + offset;
        while !bytes.is_empty() {
            let (in_page, count) = page_chunk(address, bytes.len());
            let page_start = address - in_page;
            let (page, _, bank) = self.translate_address(address as u32)?;
            let (data, rest) = bytes.split_at(count);
            // The latch starts undefined after power-up. Initialize it in
            // address order and leave unrelated flash bits alone with all ones.
            for (index, word) in latch_words(in_page, data).enumerate() {
                let destination = (page_start as *mut u32).wrapping_add(index);
                // A volatile 32-bit write to the physical flash mapping loads
                // the latch, and the command below commits the selected page.
                unsafe { core::ptr::write_volatile(destination, word) };
            }
            self.efc_perform_command(bank, efc::fcr::FCMD_AW::WP, page)?;
            address += count;
            bytes = rest;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_is_bounded_by_slice_and_flash_mapping() {
        let base = FLASH_PARAMS.flash0_addr as usize;
        assert_eq!(storage_capacity(base, usize::MAX), FLASH_CAPACITY);
        assert_eq!(
            storage_capacity(base + FLASH_ERASE_SIZE, FLASH_ERASE_SIZE),
            FLASH_ERASE_SIZE
        );
        assert_eq!(
            storage_capacity(base + FLASH_CAPACITY - FLASH_ERASE_SIZE, usize::MAX),
            FLASH_ERASE_SIZE
        );
        assert_eq!(storage_capacity(base - 4, FLASH_CAPACITY), 0);
    }

    #[test]
    fn offsets_and_exclusive_end_are_checked_without_overflow() {
        let base = FLASH_PARAMS.flash0_addr as usize;
        let size = FLASH_ERASE_SIZE;
        assert_eq!(checked_offset(base, size, 8, 16, 8).unwrap(), 8);
        assert_eq!(
            checked_offset(base, size, size as u32 - 4, 4, 4).unwrap(),
            size - 4
        );
        assert_eq!(checked_offset(base, size, size as u32, 0, 8).unwrap(), size);
        assert!(matches!(
            checked_offset(base, size, 8, usize::MAX, 8),
            Err(EfcError::AddressBoundsError)
        ));
        assert!(matches!(
            checked_offset(base, size, size as u32, 4, 4),
            Err(EfcError::AddressBoundsError)
        ));
        assert!(matches!(
            checked_offset(base, size, 4, 8, 8),
            Err(EfcError::Unaligned)
        ));
        assert!(matches!(
            checked_offset(base + 4, size, 0, size, size),
            Err(EfcError::Unaligned)
        ));
    }

    #[test]
    fn partial_page_fills_untouched_words_and_preserves_byte_order() {
        let mut words = latch_words(8, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(words.next(), Some(u32::MAX));
        assert_eq!(words.next(), Some(u32::MAX));
        assert_eq!(words.next(), Some(0x0403_0201));
        assert_eq!(words.next(), Some(0x0807_0605));
        assert_eq!(words.count(), FLASH_PAGE_SIZE as usize / 4 - 4);
        assert_eq!(latch_words(8, &[0; 8]).last(), Some(u32::MAX));
    }

    #[cfg(feature = "atsam4sd")]
    #[test]
    fn dual_bank_mapping_uses_exchanged_controller_when_swapped() {
        let boundary = FLASH_PARAMS.flash1_addr;
        assert_eq!(dual_bank_address(boundary, false), (0, 0, 1));
        assert_eq!(dual_bank_address(boundary, true), (0, 0, 0));
        assert_eq!(
            dual_bank_address(boundary - 8, true),
            (
                (FLASH_PARAMS.flash0_size / FLASH_PAGE_SIZE - 1) as u16,
                504,
                1
            ),
        );
    }

    #[test]
    fn writes_are_split_at_page_and_bank_boundaries() {
        let page = FLASH_PAGE_SIZE as usize;
        let base = FLASH_PARAMS.flash0_addr as usize;
        let last_in_bank = base + FLASH_SIZE - 8;
        assert_eq!(page_chunk(last_in_bank, page + 24), (page - 8, 8));
        assert_eq!(page_chunk(last_in_bank + 8, page + 16), (0, page));
        assert_eq!(page_chunk(last_in_bank + 8 + page, 16), (0, 16));
        assert_eq!(page_chunk(base + 16, 8), (16, 8));
    }
}

#[derive(Debug, defmt::Format)]
pub enum EfcError {
    /// An operation was attempted on an unaligned boundary
    Unaligned,
    /// Bad keyword has been written to the EEFC_FCR register
    CommandError,
    /// Attempted write to a locked page, must be unlocked first to succeed
    LockError,
    /// WriteVerify test of flash memory has failed (possibly EraseVerify)
    FlashError,
    /// Address outside of flash region bounds
    AddressBoundsError,
    /// Unsupported command FMD key for given function
    UnsupportedCommandError,
    /// Invalid GPNVM bit
    InvalidGpnvmBitError,
    /// Invalid buffer sizef
    InvalidBufferSizeError,
    /// Invalid UserSignature size
    InvalidUserSignatureSizeError,
    /// Not within page bounds
    NotWithinFlashPageBoundsError,
    /// Invalid flash bank
    InvalidFlashBank,
}

impl NorFlashError for EfcError {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            EfcError::AddressBoundsError => NorFlashErrorKind::OutOfBounds,
            EfcError::CommandError => NorFlashErrorKind::Other,
            EfcError::FlashError => NorFlashErrorKind::Other,
            EfcError::InvalidBufferSizeError => NorFlashErrorKind::Other,
            EfcError::InvalidFlashBank => NorFlashErrorKind::Other,
            EfcError::InvalidGpnvmBitError => NorFlashErrorKind::Other,
            EfcError::InvalidUserSignatureSizeError => NorFlashErrorKind::Other,
            EfcError::LockError => NorFlashErrorKind::Other,
            EfcError::NotWithinFlashPageBoundsError => NorFlashErrorKind::Other,
            EfcError::Unaligned => NorFlashErrorKind::NotAligned,
            EfcError::UnsupportedCommandError => NorFlashErrorKind::Other,
        }
    }
}
