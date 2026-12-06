//! SAM4E classic CAN controller with standard and extended identifiers.

use core::ptr::{read_volatile, write_volatile};
use embedded_can::{ExtendedId, Frame as _, Id, StandardId};

#[cfg(feature = "atsam4e_e")]
use crate::{
    clock::Can1Clock,
    gpio::{Pc12, Pc15, PfC},
    pac::CAN1,
};
use crate::{
    clock::{Can0Clock, Enabled},
    gpio::{Pb2, Pb3, PfA},
    pac::CAN0,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame {
    id: Id,
    bytes: [u8; 8],
    len: u8,
    remote: bool,
}

impl embedded_can::Frame for Frame {
    fn new(id: impl Into<Id>, data: &[u8]) -> Option<Self> {
        if data.len() > 8 {
            return None;
        }
        let mut bytes = [0; 8];
        bytes[..data.len()].copy_from_slice(data);
        Some(Self {
            id: id.into(),
            bytes,
            len: data.len() as u8,
            remote: false,
        })
    }

    fn new_remote(id: impl Into<Id>, dlc: usize) -> Option<Self> {
        if dlc > 8 {
            return None;
        }
        Some(Self {
            id: id.into(),
            bytes: [0; 8],
            len: dlc as u8,
            remote: true,
        })
    }

    fn is_extended(&self) -> bool {
        matches!(self.id, Id::Extended(_))
    }
    fn is_remote_frame(&self) -> bool {
        self.remote
    }
    fn id(&self) -> Id {
        self.id
    }
    fn dlc(&self) -> usize {
        usize::from(self.len)
    }
    fn data(&self) -> &[u8] {
        if self.remote {
            &[]
        } else {
            &self.bytes[..self.dlc()]
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    UnsupportedBitRate,
    Overrun,
    BusOff,
    InvalidFrame,
}

impl embedded_can::Error for Error {
    fn kind(&self) -> embedded_can::ErrorKind {
        if *self == Self::Overrun {
            embedded_can::ErrorKind::Overrun
        } else {
            embedded_can::ErrorKind::Other
        }
    }
}

fn timing(clock: u32, bitrate: u32) -> Option<u32> {
    if bitrate == 0 || bitrate > 1_000_000 || !clock.is_multiple_of(bitrate) {
        return None;
    }
    let total = clock / bitrate;
    let mut best = None;
    let mut best_error = u32::MAX;
    for prescaler in 2..=128 {
        if !total.is_multiple_of(prescaler) {
            continue;
        }
        let quanta = total / prescaler;
        if !(8..=25).contains(&quanta) {
            continue;
        }
        for phase2 in 2..=8 {
            let Some(before_phase2) = quanta.checked_sub(phase2 + 1) else {
                continue;
            };
            if !(2..=16).contains(&before_phase2) {
                continue;
            }
            let phase1 = (before_phase2 - 1).min(8);
            let propagation = before_phase2 - phase1;
            let error = ((quanta - phase2) * 1000 / quanta).abs_diff(875);
            if error < best_error {
                best_error = error;
                best = Some(
                    (prescaler - 1) << 16
                        | (propagation - 1) << 8
                        | (phase1 - 1) << 4
                        | (phase2 - 1),
                );
            }
        }
    }
    best
}

const MIDE: u32 = 1 << 29;
const MRDY: u32 = 1 << 23;
const MMI: u32 = 1 << 24;
const MRTR: u32 = 1 << 20;
const BUS_OFF: u32 = 1 << 19;

fn encode_id(id: Id) -> u32 {
    match id {
        Id::Standard(id) => u32::from(id.as_raw()) << 18,
        Id::Extended(id) => MIDE | id.as_raw(),
    }
}

fn decode_id(bits: u32) -> Id {
    if bits & MIDE != 0 {
        ExtendedId::new(bits & (MIDE - 1)).unwrap().into()
    } else {
        StandardId::new(((bits >> 18) & 0x7ff) as u16)
            .unwrap()
            .into()
    }
}

/// A CAN peripheral and its muxed receive and transmit pins. An external
/// transceiver must be enabled by the board.
pub struct Can<T, P> {
    peripheral: T,
    pins: P,
    base: usize,
    timing: u32,
    bus_off: bool,
    next_rx: usize,
}

pub type Can0 = Can<CAN0, (Pb3<PfA>, Pb2<PfA>)>;
#[cfg(feature = "atsam4e_e")]
pub type Can1 = Can<CAN1, (Pc12<PfC>, Pc15<PfC>)>;

macro_rules! can {
    ($name:ident, $peripheral:ident, $clock:ident, $pins:ty) => {
        impl $name {
            pub fn new(
                peripheral: $peripheral,
                clock: $clock<Enabled>,
                pins: $pins,
                bitrate: u32,
            ) -> Result<Self, Error> {
                let timing =
                    timing(clock.frequency().raw(), bitrate).ok_or(Error::UnsupportedBitRate)?;
                let mut can = Self {
                    peripheral,
                    pins,
                    base: $peripheral::PTR as usize,
                    timing,
                    bus_off: false,
                    next_rx: 0,
                };
                can.restart();
                Ok(can)
            }
        }
    };
}

can!(Can0, CAN0, Can0Clock, (Pb3<PfA>, Pb2<PfA>));
#[cfg(feature = "atsam4e_e")]
can!(Can1, CAN1, Can1Clock, (Pc12<PfC>, Pc15<PfC>));

const fn mailbox(index: usize) -> usize {
    0x200 + index * 0x20
}

impl<T, P> Can<T, P> {
    fn read(&self, offset: usize) -> u32 {
        unsafe { read_volatile((self.base + offset) as *const u32) }
    }

    fn write(&self, offset: usize, value: u32) {
        unsafe { write_volatile((self.base + offset) as *mut u32, value) };
    }

    /// Reset the mailboxes and enable the controller after bus-off.
    pub fn restart(&mut self) {
        self.write(0xe4, 0x43414e << 8);
        self.write(0, 0);
        self.write(8, u32::MAX);
        self.write(0x14, self.timing);
        for index in 0..8 {
            self.write(mailbox(index), 0);
        }
        for index in 0..2 {
            let mb = mailbox(index);
            self.write(mb + 4, MIDE);
            self.write(mb + 8, if index == 0 { 0 } else { MIDE });
            self.write(mb, 1 << 24);
            self.write(mb + 0x1c, MRDY);
        }
        self.write(mailbox(2), 3 << 24);
        let _ = self.read(0x10);
        self.write(0, 1);
        self.bus_off = false;
        self.next_rx = 0;
    }

    fn check_bus(&mut self) -> nb::Result<(), Error> {
        self.bus_off |= self.read(0x10) & BUS_OFF != 0;
        if self.bus_off {
            Err(nb::Error::Other(Error::BusOff))
        } else {
            Ok(())
        }
    }

    pub fn release(self) -> (T, P) {
        self.write(0, 0);
        (self.peripheral, self.pins)
    }
}

impl<T, P> embedded_can::nb::Can for Can<T, P> {
    type Frame = Frame;
    type Error = Error;

    fn transmit(&mut self, frame: &Frame) -> nb::Result<Option<Frame>, Error> {
        self.check_bus()?;
        let mailbox = mailbox(2);
        if self.read(mailbox + 0x10) & MRDY == 0 {
            return Err(nb::Error::WouldBlock);
        }
        self.write(mailbox, 0);
        self.write(mailbox + 8, encode_id(frame.id()));
        self.write(mailbox, 3 << 24);
        let words = frame.bytes.as_chunks::<4>().0;
        self.write(mailbox + 0x14, u32::from_le_bytes(words[0]));
        self.write(mailbox + 0x18, u32::from_le_bytes(words[1]));
        self.write(
            mailbox + 0x1c,
            MRDY | (u32::from(frame.len) << 16) | if frame.remote { MRTR } else { 0 },
        );
        Ok(None)
    }

    fn receive(&mut self) -> nb::Result<Frame, Error> {
        self.check_bus()?;
        for index in [self.next_rx, self.next_rx ^ 1] {
            let mb = mailbox(index);
            let status = self.read(mb + 0x10);
            if status & MRDY == 0 {
                continue;
            }
            let id = decode_id(self.read(mb + 8));
            let mut data = [0; 8];
            data[..4].copy_from_slice(&self.read(mb + 0x14).to_le_bytes());
            data[4..].copy_from_slice(&self.read(mb + 0x18).to_le_bytes());
            self.write(mb + 0x1c, MRDY);
            self.next_rx = index ^ 1;
            if status & MMI != 0 {
                return Err(nb::Error::Other(Error::Overrun));
            }
            let len = ((status >> 16) & 0xf) as usize;
            let frame = if status & MRTR != 0 {
                Frame::new_remote(id, len)
            } else {
                data.get(..len).and_then(|bytes| Frame::new(id, bytes))
            };
            return frame.ok_or(nb::Error::Other(Error::InvalidFrame));
        }
        Err(nb::Error::WouldBlock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_layout_and_frames_round_trip() {
        let standard = StandardId::new(0x719).unwrap().into();
        let extended = ExtendedId::new(0x1ff1_2345).unwrap().into();
        assert_eq!(decode_id(encode_id(standard)), standard);
        assert_eq!(decode_id(encode_id(extended)), extended);
        assert_eq!(Frame::new(standard, &[42]).unwrap().data(), &[42]);
        assert_eq!(Frame::new_remote(extended, 8).unwrap().data(), &[]);
        assert!(Frame::new_remote(extended, 9).is_none());
    }

    #[test]
    fn computes_legal_quanta_for_common_rates() {
        for bitrate in [125_000, 250_000, 500_000, 1_000_000] {
            let bits = timing(120_000_000, bitrate).unwrap();
            let prescaler = ((bits >> 16) & 0x7f) + 1;
            let quanta = (bits & 7) + ((bits >> 4) & 7) + ((bits >> 8) & 7) + 4;
            assert!(prescaler >= 2);
            assert!(bits & 7 != 0);
            assert_eq!(120_000_000 / (prescaler * quanta), bitrate);
        }
        assert_eq!(timing(120_000_000, 333_333), None);
    }
}
