//! Ramoops persistent RAM console for SM6375 (Poco X4 Pro / veux)
//!
//! Hardware: ramoops region at 0xd0000000 (2 MiB from DTB)
//! Layout (per DTB record-size/pmsg-size):
//!   0xd0000000 .. 0xd0100000  (1 MiB) — record-size (dmesg-ramoops-0)
//!   0xd0100000 .. 0xd0200000  (1 MiB) — pmsg-size (pmsg-ramoops-0)
//!
//! We use the record-size zone with "DBGC" header format.
//! On boot, Android's ramoops driver will parse this and expose
//! /sys/fs/pstore/dmesg-ramoops-0

use core::ptr::write_volatile;
use core::sync::atomic::{AtomicUsize, Ordering};

pub const RAMOOPS_BASE: usize = 0xd000_0000;
pub const RAMOOPS_SIZE: usize = 0x200_000;   // 2 MiB (entire region from DTB)
const RECORD_SIZE: usize = 0x100_000;        // 1 MiB (record-size zone)
const PERSISTENT_RAM_SIG: u32 = 0x4347_4244; // "DBGC" in little-endian

static OFFSET: AtomicUsize = AtomicUsize::new(0);

/// Initialize the ramoops header.
/// Must be called before MMU is enabled (identity mapping).
pub fn init() {
    unsafe {
        let hdr = RAMOOPS_BASE as *mut u32;
        write_volatile(hdr.add(0), PERSISTENT_RAM_SIG);
        write_volatile(hdr.add(1), 0); // start offset = 0
        write_volatile(hdr.add(2), 0); // size = 0
    }
    OFFSET.store(0, Ordering::SeqCst);
}

/// Write bytes to the ramoops record buffer.
/// Header is 12 bytes (sig, start, size), data follows.
pub fn write_bytes(bytes: &[u8]) {
    let max_data = RECORD_SIZE.saturating_sub(12);
    let data_base = (RAMOOPS_BASE + 12) as *mut u8;
    let hdr = RAMOOPS_BASE as *mut u32;

    for &b in bytes {
        let pos = OFFSET.fetch_add(1, Ordering::SeqCst);
        if pos < max_data {
            unsafe {
                write_volatile(data_base.add(pos), b);
                write_volatile(hdr.add(2), (pos + 1) as u32);
            }
        }
    }
}