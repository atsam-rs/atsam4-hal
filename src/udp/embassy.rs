//! Interrupt-driven full-speed USB device driver for Embassy.
//!
//! Enable the `embassy-usb` feature and call [`on_interrupt`] from the UDP
//! interrupt handler. The driver owns UDP and assumes USB power is present.
//! The application provides the executor and, if needed, a time driver.

use core::{
    cell::RefCell,
    future::poll_fn,
    marker::PhantomData,
    sync::atomic::{AtomicBool, Ordering},
    task::{Poll, Waker},
};

use cortex_m::{
    interrupt::{CriticalSection, Mutex, free},
    peripheral::NVIC,
};
use driver::{
    Direction, EndpointAddress, EndpointAllocError, EndpointError, EndpointInfo, EndpointType,
    Event, Unsupported,
};
pub use embassy_usb_driver as driver;
use usb_device::{UsbDirection, UsbError, bus::UsbBus, endpoint::EndpointType as LegacyType};

use super::{UdpBus, bus::NUM_ENDPOINTS};
use crate::{
    BorrowUnchecked,
    clock::{Disabled, UdpClock, get_master_clock_frequency},
    gpio::{Pb10, Pb11, SysFn},
    pac::{Interrupt, UDP},
};

const EP_MASK: u32 = (1 << NUM_ENDPOINTS) - 1;
const SUSPEND: u32 = 1 << 8;
const RESUME: u32 = (1 << 9) | (1 << 10) | (1 << 13);
const SOF: u32 = 1 << 11;
const RESET: u32 = 1 << 12;
// Fresh SOF traffic also indicates that the host has resumed.
const RESUME_EVENTS: u32 = RESUME | SOF;
const BUS_EVENTS: u32 = SUSPEND | RESUME_EVENTS | RESET;
const BUS_WAITER: usize = NUM_ENDPOINTS;
const TX_COMPLETE: u32 = 1 << 0;
const OUT_BANK_0: u32 = 1 << 1;
const SETUP: u32 = 1 << 2;
const STALL_SENT: u32 = 1 << 3;
const TX_READY: u32 = 1 << 4;
const FORCE_STALL: u32 = 1 << 5;
const OUT_BANK_1: u32 = 1 << 6;
const DIR_IN: u32 = 1 << 7;
const ENABLED: u32 = 1 << 15;
const CSR_STATUS: u32 = TX_COMPLETE | OUT_BANK_0 | SETUP | STALL_SENT | OUT_BANK_1;

static SUSPENDED: AtomicBool = AtomicBool::new(false);

static WAITERS: Mutex<RefCell<[Option<Waker>; NUM_ENDPOINTS + 1]>> =
    Mutex::new(RefCell::new([const { None }; NUM_ENDPOINTS + 1]));

fn wake(cs: &CriticalSection, slot: usize) {
    let waiter = WAITERS.borrow(cs).borrow_mut()[slot].take();
    if let Some(waiter) = waiter {
        waiter.wake();
    }
}

fn wait<T>(
    slot: usize,
    interrupts: u32,
    f: impl FnOnce(&CriticalSection, &UDP) -> Poll<T>,
    cx: &core::task::Context<'_>,
) -> Poll<T> {
    free(|cs| {
        UDP::borrow_unchecked(|udp| {
            let result = f(cs, udp);
            if result.is_pending() {
                let mut waiters = WAITERS.borrow(cs).borrow_mut();
                let waker = &mut waiters[slot];
                if waker.as_ref().is_none_or(|old| !old.will_wake(cx.waker())) {
                    *waker = Some(cx.waker().clone());
                }
                if interrupts != 0 && (slot == BUS_WAITER || !SUSPENDED.load(Ordering::Relaxed)) {
                    mask(udp, interrupts, true);
                }
            }
            result
        })
    })
}

fn mask(udp: &UDP, bits: u32, enabled: bool) {
    unsafe {
        if enabled {
            udp.ier.write_with_zero(|w| w.bits(bits));
        } else {
            udp.idr.write_with_zero(|w| w.bits(bits));
        }
    }
}

