//! Synchronized PWM duty updates and fault protection on SAM4S.

use core::sync::atomic::{compiler_fence, Ordering};

use super::Pwm;

const CHANNELS: u8 = 0xf;
const ENDTX: u32 = 1 << 1;
const UNRE: u32 = 1 << 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidChannels,
    ChannelsActive,
    UnconfiguredPeriod,
    InvalidDuty,
    InvalidPeriod,
    InvalidFrameCount,
    UpdatePending,
    Underrun,
    FaultActive,
}

/// Fault behavior across the four PWM output pairs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FaultConfig {
    /// Bit set for a high-active fault.
    pub active_high: u8,
    /// Bit set for a fault that requires an explicit clear.
    pub latched: u8,
    /// Bit set for a fault input that uses the hardware filter.
    pub filtered: u8,
    /// The mask of fault sources assigned to each PWM channel.
    pub channel_sources: [u8; 4],
    /// Bits 0–3 specify the PWMH output levels during fault.
    pub high_levels: u8,
    /// Bits 0–3 specify the PWML output levels during fault.
    pub low_levels: u8,
}

impl Pwm {
    /// Configure fault routing while all PWM outputs are disabled.
    /// Fault sources follow the device's PWM fault input table.
    pub fn set_faults(&mut self, config: FaultConfig) -> Result<(), Error> {
        let pwm = &self.peripheral;
        if pwm.sr.read().bits() & u32::from(CHANNELS) != 0 {
            return Err(Error::ChannelsActive);
        }
        let polarity = u32::from(config.active_high) | (u32::from(config.filtered) << 16);
        unsafe {
            // Polarity must be set before latching is enabled.
            pwm.fmr.write_with_zero(|w| w.bits(polarity));
            pwm.fcr.write_with_zero(|w| w.bits(0xff));
            pwm.fpv.write_with_zero(|w| {
                w.bits(
                    u32::from(config.high_levels & CHANNELS)
                        | (u32::from(config.low_levels & CHANNELS) << 16),
                )
            });
            pwm.fpe
                .write_with_zero(|w| w.bits(u32::from_le_bytes(config.channel_sources)));
            pwm.fmr
                .write_with_zero(|w| w.bits(polarity | (u32::from(config.latched) << 8)));
        }
        Ok(())
    }

    /// Currently active or latched fault sources.
    pub fn active_faults(&self) -> u8 {
        (self.peripheral.fsr.read().bits() >> 8) as u8
    }

    /// Clear the selected latched faults after removing their sources.
    pub fn clear_faults(&mut self, mask: u8) {
        unsafe {
            self.peripheral
                .fcr
                .write_with_zero(|w| w.bits(u32::from(mask)))
        };
    }

    /// Group disabled outputs for synchronized updates.
    ///
    /// Configure the outputs with the ordinary channel constructors and
    /// release them first. Channel zero supplies the clock and period.
    /// Every bit selected by the mask must be an output you configured.
    pub fn synchronized(&mut self, mask: u8) -> Result<Synchronized<'_>, Error> {
        channel_count(mask)?;
        let pwm = &self.peripheral;
        if pwm.sr.read().bits() & u32::from(mask) != 0 {
            return Err(Error::ChannelsActive);
        }
        let period = pwm.cprd0.read().bits() as u16;
        if period == 0 {
            return Err(Error::UnconfiguredPeriod);
        }
        pwm.scm.write(|w| unsafe { w.bits(u32::from(mask)) });
        Ok(Synchronized {
            pwm: self,
            mask,
            period,
        })
    }
}

fn channel_count(mask: u8) -> Result<usize, Error> {
    if mask & !CHANNELS == 0 && mask & 1 == 1 {
        Ok(mask.count_ones() as usize)
    } else {
        Err(Error::InvalidChannels)
    }
}

fn validate_values(mask: u8, period: u16, values: &[u16], multiple: bool) -> Result<(), Error> {
    let width = channel_count(mask)?;
    if values.is_empty()
        || values.len() > u16::MAX as usize
        || !values.len().is_multiple_of(width)
        || (!multiple && values.len() != width)
    {
        return Err(Error::InvalidFrameCount);
    }
    if values.iter().any(|&duty| duty > period) {
        return Err(Error::InvalidDuty);
    }
    Ok(())
}

/// Synchronized group owning the current update mode of the PWM.
pub struct Synchronized<'a> {
    pwm: &'a mut Pwm,
    mask: u8,
    period: u16,
}

