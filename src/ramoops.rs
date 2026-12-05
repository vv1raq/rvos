use core::ptr::write_volatile;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub const RAMOOPS_BASE: usize = 0xd000_0000;
pub const RAMOOPS_SIZE: usize = 0x200_000;   // 2 MiB (entire region from DTB)
const RECORD_SIZE: usize = 0x100_000;        // 1 MiB (record-size zone)
const PERSISTENT_RAM_SIG: u32 = 0x4347_4244; // "DBGC" in little-endian

static OFFSET: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Включает ramoops только если регион 0xd0000000 реально присутствует в памяти.
pub fn enable() {
    ENABLED.store(true, Ordering::SeqCst);
    init();
}

pub fn init() {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    unsafe {
        let hdr = RAMOOPS_BASE as *mut u32;
        write_volatile(hdr.add(0), PERSISTENT_RAM_SIG);
        write_volatile(hdr.add(1), 0); // start offset = 0
        write_volatile(hdr.add(2), 0); // size = 0
    }
    OFFSET.store(0, Ordering::SeqCst);
}

pub fn write_bytes(bytes: &[u8]) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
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