fn clear(udp: &UDP, bits: u32) {
    unsafe { udp.icr.write_with_zero(|w| w.bits(bits)) };
}

fn update_csr(udp: &UDP, index: usize, set: u32, clear: u32) {
    let csr = &udp.csr()[index];
    // Asynchronous status bits preserve hardware events when written as one.
    csr.modify(|r, w| unsafe { w.bits((r.bits() | CSR_STATUS | set) & !clear) });
    // Hardware can consume TX_READY immediately, so it need not read back set.
    let set = set & !TX_READY;
    while csr.read().bits() & (set | clear) != set {}
}

fn active_interrupts(status: u32, enabled: u32) -> u32 {
    // ENDBUSRES is delivered regardless of the interrupt mask.
    status & (enabled | RESET)
}

/// Dispatch the UDP interrupt. Call only from the UDP interrupt handler
/// installed by the application when using this driver.
pub fn on_interrupt() {
    free(|cs| {
        UDP::borrow_unchecked(|udp| {
            let active = active_interrupts(udp.isr.read().bits(), udp.imr.read().bits());
            // ENDBUSRES is not maskable at the peripheral. Bus::poll clears it
            // and then re-enables the NVIC interrupt.
            if active & RESET != 0 {
                NVIC::mask(Interrupt::UDP);
            }
            mask(udp, active & (EP_MASK | SUSPEND | RESUME_EVENTS), false);
            if active & BUS_EVENTS != 0 {
                for slot in 0..=BUS_WAITER {
                    wake(cs, slot);
                }
            } else {
                for index in 0..NUM_ENDPOINTS {
                    if active & (1 << index) != 0 {
                        wake(cs, index);
                    }
                }
            }
        })
    });
}

/// Storage for the USB peripheral and endpoint allocations.
pub struct State {
    bus: Mutex<RefCell<Option<UdpBus>>>,
}

impl State {
    /// Create storage for one driver.
    pub const fn new() -> Self {
        Self {
            bus: Mutex::new(RefCell::new(None)),
        }
    }

    fn with_bus<T>(&self, cs: &CriticalSection, f: impl FnOnce(&mut UdpBus) -> T) -> T {
        f(self.bus.borrow(cs).borrow_mut().as_mut().unwrap())
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Driver handed to the Embassy USB builder.
pub struct Driver<'d> {
    state: &'d State,
}

impl<'d> Driver<'d> {
    /// Take ownership of UDP. Bind the UDP interrupt to [`on_interrupt`]
    /// before starting the USB stack.
    ///
    /// # Safety
    /// The UDP interrupt must call [`on_interrupt`] while this driver or any
    /// handles created by it are in use.
    pub unsafe fn new(
        state: &'d mut State,
        udp: UDP,
        clock: UdpClock<Disabled>,
        dm: Pb10<SysFn>,
        dp: Pb11<SysFn>,
    ) -> Self {
        free(|cs| {
            state
                .bus
                .borrow(cs)
                .replace(Some(UdpBus::new(udp, clock, dm, dp)))
        });
        Self { state }
    }

