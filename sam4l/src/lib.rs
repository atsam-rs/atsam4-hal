//! Experimental ATSAM4LC8C bring-up. Hardware validation is pending.
#![no_std]

pub use atsam4lc8c_pac as pac;

pub mod clock;
pub mod gpio;
pub mod serial;
