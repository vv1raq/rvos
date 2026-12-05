//! Minimal QEMU fw_cfg (MMIO + DMA) client.
//!
//! Only what is needed to configure the `ramfb` device: look up a file in the
//! fw_cfg directory and write its contents. QEMU removed plain data-port
//! writes in 2.4, so config blobs must go through the DMA interface.
//!
//! The MMIO register bank is big-endian; data is transferred byte by byte
//! (or as a single wide DMA register write) to stay endian-neutral.
//!
//! QEMU `virt` exposes it at 0x0902_0000 (`fw-cfg@9020000`):
//! data at +0x00, selector at +0x08, DMA address at +0x10.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

const FW_CFG_BASE: usize = 0x0902_0000;
const REG_DATA: usize = 0x00;
const REG_SELECTOR: usize = 0x08;
const REG_DMA: usize = 0x10;

const SIG_QEMU: [u8; 4] = *b"QEMU";
const FW_CFG_FILE_DIR: u16 = 0x19;
/// DRM_FORMAT_XRGB8888 (`fourcc_code('X','R','2','4')`).
pub const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258;

const DMA_CTL_SELECT: u32 = 0x08;
const DMA_CTL_WRITE: u32 = 0x10;

pub struct FwCfg {
    base: usize,
}

impl FwCfg {
    /// Returns a client if a QEMU fw_cfg signature is present.
    pub unsafe fn probe() -> Option<Self> {
        let fw = Self { base: FW_CFG_BASE };
        fw.select(0);
        let mut sig = [0u8; 4];
        for b in &mut sig {
            *b = fw.read_u8();
        }
        if sig == SIG_QEMU { Some(fw) } else { None }
    }

    fn select(&self, sel: u16) {
        // The selector register is 16-bit big-endian.
        unsafe { write_volatile((self.base + REG_SELECTOR) as *mut u16, sel.to_be()) };
    }

    fn read_u8(&self) -> u8 {
        unsafe { read_volatile((self.base + REG_DATA) as *const u8) }
    }

    fn read_be16(&self) -> u16 {
        u16::from_be_bytes([self.read_u8(), self.read_u8()])
    }

    fn read_be32(&self) -> u32 {
        let mut b = [0u8; 4];
        for x in &mut b {
            *x = self.read_u8();
        }
        u32::from_be_bytes(b)
    }

    /// Looks up a file by name in `FW_CFG_FILE_DIR`; returns its selector.
    fn find_file(&self, name: &str) -> Option<u16> {
        self.select(FW_CFG_FILE_DIR);
        let count = self.read_be32();
        for _ in 0..count {
            let _size = self.read_be32();
            let sel = self.read_be16();
            let _reserved = self.read_be16();
            let mut fname = [0u8; 56];
            for b in &mut fname {
                *b = self.read_u8();
            }
            let len = fname.iter().position(|&c| c == 0).unwrap_or(fname.len());
            if &fname[..len] == name.as_bytes() {
                return Some(sel);
            }
        }
        None
    }

    /// Writes `data` into the fw_cfg file selected by `sel` using the DMA
    /// interface (`struct FWCfgDmaAccess`: control, length, address — all
    /// big-endian, 16 bytes total).
    ///
    /// The descriptor must be 8-byte aligned and live at a guest-physical
    /// address; the kernel is identity-mapped, so a stack slot works.
    fn dma_write(&self, sel: u16, data: &[u8]) -> bool {
        #[repr(C, align(8))]
        struct DmaAccess {
            control: u32,
            length: u32,
            address: u64,
        }
        let dma = DmaAccess {
            control: ((u32::from(sel) << 16) | DMA_CTL_SELECT | DMA_CTL_WRITE).to_be(),
            length: (data.len() as u32).to_be(),
            address: (data.as_ptr() as u64).to_be(),
        };
        let dma_addr = core::ptr::addr_of!(dma) as u64;
        unsafe {
            // Writing the guest-physical address of the DMA descriptor
            // starts the transfer (synchronously).
            write_volatile((self.base + REG_DMA) as *mut u64, dma_addr.to_be());
        }
        fence(Ordering::SeqCst);
        // QEMU clears `control` once the transfer is done, or sets ERROR. The
        // device writes the descriptor behind our back, so read it volatile.
        let control = unsafe { read_volatile(core::ptr::addr_of!(dma.control)) };
        u32::from_be(control) == 0
    }

    /// Configures QEMU `ramfb` with an XRGB8888 framebuffer.
    ///
    /// `addr` is a guest-physical address with `stride` bytes per scanline.
    pub fn set_ramfb(&self, addr: u64, width: u32, height: u32, stride: u32) -> bool {
        let Some(sel) = self.find_file("etc/ramfb") else { return false };
        // struct RAMFBCfg { u64 addr; u32 fourcc; u32 flags; u32 width; u32 height; u32 stride; }
        let mut cfg = [0u8; 28];
        cfg[0..8].copy_from_slice(&addr.to_be_bytes());
        cfg[8..12].copy_from_slice(&DRM_FORMAT_XRGB8888.to_be_bytes());
        cfg[12..16].copy_from_slice(&0u32.to_be_bytes());
        cfg[16..20].copy_from_slice(&width.to_be_bytes());
        cfg[20..24].copy_from_slice(&height.to_be_bytes());
        cfg[24..28].copy_from_slice(&stride.to_be_bytes());
        self.dma_write(sel, &cfg)
    }
}