    fn alloc(
        &mut self,
        ep_type: EndpointType,
        ep_addr: Option<EndpointAddress>,
        direction: Direction,
        max_packet_size: u16,
        interval_ms: u8,
    ) -> Result<EndpointInfo, EndpointAllocError> {
        let kind = match ep_type {
            EndpointType::Bulk => LegacyType::Bulk,
            EndpointType::Interrupt => LegacyType::Interrupt,
            _ => return Err(EndpointAllocError),
        };
        if max_packet_size == 0 || max_packet_size > 64 {
            return Err(EndpointAllocError);
        }
        if let Some(addr) = ep_addr
            && (addr.index() >= NUM_ENDPOINTS || addr.direction() != direction)
        {
            return Err(EndpointAllocError);
        }
        let dir = legacy_direction(direction);
        let addr = ep_addr.map(legacy_address);
        let allocated = free(|cs| {
            self.state.with_bus(cs, |bus| {
                bus.alloc_ep(dir, addr, kind, max_packet_size, interval_ms)
            })
        })
        .map_err(|_| EndpointAllocError)?;
        Ok(EndpointInfo {
            addr: EndpointAddress::from_parts(allocated.index(), direction),
            ep_type,
            max_packet_size,
            interval_ms,
        })
    }
}

fn legacy_direction(direction: Direction) -> UsbDirection {
    match direction {
        Direction::In => UsbDirection::In,
        Direction::Out => UsbDirection::Out,
    }
}

fn legacy_address(addr: EndpointAddress) -> usb_device::endpoint::EndpointAddress {
    usb_device::endpoint::EndpointAddress::from_parts(
        addr.index(),
        legacy_direction(addr.direction()),
    )
}

impl<'d> driver::Driver<'d> for Driver<'d> {
    type EndpointOut = OutEndpoint<'d>;
    type EndpointIn = InEndpoint<'d>;
    type ControlPipe = ControlPipe<'d>;
    type Bus = Bus<'d>;

    fn alloc_endpoint_out(
        &mut self,
        ep_type: EndpointType,
        ep_addr: Option<EndpointAddress>,
        max_packet_size: u16,
        interval_ms: u8,
    ) -> Result<Self::EndpointOut, EndpointAllocError> {
        let info = self.alloc(
            ep_type,
            ep_addr,
            Direction::Out,
            max_packet_size,
            interval_ms,
        )?;
        Ok(OutEndpoint {
            info,
            state: self.state,
        })
    }

    fn alloc_endpoint_in(
        &mut self,
        ep_type: EndpointType,
        ep_addr: Option<EndpointAddress>,
        max_packet_size: u16,
        interval_ms: u8,
    ) -> Result<Self::EndpointIn, EndpointAllocError> {
        let info = self.alloc(
            ep_type,
            ep_addr,
            Direction::In,
            max_packet_size,
            interval_ms,
        )?;
        Ok(InEndpoint {
            info,
            state: self.state,
        })
    }

    fn start(self, control_max_packet_size: u16) -> (Self::Bus, Self::ControlPipe) {
        assert!(matches!(control_max_packet_size, 8 | 16 | 32 | 64));
        free(|cs| {
            self.state.with_bus(cs, |bus| {
                let ep0 = usb_device::endpoint::EndpointAddress::from_parts(0, UsbDirection::Out);
                bus.alloc_ep(
                    UsbDirection::Out,
                    Some(ep0),
                    LegacyType::Control,
                    control_max_packet_size,
                    0,
                )
                .unwrap();
            });
        });
        (
            Bus {
                state: self.state,
                power_detected: false,
                enabled: false,
            },
            ControlPipe {
                max_packet_size: control_max_packet_size,
                _state: PhantomData,
            },
        )
    }
}

/// Bus control handle.
pub struct Bus<'d> {
    state: &'d State,
    power_detected: bool,
    enabled: bool,
}

impl Bus<'_> {
    /// Return whether the hardware has enabled the selected endpoint.
    pub fn endpoint_is_enabled(&self, address: EndpointAddress) -> bool {
        endpoint_status(address.index(), ENABLED)
    }

    fn disconnect(&mut self) {
        if !self.enabled {
            return;
        }
        free(|cs| {
            NVIC::mask(Interrupt::UDP);
            self.state.with_bus(cs, |bus| bus.disable());
            UDP::borrow_unchecked(|udp| mask(udp, EP_MASK | SOF | SUSPEND | RESUME, false));
            for slot in 0..BUS_WAITER {
                wake(cs, slot);
            }
        });
        self.enabled = false;
        SUSPENDED.store(false, Ordering::Relaxed);
    }
}