impl Synchronized<'_> {
    pub fn start(&mut self) {
        unsafe { self.pwm.peripheral.ena.write_with_zero(|w| w.bits(1)) };
    }

    fn group_faults(&self) -> u8 {
        // The synchronous group uses channel zero's fault routing.
        self.pwm.active_faults() & self.pwm.peripheral.fpe.read().bits() as u8
    }

    /// Clear a group's latched fault after its source has become inactive.
    pub fn clear_faults(&mut self, mask: u8) {
        self.pwm.clear_faults(mask);
    }

    /// Request a stop and wait until all outputs in the group are disabled.
    /// A routed fault can halt the period counter before the stop takes
    /// effect. Clear an inactive source and retry when this returns
    /// [`Error::FaultActive`].
    pub fn stop(&mut self) -> Result<(), Error> {
        let pwm = &self.pwm.peripheral;
        unsafe { pwm.dis.write_with_zero(|w| w.bits(1)) };
        while pwm.sr.read().bits() & u32::from(self.mask) != 0 {
            if self.group_faults() != 0 {
                return Err(Error::FaultActive);
            }
        }
        Ok(())
    }

    /// Latch one frame on the next period. Array order follows enabled
    /// channel indices. Returns an error while an earlier frame is pending.
    pub fn update(&mut self, values: &[u16]) -> Result<(), Error> {
        validate_values(self.mask, self.period, values, false)?;
        let pwm = &self.pwm.peripheral;
        if pwm.scuc.read().updulock().bit() {
            return Err(Error::UpdatePending);
        }
        let channels = (0..4).filter(|channel| self.mask & (1 << channel) != 0);
        for (channel, &value) in channels.zip(values) {
            let value = u32::from(value);
            unsafe {
                match channel {
                    0 => pwm.cdtyupd0.write_with_zero(|w| w.bits(value)),
                    1 => pwm.cdtyupd1.write_with_zero(|w| w.bits(value)),
                    2 => pwm.cdtyupd2.write_with_zero(|w| w.bits(value)),
                    _ => pwm.cdtyupd3.write_with_zero(|w| w.bits(value)),
                }
            }
        }
        unsafe { pwm.scuc.write_with_zero(|w| w.updulock().set_bit()) };
        Ok(())
    }

    /// Play packed duty frames using the PDC, one frame every
    /// `periods_minus_one + 1` PWM periods. The group is stopped on return.
    /// The caller must ensure that the configured PWM clock is running.
    pub fn play(&mut self, values: &[u16], periods_minus_one: u8) -> Result<(), Error> {
        validate_values(self.mask, self.period, values, true)?;
        if periods_minus_one > 15 {
            return Err(Error::InvalidPeriod);
        }
        self.stop()?;
        if self.group_faults() != 0 {
            return Err(Error::FaultActive);
        }
        let pwm = &self.pwm.peripheral;
        let _ = pwm.isr2.read();
        unsafe {
            pwm.scm
                .write_with_zero(|w| w.bits(u32::from(self.mask) | (2 << 16)));
            pwm.scup
                .write_with_zero(|w| w.bits(u32::from(periods_minus_one)));
            pwm.tncr.write_with_zero(|w| w.bits(0));
            pwm.tpr.write_with_zero(|w| w.bits(values.as_ptr() as u32));
            pwm.tcr.write_with_zero(|w| w.bits(values.len() as u32));
            compiler_fence(Ordering::SeqCst);
            cortex_m::asm::dmb();
            pwm.ptcr.write_with_zero(|w| w.txten().set_bit());
            pwm.ena.write_with_zero(|w| w.bits(1));
        }
        let result = loop {
            if self.group_faults() != 0 {
                break Err(Error::FaultActive);
            }
            let status = pwm.isr2.read().bits();
            if status & UNRE != 0 {
                break Err(Error::Underrun);
            }
            if status & ENDTX != 0 {
                // The frame is in the duty update registers. Allow the
                // next update boundary to publish the final values.
                while pwm.isr2.read().bits() & (1 | UNRE) == 0 {
                    if self.group_faults() != 0 {
                        break;
                    }
                }
                break if self.group_faults() == 0 {
                    Ok(())
                } else {
                    Err(Error::FaultActive)
                };
            }
        };
        unsafe { pwm.ptcr.write_with_zero(|w| w.txtdis().set_bit()) };
        cortex_m::asm::dsb();
        compiler_fence(Ordering::SeqCst);
        let stopped = self.stop();
        if stopped.is_ok() {
            unsafe {
                self.pwm
                    .peripheral
                    .scm
                    .write_with_zero(|w| w.bits(u32::from(self.mask)))
            };
        }
        result.and(stopped)
    }
}

impl Drop for Synchronized<'_> {
    fn drop(&mut self) {
        if self.stop().is_ok() {
            unsafe { self.pwm.peripheral.scm.write_with_zero(|w| w.bits(0)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_channel_zero_and_whole_frames() {
        assert_eq!(channel_count(0b1011), Ok(3));
        assert_eq!(channel_count(0b1010), Err(Error::InvalidChannels));
        assert_eq!(validate_values(3, 20, &[10, 11, 19, 20], true), Ok(()));
        assert_eq!(
            validate_values(3, 20, &[10, 11, 19, 20], false),
            Err(Error::InvalidFrameCount)
        );
        assert_eq!(
            validate_values(3, 20, &[21, 0], false),
            Err(Error::InvalidDuty)
        );
    }
}
