//! Battery-domain calendar and alarm (24-hour Gregorian mode).

use crate::pac::RTC;

/// A calendar value. Weekday is numbered 1 through 7, as chosen by the application.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Each specified field must match for an alarm. Unspecified fields are ignored.
#[derive(Clone, Copy, Debug, Default)]
pub struct Alarm {
    pub month: Option<u8>,
    pub day: Option<u8>,
    pub hour: Option<u8>,
    pub minute: Option<u8>,
    pub second: Option<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidDateTime,
    InvalidAlarm,
    UnsupportedMode,
}

pub struct Rtc(RTC);

fn bcd(value: u8) -> u32 {
    u32::from((value / 10) << 4 | (value % 10))
}

fn decimal(value: u32) -> u8 {
    ((value >> 4) * 10 + (value & 15)) as u8
}

impl Rtc {
    /// Takes ownership while preserving the running calendar and alarm.
    pub fn new(rtc: RTC) -> Self {
        Self(rtc)
    }

    pub fn release(self) -> RTC {
        self.0
    }

    pub fn now(&self) -> Result<DateTime, Error> {
        if self.0.mr.read().bits() & 3 != 0 {
            return Err(Error::UnsupportedMode);
        }
        let read = || (self.0.timr.read().bits(), self.0.calr.read().bits());
        let mut first = read();
        loop {
            let second = read();
            if first == second {
                break;
            }
            first = second;
        }
        if self.0.ver.read().bits() & 3 != 0 || self.0.sr.read().bits() & (1 << 5) != 0 {
            return Err(Error::InvalidDateTime);
        }
        let (time, date) = first;
        Ok(DateTime {
            year: u16::from(decimal(date & 0x7f)) * 100 + u16::from(decimal((date >> 8) & 0xff)),
            month: decimal((date >> 16) & 0x1f),
            day: decimal((date >> 24) & 0x3f),
            weekday: ((date >> 21) & 7) as u8,
            hour: decimal((time >> 16) & 0x3f),
            minute: decimal((time >> 8) & 0x7f),
            second: decimal(time & 0x7f),
        })
    }

    /// Sets the time and date together, waiting for the slow-clock update handshake.
    pub fn set(&mut self, date: DateTime) -> Result<(), Error> {
        let leap = date.year.is_multiple_of(4)
            && (!date.year.is_multiple_of(100) || date.year.is_multiple_of(400));
        let days = [
            31,
            28 + u8::from(leap),
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        if !(1900..=2099).contains(&date.year)
            || !(1..=12).contains(&date.month)
            || !(1..=days[usize::from(date.month - 1)]).contains(&date.day)
            || !(1..=7).contains(&date.weekday)
            || date.hour > 23
            || date.minute > 59
            || date.second > 59
        {
            return Err(Error::InvalidDateTime);
        }
        if self.0.mr.read().bits() & 3 != 0 {
            return Err(Error::UnsupportedMode);
        }
        // A new update requires a fresh SEC flag following the previous update.
        while self.0.sr.read().bits() & 4 == 0 {}
        unsafe { self.0.sccr.write_with_zero(|w| w.bits(1)) };
        self.0.cr.modify(|r, w| unsafe { w.bits(r.bits() | 3) });
        while self.0.sr.read().bits() & 1 == 0 {}
        unsafe { self.0.sccr.write_with_zero(|w| w.bits(1)) };
        let time = bcd(date.hour) << 16 | bcd(date.minute) << 8 | bcd(date.second);
        let calendar = bcd(date.day) << 24
            | u32::from(date.weekday) << 21
            | bcd(date.month) << 16
            | bcd((date.year % 100) as u8) << 8
            | bcd((date.year / 100) as u8);
        unsafe { self.0.timr.write_with_zero(|w| w.bits(time)) };
        unsafe { self.0.calr.write_with_zero(|w| w.bits(calendar)) };
        self.0.cr.modify(|r, w| unsafe { w.bits(r.bits() & !3) });
        unsafe { self.0.sccr.write_with_zero(|w| w.bits(4 | (1 << 5))) };
        if self.0.ver.read().bits() & 3 != 0 {
            return Err(Error::InvalidDateTime);
        }
        Ok(())
    }

    /// Programs an alarm. Passing the default alarm disables all matches.
    pub fn set_alarm(&mut self, alarm: Alarm) -> Result<(), Error> {
        if alarm.month.is_some_and(|v| !(1..=12).contains(&v))
            || alarm.day.is_some_and(|v| !(1..=31).contains(&v))
            || alarm.hour.is_some_and(|v| v > 23)
            || alarm.minute.is_some_and(|v| v > 59)
            || alarm.second.is_some_and(|v| v > 59)
        {
            return Err(Error::InvalidAlarm);
        }
        if self.0.mr.read().bits() & 3 != 0 {
            return Err(Error::UnsupportedMode);
        }
        let time = bcd(alarm.second.unwrap_or(0))
            | bcd(alarm.minute.unwrap_or(0)) << 8
            | bcd(alarm.hour.unwrap_or(0)) << 16;
        let calendar = bcd(alarm.month.unwrap_or(1)) << 16 | bcd(alarm.day.unwrap_or(1)) << 24;
        let time_enable = u32::from(alarm.second.is_some()) << 7
            | u32::from(alarm.minute.is_some()) << 15
            | u32::from(alarm.hour.is_some()) << 23;
        let cal_enable =
            u32::from(alarm.month.is_some()) << 23 | u32::from(alarm.day.is_some()) << 31;
        self.0
            .timalr
            .modify(|r, w| unsafe { w.bits(r.bits() & !0x0080_8080) });
        self.0
            .calalr
            .modify(|r, w| unsafe { w.bits(r.bits() & !0x8080_0000) });
        unsafe { self.0.timalr.write_with_zero(|w| w.bits(time)) };
        unsafe { self.0.calalr.write_with_zero(|w| w.bits(calendar)) };
        self.clear_alarm();
        unsafe {
            self.0
                .timalr
                .write_with_zero(|w| w.bits(time | time_enable))
        };
        unsafe {
            self.0
                .calalr
                .write_with_zero(|w| w.bits(calendar | cal_enable))
        };
        if self.0.ver.read().bits() & 0xc != 0 {
            return Err(Error::InvalidAlarm);
        }
        Ok(())
    }

    pub fn alarm_pending(&self) -> bool {
        self.0.sr.read().bits() & 2 != 0
    }

    pub fn clear_alarm(&mut self) {
        unsafe { self.0.sccr.write_with_zero(|w| w.bits(2)) };
    }

    pub fn set_alarm_interrupt(&mut self, enabled: bool) {
        if enabled {
            unsafe { self.0.ier.write_with_zero(|w| w.bits(2)) };
        } else {
            unsafe { self.0.idr.write_with_zero(|w| w.bits(2)) };
        }
    }
}