impl Drop for Bus<'_> {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl driver::Bus for Bus<'_> {
    async fn enable(&mut self) {
        if self.enabled {
            return;
        }
        // Warm resets can leave the host tracking the previous USB device.
        // Disconnect before enabling pull-up, even on a bus-powered board.
        free(|cs| self.state.with_bus(cs, |bus| bus.disable()));
        cortex_m::asm::delay((get_master_clock_frequency() / 100).raw());
        self.enabled = true;
        free(|cs| {
            self.state.with_bus(cs, |bus| bus.enable());
            UDP::borrow_unchecked(|udp| {
                mask(udp, EP_MASK | SOF | RESUME, false);
                clear(udp, RESUME | SUSPEND);
                mask(udp, SUSPEND, true);
            });
            // Driver::new requires the application to install the UDP handler.
            unsafe { NVIC::unmask(Interrupt::UDP) };
        });
    }

    async fn disable(&mut self) {
        self.disconnect();
    }

    async fn poll(&mut self) -> Event {
        if !self.power_detected {
            self.power_detected = true;
            return Event::PowerDetected;
        }
        poll_fn(|cx| {
            let suspended = SUSPENDED.load(Ordering::Relaxed);
            let interrupts = if suspended { RESUME_EVENTS } else { SUSPEND };
            wait(
                BUS_WAITER,
                interrupts,
                |cs, udp| {
                    let status = udp.isr.read().bits();
                    if status & RESET != 0 {
                        clear(udp, BUS_EVENTS);
                        self.state.with_bus(cs, |bus| {
                            UsbBus::reset(bus);
                            for ep in &bus.endpoints[1..] {
                                ep.borrow(cs).borrow().disable();
                            }
                        });
                        mask(udp, EP_MASK | SOF | RESUME, false);
                        mask(udp, SUSPEND, true);
                        SUSPENDED.store(false, Ordering::Relaxed);
                        for slot in 0..BUS_WAITER {
                            wake(cs, slot);
                        }
                        unsafe { NVIC::unmask(Interrupt::UDP) };
                        return Poll::Ready(Event::Reset);
                    }
                    if suspended && status & RESUME_EVENTS != 0 {
                        clear(udp, RESUME_EVENTS | SUSPEND);
                        mask(udp, RESUME_EVENTS, false);
                        mask(udp, SUSPEND, true);
                        SUSPENDED.store(false, Ordering::Relaxed);
                        for slot in 0..BUS_WAITER {
                            wake(cs, slot);
                        }
                        return Poll::Ready(Event::Resume);
                    }
                    if !suspended && status & SUSPEND != 0 {
                        SUSPENDED.store(true, Ordering::Relaxed);
                        mask(udp, EP_MASK | SUSPEND, false);
                        clear(udp, SUSPEND | RESUME_EVENTS);
                        mask(udp, RESUME_EVENTS, true);
                        for slot in 0..BUS_WAITER {
                            wake(cs, slot);
                        }
                        return Poll::Ready(Event::Suspend);
                    }
                    Poll::Pending
                },
                cx,
            )
        })
        .await
    }

    fn endpoint_set_enabled(&mut self, addr: EndpointAddress, enabled: bool) {
        let index = addr.index();
        if index == 0 || index >= NUM_ENDPOINTS {
            return;
        }
        free(|cs| {
            self.state.with_bus(cs, |bus| {
                let mut ep = bus.endpoints[index].borrow(cs).borrow_mut();
                if enabled {
                    ep.reset();
                } else {
                    ep.disable();
                }
            });
            UDP::borrow_unchecked(|udp| mask(udp, 1 << index, false));
            wake(cs, index);
        });
    }

    fn endpoint_set_stalled(&mut self, addr: EndpointAddress, stalled: bool) {
        set_stalled(self.state, addr.index(), stalled);
    }

    fn endpoint_is_stalled(&mut self, addr: EndpointAddress) -> bool {
        endpoint_status(addr.index(), FORCE_STALL)
    }

