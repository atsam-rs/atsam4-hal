//! SAM4E 10/100 Ethernet MAC with MII, a DMA receive ring, and Clause 22 MDIO.

use core::{
    cell::UnsafeCell,
    ptr::{self, read_volatile, write_volatile},
    sync::atomic::{compiler_fence, Ordering},
};

use crate::{
    clock::{Enabled, GmacClock},
    pac::GMAC,
};

const BUFFER_BYTES: usize = 1536;
const RX_COUNT: usize = 4;
const RX_OWNED: u32 = 1;
const RX_WRAP: u32 = 2;
const RX_FRAME: u32 = (1 << 14) | (1 << 15);
const TX_USED: u32 = 1 << 31;
const TX_WRAP: u32 = 1 << 30;
const TX_LAST: u32 = 1 << 15;
const TX_ERRORS: u32 = 0xf << 26;
const MANAGEMENT: u32 = 1 << 4;
const RECEIVE_ENABLED: u32 = MANAGEMENT | (1 << 2);
const NETWORK_ENABLED: u32 = RECEIVE_ENABLED | (1 << 3);

#[repr(C, align(8))]
struct Memory {
    rx_descriptors: [[u32; 2]; RX_COUNT],
    tx_descriptors: [[u32; 2]; 2],
    rx: [[u8; BUFFER_BYTES]; RX_COUNT],
    tx: [u8; BUFFER_BYTES],
}

struct Buffers(UnsafeCell<Memory>);

// The GMAC PAC token provides exclusive CPU access. Volatile descriptor
// accesses and barriers synchronize transfer of buffer ownership with DMA.
unsafe impl Sync for Buffers {}
static BUFFERS: Buffers = Buffers(UnsafeCell::new(Memory {
    rx_descriptors: [[0; 2]; RX_COUNT],
    tx_descriptors: [[0; 2]; 2],
    rx: [[0; BUFFER_BYTES]; RX_COUNT],
    tx: [0; BUFFER_BYTES],
}));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidClock,
    InvalidAddress,
    InvalidFrame,
    BufferTooSmall,
    PhyTimeout,
    LinkDown,
    Transmit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Link {
    pub hundred_mbit: bool,
    pub full_duplex: bool,
}

fn mdc_clock(master_hz: u32) -> Result<u8, Error> {
    [8, 16, 32, 48, 64, 96]
        .iter()
        .position(|divisor| master_hz <= 2_500_000 * divisor)
        .map(|index| index as u8)
        .ok_or(Error::InvalidClock)
}

fn phy_command(phy: u8, register: u8, write: Option<u16>) -> Result<u32, Error> {
    if phy >= 32 || register >= 32 {
        return Err(Error::InvalidAddress);
    }
    let op = if write.is_some() { 1 } else { 2 };
    Ok(1 << 30
        | op << 28
        | u32::from(phy) << 23
        | u32::from(register) << 18
        | 2 << 16
        | u32::from(write.unwrap_or(0)))
}

fn ksz8081_link(status: u16) -> Option<Link> {
    let mode = status & 7;
    if status & (1 << 8) == 0 || !matches!(mode, 1 | 2 | 5 | 6) {
        return None;
    }
    Some(Link {
        hundred_mbit: mode & 2 != 0,
        full_duplex: mode & 4 != 0,
    })
}

/// Owns the MAC and the caller's collection of muxed MII pins.
pub struct Gmac<P> {
    peripheral: GMAC,
    pins: P,
    rx_index: usize,
}

fn publish() {
    compiler_fence(Ordering::SeqCst);
    cortex_m::asm::dmb();
}

fn acquire() {
    cortex_m::asm::dmb();
    compiler_fence(Ordering::SeqCst);
}

