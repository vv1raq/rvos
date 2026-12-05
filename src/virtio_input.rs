//! Minimal virtio-input (keyboard) MMIO driver, polling mode.
//!
//! QEMU's `virtio-keyboard-device` appears as a virtio-mmio node with device
//! id 18. We expose the event queue as a byte stream of ASCII characters for
//! the console; only `EV_KEY` events are interpreted, with US layout and
//! Shift/CapsLock handling. The `EV_SYN`/`EV_LED` events QEMU sends are
//! ignored.

use crate::fdt::BootInfo;
use crate::sync::SpinLock;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

const MMIO_MAGIC: usize = 0x000;
const MMIO_VERSION: usize = 0x004;
const MMIO_DEVICE_ID: usize = 0x008;
const MMIO_DEVICE_FEATURES: usize = 0x010;
const MMIO_DEVICE_FEATURES_SEL: usize = 0x014;
const MMIO_DRIVER_FEATURES: usize = 0x020;
const MMIO_DRIVER_FEATURES_SEL: usize = 0x024;
const MMIO_QUEUE_SEL: usize = 0x030;
const MMIO_QUEUE_NUM_MAX: usize = 0x034;
const MMIO_QUEUE_NUM: usize = 0x038;
const MMIO_QUEUE_READY: usize = 0x044;
const MMIO_QUEUE_NOTIFY: usize = 0x050;
const MMIO_STATUS: usize = 0x070;
const MMIO_QUEUE_DESC_LOW: usize = 0x080;
const MMIO_QUEUE_DESC_HIGH: usize = 0x084;
const MMIO_QUEUE_DRIVER_LOW: usize = 0x090;
const MMIO_QUEUE_DRIVER_HIGH: usize = 0x094;
const MMIO_QUEUE_DEVICE_LOW: usize = 0x0a0;
const MMIO_QUEUE_DEVICE_HIGH: usize = 0x0a4;

const MMIO_GUEST_PAGE_SIZE: usize = 0x028;
const MMIO_QUEUE_ALIGN: usize = 0x03c;
const MMIO_QUEUE_PFN: usize = 0x040;
const PAGE_SIZE: usize = 4096;

const STATUS_ACK: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;
const STATUS_FAILED: u32 = 128;

const VIRTIO_ID_INPUT: u32 = 18;

const DESC_F_WRITE: u16 = 2;

const QUEUE_SIZE: usize = 16;
const EV_SIZE: usize = 8;
/// Offset of the used ring: aligned to the queue alignment (4096), same trick
/// as virtio-blk uses for legacy v1 (desc + 256 + 38 < 4096).
const USED_OFF: usize = 4096;

const EV_KEY: u16 = 1;