    async fn remote_wakeup(&mut self) -> Result<(), Unsupported> {
        if !SUSPENDED.load(Ordering::Relaxed) {
            return Err(Unsupported);
        }
        // The application need not provide an Embassy timer. USB requires at
        // least 5 ms in suspend before sending remote wakeup.
        cortex_m::asm::delay((get_master_clock_frequency() / 200).raw());
        free(|_| {
            UDP::borrow_unchecked(|udp| {
                if udp.isr.read().bits() & (RESET | RESUME_EVENTS) != 0 {
                    return Err(Unsupported);
                }
                // Embassy calls this only after the host has enabled remote wakeup.
                // UDP generates the resume pulse after an ESR rising edge.
                // Clear the trigger again, as the ASF UDP driver does.
                udp.glb_stat
                    .modify(|_, w| w.rmwupe().set_bit().esr().clear_bit());
                udp.glb_stat.modify(|_, w| w.esr().set_bit());
                udp.glb_stat.modify(|_, w| w.esr().clear_bit());
                Ok(())
            })
        })
    }
}

fn endpoint_status(index: usize, status: u32) -> bool {
    index < NUM_ENDPOINTS
        && free(|_| UDP::borrow_unchecked(|udp| udp.csr()[index].read().bits() & status != 0))
}

fn set_stalled(state: &State, index: usize, stalled: bool) {
    if index >= NUM_ENDPOINTS {
        return;
    }
    free(|cs| {
        UDP::borrow_unchecked(|udp| {
            let csr = udp.csr()[index].read().bits();
            if stalled {
                update_csr(udp, index, FORCE_STALL, 0);
            } else if index != 0 && csr & (ENABLED | FORCE_STALL) == (ENABLED | FORCE_STALL) {
                // Reset the FIFO and the data toggle to DATA0 after CLEAR_FEATURE.
                state.with_bus(cs, |bus| {
                    bus.endpoints[index].borrow(cs).borrow_mut().reset()
                });
                mask(udp, 1 << index, false);
            } else {
                update_csr(udp, index, 0, FORCE_STALL | STALL_SENT);
            }
            wake(cs, index);
        })
    });
}

fn pipe_aborted(udp: &UDP, index: usize) -> bool {
    udp.csr()[index].read().bits() & ENABLED == 0 || udp.isr.read().bits() & RESET != 0
}

fn wait_enabled(index: usize) -> impl core::future::Future<Output = ()> {
    poll_fn(move |cx| {
        wait(
            index,
            0,
            |_, udp| {
                if SUSPENDED.load(Ordering::Relaxed) || pipe_aborted(udp, index) {
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            },
            cx,
        )
    })
}

/// USB OUT endpoint.
pub struct OutEndpoint<'d> {
    info: EndpointInfo,
    state: &'d State,
}

impl OutEndpoint<'_> {
    /// Return whether the hardware has enabled this endpoint.
    pub fn is_enabled(&self) -> bool {
        endpoint_status(self.info.addr.index(), ENABLED)
    }

    /// Return whether this endpoint is halted.
    pub fn is_stalled(&self) -> bool {
        endpoint_status(self.info.addr.index(), FORCE_STALL)
    }

    /// Set or clear halt using the same UDP handling as the bus API.
    pub fn set_stalled(&mut self, stalled: bool) {
        set_stalled(self.state, self.info.addr.index(), stalled);
    }
}

impl driver::Endpoint for OutEndpoint<'_> {
    fn info(&self) -> &EndpointInfo {
        &self.info
    }

    async fn wait_enabled(&mut self) {
        wait_enabled(self.info.addr.index()).await;
    }
}

impl driver::EndpointOut for OutEndpoint<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, EndpointError> {
        let index = self.info.addr.index();
        poll_fn(|cx| {
            wait(
                index,
                1 << index,
                |cs, udp| {
                    if pipe_aborted(udp, index) {
                        return Poll::Ready(Err(EndpointError::Disabled));
                    }
                    if SUSPENDED.load(Ordering::Relaxed) {
                        return Poll::Pending;
                    }
                    acknowledge_stall(udp, index);
                    match self
                        .state
                        .with_bus(cs, |bus| bus.read(legacy_address(self.info.addr), buf))
                    {
                        Ok(len) => Poll::Ready(Ok(len)),
                        Err(UsbError::WouldBlock) => Poll::Pending,
                        Err(UsbError::BufferOverflow) => {
                            Poll::Ready(Err(EndpointError::BufferOverflow))
                        }
                        Err(_) => Poll::Ready(Err(EndpointError::Disabled)),
                    }
                },
                cx,
            )
        })
        .await
    }
}