impl<P> Gmac<P> {
    /// Initialize the MAC and MDIO bus. Pass the board's configured MII
    /// pins and its assigned unicast address. Call `set_link` when the
    /// PHY has negotiated the speed and duplex mode.
    pub fn new(
        peripheral: GMAC,
        clock: GmacClock<Enabled>,
        pins: P,
        mac: [u8; 6],
    ) -> Result<Self, Error> {
        if mac == [0; 6] || mac[0] & 1 != 0 {
            return Err(Error::InvalidAddress);
        }
        let divider = mdc_clock(clock.frequency().raw())?;
        let mem = BUFFERS.0.get();
        unsafe {
            peripheral.ncr.write_with_zero(|w| w.bits(0));
            while peripheral.tsr.read().txgo().bit() {}
            cortex_m::asm::dsb();
            peripheral.idr.write_with_zero(|w| w.bits(u32::MAX));
            peripheral.ur.write_with_zero(|w| w.mii().set_bit());
            peripheral
                .ncfgr
                .write_with_zero(|w| w.rfcs().set_bit().maxfs().set_bit().clk().bits(divider));
            peripheral
                .dcfgr
                .write_with_zero(|w| w.fbldo().incr4().drbs().bits((BUFFER_BYTES / 64) as u8));
            peripheral
                .sab1
                .write_with_zero(|w| w.bits(u32::from_le_bytes(mac[..4].try_into().unwrap())));
            peripheral
                .sat1
                .write_with_zero(|w| w.bits(u32::from(u16::from_le_bytes([mac[4], mac[5]]))));

            let rx_list = ptr::addr_of_mut!((*mem).rx_descriptors).cast::<[u32; 2]>();
            for index in 0..RX_COUNT {
                let desc = rx_list.add(index);
                let address = ptr::addr_of_mut!((*mem).rx)
                    .cast::<[u8; BUFFER_BYTES]>()
                    .add(index) as u32;
                let wrap = if index == RX_COUNT - 1 { RX_WRAP } else { 0 };
                write_volatile(desc, [address | wrap, 0]);
            }
            let tx = ptr::addr_of_mut!((*mem).tx_descriptors).cast::<[u32; 2]>();
            write_volatile(tx, [ptr::addr_of_mut!((*mem).tx) as u32, TX_USED]);
            // The DMA can prefetch descriptors before it reports completion.
            // A permanently used entry stops it from reading the frame twice.
            write_volatile(tx.add(1), [0, TX_USED | TX_WRAP]);
            publish();
            peripheral.rbqb.write_with_zero(|w| w.bits(rx_list as u32));
            peripheral.tbqb.write_with_zero(|w| w.bits(tx as u32));
            peripheral.ncr.write_with_zero(|w| w.bits(MANAGEMENT));
        }
        Ok(Self {
            peripheral,
            pins,
            rx_index: 0,
        })
    }

    fn wait_mdio(&self) -> Result<(), Error> {
        for _ in 0..100_000 {
            if self.peripheral.nsr.read().idle().bit() {
                return Ok(());
            }
        }
        Err(Error::PhyTimeout)
    }

    fn mdio(&mut self, phy: u8, register: u8, value: Option<u16>) -> Result<u16, Error> {
        let command = phy_command(phy, register, value)?;
        self.wait_mdio()?;
        unsafe { self.peripheral.man.write_with_zero(|w| w.bits(command)) };
        self.wait_mdio()?;
        Ok(self.peripheral.man.read().bits() as u16)
    }

    pub fn read_phy(&mut self, address: u8, register: u8) -> Result<u16, Error> {
        self.mdio(address, register, None)
    }

    pub fn write_phy(&mut self, address: u8, register: u8, value: u16) -> Result<(), Error> {
        self.mdio(address, register, Some(value)).map(|_| ())
    }

    /// Read the negotiated link on a KSZ8081 PHY.
    pub fn read_ksz8081_link(&mut self, address: u8) -> Result<Option<Link>, Error> {
        self.read_phy(address, 0x1e).map(ksz8081_link)
    }

    /// Apply PHY link settings. Apply changes while traffic is quiescent.
    pub fn set_link(&mut self, link: Link) {
        self.peripheral
            .ncfgr
            .modify(|_, w| w.spd().bit(link.hundred_mbit).fd().bit(link.full_duplex));
        unsafe {
            self.peripheral
                .ncr
                .write_with_zero(|w| w.bits(NETWORK_ENABLED))
        };
    }

    /// Stop sending and receiving frames while keeping MDIO available.
    /// Call after pending transmissions have completed.
    pub fn clear_link(&mut self) {
        unsafe { self.peripheral.ncr.write_with_zero(|w| w.bits(MANAGEMENT)) };
    }

