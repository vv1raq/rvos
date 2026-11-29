//! PL011 UART driver для QEMU virt

use crate::platform::{self, Driver, DriverError, PlatformDevice};
use core::ptr::{read_volatile, write_volatile};

const DR: usize = 0x00;
const FR: usize = 0x18;
const LCRH: usize = 0x2C;
const CR: usize = 0x30;
const IMSC: usize = 0x38;
const ICR: usize = 0x44;

const FR_TXFF: u32 = 1 << 5;
const FR_RXFE: u32 = 1 << 4;
const CR_UARTEN: u32 = 1 << 0;
const CR_TXE: u32 = 1 << 8;
const CR_RXE: u32 = 1 << 9;
const LCRH_WLEN_8: u32 = 3 << 5;
const LCRH_FEN: u32 = 1 << 4;

#[derive(Clone, Copy)]
struct Pl011Dev {
    base: usize,
}

impl Pl011Dev {
    fn init(&self) {
        unsafe {
            write_volatile((self.base + CR) as *mut u32, 0);
            write_volatile((self.base + ICR) as *mut u32, 0x7ff);
            write_volatile((self.base + LCRH) as *mut u32, LCRH_WLEN_8 | LCRH_FEN);
            write_volatile((self.base + IMSC) as *mut u32, 0);
            write_volatile((self.base + CR) as *mut u32, CR_UARTEN | CR_TXE | CR_RXE);
        }
    }

    fn putc(&self, b: u8) {
        unsafe {
            while read_volatile((self.base + FR) as *const u32) & FR_TXFF != 0 {}
            write_volatile((self.base + DR) as *mut u32, b as u32);
        }
    }

    fn getc(&self) -> Option<u8> {
        unsafe {
            if read_volatile((self.base + FR) as *const u32) & FR_RXFE != 0 {
                None
            } else {
                Some((read_volatile((self.base + DR) as *const u32) & 0xff) as u8)
            }
        }
    }
}

static mut PL011_INST: Option<Pl011Dev> = None;

fn pl011_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    let (base, size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    kprintln!("pl011: probe at {:#x} size={:#x}", base, size);
    unsafe {
        PL011_INST = Some(Pl011Dev { base });
        PL011_INST.as_ref().unwrap().init();
    }
    kprintln!("pl011: initialized");
    Ok(())
}

static PL011_DRIVER: Driver = Driver {
    name: "pl011",
    compatible: ["arm,pl011", "", "", "", "", "", "", ""],
    compatible_n: 1,
    probe: pl011_probe,
    remove: None,
};

pub fn register_driver() -> Result<(), DriverError> {
    platform::driver_register(&PL011_DRIVER)
}

pub fn pl011_putc(b: u8) {
    unsafe {
        if let Some(dev) = &PL011_INST {
            dev.putc(b);
        }
    }
}

pub fn pl011_getc() -> Option<u8> {
    unsafe {
        if let Some(dev) = &PL011_INST {
            return dev.getc();
        }
    }
    None
}