/// USB IN endpoint. One packet at a time is queued in hardware.
pub struct InEndpoint<'d> {
    info: EndpointInfo,
    state: &'d State,
}

impl InEndpoint<'_> {
    /// Return whether the hardware has enabled this endpoint.
    pub fn is_enabled(&self) -> bool {
        endpoint_status(self.info.addr.index(), ENABLED)
    }

    /// Return whether this endpoint is halted.
    pub fn is_stalled(&self) -> bool {
        endpoint_status(self.info.addr.index(), FORCE_STALL)
    }

    /// Set or clear halt using the same UDP handling as the bus API.
    pub fn set_stalled(&mut self, stalled: bool) {
        set_stalled(self.state, self.info.addr.index(), stalled);
    }
}

impl driver::Endpoint for InEndpoint<'_> {
    fn info(&self) -> &EndpointInfo {
        &self.info
    }

    async fn wait_enabled(&mut self) {
        wait_enabled(self.info.addr.index()).await;
    }
}

impl driver::EndpointIn for InEndpoint<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<(), EndpointError> {
        if buf.len() > usize::from(self.info.max_packet_size) {
            return Err(EndpointError::BufferOverflow);
        }
        write_packet(self.info.addr.index(), buf).await
    }
}

fn acknowledge_stall(udp: &UDP, index: usize) {
    if udp.csr()[index].read().bits() & STALL_SENT != 0 {
        update_csr(udp, index, 0, STALL_SENT);
    }
}

fn transfer_aborted(udp: &UDP, index: usize) -> bool {
    let csr = udp.csr()[index].read().bits();
    SUSPENDED.load(Ordering::Relaxed)
        || pipe_aborted(udp, index)
        || csr & FORCE_STALL != 0
        || (index == 0 && csr & SETUP != 0)
}

async fn write_packet(index: usize, buf: &[u8]) -> Result<(), EndpointError> {
    poll_fn(|cx| {
        wait(
            index,
            1 << index,
            |_, udp| {
                if transfer_aborted(udp, index) {
                    return Poll::Ready(Err(EndpointError::Disabled));
                }
                acknowledge_stall(udp, index);
                let csr = udp.csr()[index].read().bits();
                if csr & TX_READY != 0 {
                    return Poll::Pending;
                }
                if csr & TX_COMPLETE != 0 {
                    update_csr(udp, index, 0, TX_COMPLETE);
                }
                for &byte in buf {
                    unsafe { udp.fdr[index].write_with_zero(|w| w.fifo_data().bits(byte)) };
                }
                update_csr(udp, index, TX_READY, 0);
                Poll::Ready(Ok(()))
            },
            cx,
        )
    })
    .await?;
    poll_fn(|cx| {
        wait(
            index,
            1 << index,
            |_, udp| {
                if transfer_aborted(udp, index) {
                    return Poll::Ready(Err(EndpointError::Disabled));
                }
                acknowledge_stall(udp, index);
                let csr = udp.csr()[index].read().bits();
                if csr & TX_COMPLETE != 0 {
                    update_csr(udp, index, 0, TX_COMPLETE);
                    Poll::Ready(Ok(()))
                } else if csr & TX_READY != 0 {
                    Poll::Pending
                } else {
                    // Clearing a halt can flush a packet still awaiting ACK.
                    Poll::Ready(Err(EndpointError::Disabled))
                }
            },
            cx,
        )
    })
    .await
}

fn read_control(udp: &UDP, buf: &mut [u8]) -> Result<usize, EndpointError> {
    let count = usize::from(udp.csr()[0].read().rxbytecnt().bits());
    if count > buf.len() {
        return Err(EndpointError::BufferOverflow);
    }
    for byte in &mut buf[..count] {
        *byte = udp.fdr[0].read().fifo_data().bits();
    }
    Ok(count)
}