const KEY_LEFTSHIFT: u16 = 42;
const KEY_RIGHTSHIFT: u16 = 54;
const KEY_CAPSLOCK: u16 = 58;

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C, align(2))]
struct Avail {
    flags: u16,
    idx: u16,
    ring: [u16; QUEUE_SIZE],
    used_event: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UsedElem {
    id: u32,
    len: u32,
}

#[repr(C, align(4))]
struct Used {
    flags: u16,
    idx: u16,
    ring: [UsedElem; QUEUE_SIZE],
    avail_event: u16,
}

const DESC_BYTES: usize = QUEUE_SIZE * 16;
const AVAIL_BYTES: usize = 4 + QUEUE_SIZE * 2 + 2;
const USED_BYTES: usize = 4 + QUEUE_SIZE * 8 + 2;

#[repr(C, align(4096))]
struct VirtioInput {
    desc: [Desc; QUEUE_SIZE],
    avail: Avail,
    pad: [u8; USED_OFF - DESC_BYTES - AVAIL_BYTES],
    used: Used,
    pad2: [u8; 8 - USED_BYTES % 8],
    ev: [[u8; EV_SIZE]; QUEUE_SIZE],
    base: usize,
    ready: bool,
    last_used: u16,
    shift: bool,
    caps: bool,
}

const _: () = {
    assert!(core::mem::size_of::<Desc>() == 16);
    assert!(core::mem::offset_of!(VirtioInput, desc) == 0);
    assert!(core::mem::offset_of!(VirtioInput, avail) == DESC_BYTES);
    assert!(core::mem::offset_of!(VirtioInput, used) == USED_OFF);
};

impl VirtioInput {
    const fn new() -> Self {
        Self {
            desc: [Desc { addr: 0, len: 0, flags: 0, next: 0 }; QUEUE_SIZE],
            avail: Avail { flags: 0, idx: 0, ring: [0; QUEUE_SIZE], used_event: 0 },
            pad: [0; USED_OFF - DESC_BYTES - AVAIL_BYTES],
            used: Used { flags: 0, idx: 0, ring: [UsedElem { id: 0, len: 0 }; QUEUE_SIZE], avail_event: 0 },
            pad2: [0; 8 - USED_BYTES % 8],
            ev: [[0; EV_SIZE]; QUEUE_SIZE],
            base: 0,
            ready: false,
            last_used: 0,
            shift: false,
            caps: false,
        }
    }
}

static DEV: SpinLock<VirtioInput> = SpinLock::new(VirtioInput::new());

/// Decoded ASCII bytes waiting for the console.
const OUT_CAP: usize = 64;
struct Out {
    buf: [u8; OUT_CAP],
    head: usize,
    tail: usize,
}

impl Out {
    const fn new() -> Self {
        Self { buf: [0; OUT_CAP], head: 0, tail: 0 }
    }
    fn push(&mut self, b: u8) {
        let next = (self.tail + 1) % OUT_CAP;
        if next != self.head {
            self.buf[self.tail] = b;
            self.tail = next;
        }
    }
    fn pop(&mut self) -> Option<u8> {
        if self.head == self.tail {
            return None;
        }
        let b = self.buf[self.head];
        self.head = (self.head + 1) % OUT_CAP;
        Some(b)
    }
}

static OUT: SpinLock<Out> = SpinLock::new(Out::new());

#[inline(always)]
unsafe fn mmio_write32(base: usize, off: usize, val: u32) {
    write_volatile((base + off) as *mut u32, val);
}
#[inline(always)]
unsafe fn mmio_read32(base: usize, off: usize) -> u32 {
    read_volatile((base + off) as *const u32)
}

fn phys_addr<T>(r: &T) -> u64 {
    r as *const T as usize as u64
}

pub fn init(info: &BootInfo) {
    for i in 0..info.virtio_mmio_n {
        let (base, _size, _irq) = info.virtio_mmio[i];
        unsafe {
            let magic = mmio_read32(base, MMIO_MAGIC);
            let ver = mmio_read32(base, MMIO_VERSION);
            let dev = mmio_read32(base, MMIO_DEVICE_ID);
            if magic != 0x7472_6976 || (ver != 1 && ver != 2) || dev != VIRTIO_ID_INPUT {
                continue;
            }
            if try_init(base).is_ok() {
                crate::kprintln!("VIN  virtio-keyboard at {:#x}", base);
                return;
            }
        }
    }
}

unsafe fn try_init(base: usize) -> Result<(), ()> {
    mmio_write32(base, MMIO_STATUS, 0);
    mmio_write32(base, MMIO_STATUS, STATUS_ACK);
    mmio_write32(base, MMIO_STATUS, STATUS_ACK | STATUS_DRIVER);

    let modern = mmio_read32(base, MMIO_VERSION) == 2;
    let mut status = STATUS_ACK | STATUS_DRIVER;

    if modern {
        mmio_write32(base, MMIO_DEVICE_FEATURES_SEL, 0);
        let _ = mmio_read32(base, MMIO_DEVICE_FEATURES);
        mmio_write32(base, MMIO_DRIVER_FEATURES_SEL, 0);
        mmio_write32(base, MMIO_DRIVER_FEATURES, 0);
        mmio_write32(base, MMIO_DEVICE_FEATURES_SEL, 1);
        let feat1 = mmio_read32(base, MMIO_DEVICE_FEATURES);
        mmio_write32(base, MMIO_DRIVER_FEATURES_SEL, 1);
        // VIRTIO_F_VERSION_1 is bit 0 of the second feature word.
        mmio_write32(base, MMIO_DRIVER_FEATURES, feat1 & 1);
        status |= STATUS_FEATURES_OK;
        mmio_write32(base, MMIO_STATUS, status);
        if mmio_read32(base, MMIO_STATUS) & STATUS_FEATURES_OK == 0 {
            mmio_write32(base, MMIO_STATUS, STATUS_FAILED);
            return Err(());
        }
    } else {
        mmio_write32(base, MMIO_GUEST_PAGE_SIZE, PAGE_SIZE as u32);
        mmio_write32(base, MMIO_QUEUE_ALIGN, PAGE_SIZE as u32);
        mmio_write32(base, MMIO_DRIVER_FEATURES_SEL, 0);
        mmio_write32(base, MMIO_DRIVER_FEATURES, 0);
    }

    mmio_write32(base, MMIO_QUEUE_SEL, 0);
    let qmax = mmio_read32(base, MMIO_QUEUE_NUM_MAX) as usize;
    if qmax < QUEUE_SIZE || qmax == 0 {
        mmio_write32(base, MMIO_STATUS, STATUS_FAILED);
        return Err(());
    }
    mmio_write32(base, MMIO_QUEUE_NUM, QUEUE_SIZE as u32);

    let mut dev = DEV.lock();
    dev.base = base;
    dev.ready = false;
    dev.last_used = 0;
    dev.shift = false;
    dev.caps = false;
    dev.avail.flags = 0;
    dev.avail.idx = 0;
    dev.avail.used_event = 0;
    dev.used.flags = 0;
    dev.used.idx = 0;
    dev.used.avail_event = 0;

    if modern {
        let desc = phys_addr(&dev.desc);
        let avail = phys_addr(&dev.avail);
        let used = phys_addr(&dev.used);
        mmio_write32(base, MMIO_QUEUE_DESC_LOW, desc as u32);
        mmio_write32(base, MMIO_QUEUE_DESC_HIGH, (desc >> 32) as u32);
        mmio_write32(base, MMIO_QUEUE_DRIVER_LOW, avail as u32);
        mmio_write32(base, MMIO_QUEUE_DRIVER_HIGH, (avail >> 32) as u32);
        mmio_write32(base, MMIO_QUEUE_DEVICE_LOW, used as u32);
        mmio_write32(base, MMIO_QUEUE_DEVICE_HIGH, (used >> 32) as u32);
        mmio_write32(base, MMIO_QUEUE_READY, 1);
    } else {
        let pfn = (phys_addr(&dev.desc) >> 12) as u32;
        mmio_write32(base, MMIO_QUEUE_PFN, pfn);
        if mmio_read32(base, MMIO_QUEUE_PFN) != pfn {
            mmio_write32(base, MMIO_STATUS, STATUS_FAILED);
            return Err(());
        }
    }

    status |= STATUS_DRIVER_OK;
    mmio_write32(base, MMIO_STATUS, status);
    dev.ready = true;

    // Pre-post one descriptor per event buffer.
    for i in 0..QUEUE_SIZE {
        dev.desc[i] = Desc {
            addr: phys_addr(&dev.ev[i]),
            len: EV_SIZE as u32,
            flags: DESC_F_WRITE,
            next: 0,
        };
        dev.avail.ring[i] = i as u16;
    }
    fence(Ordering::SeqCst);
    dev.avail.idx = QUEUE_SIZE as u16;
    fence(Ordering::SeqCst);
    mmio_write32(base, MMIO_QUEUE_NOTIFY, 0);
    Ok(())
}

/// Pops one decoded ASCII byte, polling the device queue when empty.
pub fn read_byte() -> Option<u8> {
    if let Some(b) = OUT.lock().pop() {
        return Some(b);
    }
    poll();
    OUT.lock().pop()
}

fn poll() {
    let mut decoded = [0u8; 32];
    let mut n = 0usize;
    {
        let mut dev = DEV.lock();
        if !dev.ready {
            return;
        }
        let mut used_idx = unsafe { read_volatile(&dev.used.idx) };
        let mut posted = false;
        while dev.last_used != used_idx {
            fence(Ordering::Acquire);
            let slot = dev.last_used as usize % QUEUE_SIZE;
            let id = dev.used.ring[slot].id as usize;
            if id < QUEUE_SIZE {
                let ev = &dev.ev[id];
                let ty = u16::from_le_bytes([ev[0], ev[1]]);
                let code = u16::from_le_bytes([ev[2], ev[3]]);
                let value = u32::from_le_bytes([ev[4], ev[5], ev[6], ev[7]]);
                if ty == EV_KEY {
                    match code {
                        KEY_LEFTSHIFT | KEY_RIGHTSHIFT => dev.shift = value != 0,
                        KEY_CAPSLOCK => {
                            if value == 1 {
                                dev.caps = !dev.caps;
                            }
                        }
                        _ => {
                            if value != 0 && n < decoded.len() {
                                if let Some(ch) = translate(code, dev.shift, dev.caps) {
                                    decoded[n] = ch;
                                    n += 1;
                                }
                            }
                        }
                    }
                }
                // Give the buffer back to the device.
                let ai = dev.avail.idx as usize % QUEUE_SIZE;
                dev.avail.ring[ai] = id as u16;
                fence(Ordering::SeqCst);
                dev.avail.idx = dev.avail.idx.wrapping_add(1);
                posted = true;
            }
            dev.last_used = dev.last_used.wrapping_add(1);
            used_idx = unsafe { read_volatile(&dev.used.idx) };
        }
        if posted {
            fence(Ordering::SeqCst);
            unsafe { mmio_write32(dev.base, MMIO_QUEUE_NOTIFY, 0) };
        }
    }
    if n > 0 {
        let mut out = OUT.lock();
        for &b in &decoded[..n] {
            out.push(b);
        }
    }
}

/// US layout translation. `caps` only affects letters, as on a real keyboard.
fn translate(code: u16, shift: bool, caps: bool) -> Option<u8> {
    let letter = |lower: u8| {
        if shift ^ caps {
            lower.to_ascii_uppercase()
        } else {
            lower
        }
    };
    Some(match code {
        2 => if shift { b'!' } else { b'1' },
        3 => if shift { b'@' } else { b'2' },
        4 => if shift { b'#' } else { b'3' },
        5 => if shift { b'$' } else { b'4' },
        6 => if shift { b'%' } else { b'5' },
        7 => if shift { b'^' } else { b'6' },
        8 => if shift { b'&' } else { b'7' },
        9 => if shift { b'*' } else { b'8' },
        10 => if shift { b'(' } else { b'9' },
        11 => if shift { b')' } else { b'0' },
        12 => if shift { b'_' } else { b'-' },
        13 => if shift { b'+' } else { b'=' },
        14 => 0x7f, // backspace
        15 => b'\t',
        16 => letter(b'q'),
        17 => letter(b'w'),
        18 => letter(b'e'),
        19 => letter(b'r'),
        20 => letter(b't'),
        21 => letter(b'y'),
        22 => letter(b'u'),
        23 => letter(b'i'),
        24 => letter(b'o'),
        25 => letter(b'p'),
        26 => if shift { b'{' } else { b'[' },
        27 => if shift { b'}' } else { b']' },
        28 => b'\r',
        96 => b'\r', // keypad enter
        30 => letter(b'a'),
        31 => letter(b's'),
        32 => letter(b'd'),
        33 => letter(b'f'),
        34 => letter(b'g'),
        35 => letter(b'h'),
        36 => letter(b'j'),
        37 => letter(b'k'),
        38 => letter(b'l'),
        39 => if shift { b':' } else { b';' },
        40 => if shift { b'"' } else { b'\'' },
        41 => if shift { b'~' } else { b'`' },
        43 => if shift { b'|' } else { b'\\' },
        44 => letter(b'z'),
        45 => letter(b'x'),
        46 => letter(b'c'),
        47 => letter(b'v'),
        48 => letter(b'b'),
        49 => letter(b'n'),
        50 => letter(b'm'),
        51 => if shift { b'<' } else { b',' },
        52 => if shift { b'>' } else { b'.' },
        53 => if shift { b'?' } else { b'/' },
        55 => b'*', // keypad *
        57 => b' ',
        71 => b'7', // keypad
        72 => b'8',
        73 => b'9',
        74 => b'-',
        75 => b'4',
        76 => b'5',
        77 => b'6',
        78 => b'+',
        79 => b'1',
        80 => b'2',
        81 => b'3',
        82 => b'0',
        83 => b'.',
        _ => return None,
    })
}