    /// Copy the next received frame, excluding FCS.
    pub fn receive(&mut self, output: &mut [u8]) -> nb::Result<usize, Error> {
        let mem = BUFFERS.0.get();
        let index = self.rx_index;
        let desc = unsafe {
            ptr::addr_of_mut!((*mem).rx_descriptors)
                .cast::<u32>()
                .add(index * 2)
        };
        let address = unsafe { read_volatile(desc) };
        if address & RX_OWNED == 0 {
            return Err(nb::Error::WouldBlock);
        }
        acquire();
        let status = unsafe { read_volatile(desc.add(1)) };
        let size = (status & 0x1fff) as usize;
        let result = if status & RX_FRAME != RX_FRAME || !(14..=BUFFER_BYTES).contains(&size) {
            Err(nb::Error::Other(Error::InvalidFrame))
        } else if size > output.len() {
            Err(nb::Error::Other(Error::BufferTooSmall))
        } else {
            let source = unsafe {
                ptr::addr_of!((*mem).rx)
                    .cast::<u8>()
                    .add(index * BUFFER_BYTES)
            };
            unsafe { ptr::copy_nonoverlapping(source, output.as_mut_ptr(), size) };
            Ok(size)
        };
        publish();
        unsafe { write_volatile(desc, address & !RX_OWNED) };
        self.rx_index = (index + 1) % RX_COUNT;
        result
    }

    /// Queue a frame without its FCS. MAC hardware supplies padding and FCS.
    pub fn transmit(&mut self, frame: &[u8]) -> nb::Result<(), Error> {
        if self.peripheral.ncr.read().txen().bit_is_clear() {
            return Err(nb::Error::Other(Error::LinkDown));
        }
        if !(14..=1518).contains(&frame.len()) {
            return Err(nb::Error::Other(Error::InvalidFrame));
        }
        // Wait for DMA to stop at the used descriptor after the frame.
        if self.peripheral.tsr.read().txgo().bit_is_set() {
            return Err(nb::Error::WouldBlock);
        }
        let mem = BUFFERS.0.get();
        let desc = unsafe {
            ptr::addr_of_mut!((*mem).tx_descriptors)
                .cast::<u32>()
                .add(1)
        };
        let status = unsafe { read_volatile(desc) };
        if status & TX_USED == 0 {
            return Err(nb::Error::WouldBlock);
        }
        acquire();
        if status & TX_ERRORS != 0 {
            unsafe { write_volatile(desc, TX_USED) };
            return Err(nb::Error::Other(Error::Transmit));
        }
        let destination = unsafe { ptr::addr_of_mut!((*mem).tx).cast::<u8>() };
        unsafe { ptr::copy_nonoverlapping(frame.as_ptr(), destination, frame.len()) };
        publish();
        unsafe {
            // Disabling TX rewinds the queue to its base. Keep RX and MDIO on.
            self.peripheral
                .ncr
                .write_with_zero(|w| w.bits(RECEIVE_ENABLED));
            write_volatile(desc, TX_LAST | frame.len() as u32);
            cortex_m::asm::dmb();
            self.peripheral
                .ncr
                .write_with_zero(|w| w.bits(NETWORK_ENABLED | (1 << 9)));
        }
        Ok(())
    }

    /// Disable the MAC and return its hardware resources to the caller.
    pub fn release(self) -> (GMAC, P) {
        unsafe { self.peripheral.ncr.write_with_zero(|w| w.bits(0)) };
        while self.peripheral.tsr.read().txgo().bit() {}
        cortex_m::asm::dsb();
        (self.peripheral, self.pins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mdio_packets_and_speed() {
        assert_eq!(mdc_clock(120_000_000), Ok(3));
        assert_eq!(mdc_clock(120_000_001), Ok(4));
        assert_eq!(phy_command(1, 2, None), Ok(0x608a_0000));
        assert_eq!(phy_command(32, 2, None), Err(Error::InvalidAddress));
        assert_eq!(
            ksz8081_link(0x106),
            Some(Link {
                hundred_mbit: true,
                full_duplex: true
            })
        );
        assert_eq!(ksz8081_link(6), None);
        assert_eq!(ksz8081_link(0xffff), None);
    }
}