/// Control endpoint zero.
pub struct ControlPipe<'d> {
    max_packet_size: u16,
    _state: PhantomData<&'d State>,
}

impl driver::ControlPipe for ControlPipe<'_> {
    fn max_packet_size(&self) -> usize {
        self.max_packet_size as usize
    }

    async fn setup(&mut self) -> [u8; 8] {
        poll_fn(|cx| {
            wait(
                0,
                1,
                |_, udp| {
                    let csr = udp.csr()[0].read().bits();
                    if SUSPENDED.load(Ordering::Relaxed) || pipe_aborted(udp, 0) {
                        return Poll::Pending;
                    }
                    if csr & SETUP == 0 {
                        acknowledge_stall(udp, 0);
                        return Poll::Pending;
                    }

                    let mut setup = [0; 8];
                    if read_control(udp, &mut setup) != Ok(8) {
                        update_csr(udp, 0, 0, SETUP);
                        return Poll::Pending;
                    }
                    if setup[0] & 0x80 != 0 {
                        update_csr(udp, 0, DIR_IN, FORCE_STALL | STALL_SENT | TX_COMPLETE);
                    } else {
                        update_csr(udp, 0, 0, DIR_IN | FORCE_STALL | STALL_SENT | TX_COMPLETE);
                    }
                    // The hardware requires DIR to be set before acknowledging SETUP.
                    update_csr(udp, 0, 0, SETUP);
                    Poll::Ready(setup)
                },
                cx,
            )
        })
        .await
    }

    async fn data_out(
        &mut self,
        buf: &mut [u8],
        _first: bool,
        _last: bool,
    ) -> Result<usize, EndpointError> {
        poll_fn(|cx| {
            wait(
                0,
                1,
                |_, udp| {
                    if transfer_aborted(udp, 0) {
                        return Poll::Ready(Err(EndpointError::Disabled));
                    }
                    if udp.csr()[0].read().bits() & OUT_BANK_0 == 0 {
                        return Poll::Pending;
                    }
                    let result = read_control(udp, buf);
                    update_csr(udp, 0, 0, OUT_BANK_0);
                    Poll::Ready(result)
                },
                cx,
            )
        })
        .await
    }

    async fn data_in(
        &mut self,
        data: &[u8],
        _first: bool,
        last: bool,
    ) -> Result<(), EndpointError> {
        if data.len() > self.max_packet_size as usize {
            return Err(EndpointError::BufferOverflow);
        }
        write_packet(0, data).await?;
        if last {
            self.data_out(&mut [], false, true).await?;
        }
        Ok(())
    }

    async fn accept(&mut self) {
        let _ = write_packet(0, &[]).await;
    }

    async fn reject(&mut self) {
        free(|_| {
            UDP::borrow_unchecked(|udp| {
                if !transfer_aborted(udp, 0) {
                    update_csr(udp, 0, FORCE_STALL, 0);
                }
            })
        });
    }

    async fn accept_set_address(&mut self, addr: u8) {
        if write_packet(0, &[]).await.is_ok() {
            free(|_| {
                UDP::borrow_unchecked(|udp| {
                    udp.faddr
                        .write(|w| unsafe { w.fen().set_bit().fadd().bits(addr) });
                    udp.glb_stat.modify(|_, w| w.fadden().set_bit());
                })
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_interrupt_remains_active_when_endpoint_masks_have_reset() {
        assert_eq!(active_interrupts(RESET | SUSPEND | 1, 0), RESET);
        assert_eq!(
            active_interrupts(RESET | SUSPEND | 1, SUSPEND),
            RESET | SUSPEND
        );
    }

    #[test]
    fn resume_interrupts_are_only_active_when_enabled() {
        assert_eq!(active_interrupts(RESUME | SOF | 1, 1), 1);
        assert_eq!(
            active_interrupts(RESUME | SOF | 1, RESUME_EVENTS),
            RESUME | SOF
        );
    }
}
