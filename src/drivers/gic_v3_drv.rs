//! GIC-v3 driver для QEMU virt

use crate::platform::{self, Driver, DriverError, PlatformDevice};
use crate::sync::SpinLock;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

// GICD (Distributor) registers
const GICD_CTLR: usize = 0x0000;
const GICD_TYPER: usize = 0x0004;
const GICD_IIDR: usize = 0x0008;
const GICD_IGROUPR: usize = 0x0080;
const GICD_ISENABLER: usize = 0x0100;
const GICD_ICENABLER: usize = 0x0180;
const GICD_ISPENDR: usize = 0x0200;
const GICD_ICPENDR: usize = 0x0280;
const GICD_ISACTIVER: usize = 0x0300;
const GICD_ICACTIVER: usize = 0x0380;
const GICD_IPRIORITYR: usize = 0x0400;
const GICD_ITARGETSR: usize = 0x0800;
const GICD_ICFGR: usize = 0x0C00;
const GICD_IGRPMODR: usize = 0x0D00;

// GICR (Redistributor) registers (per CPU)
const GICR_CTLR: usize = 0x0000;
const GICR_IIDR: usize = 0x0004;
const GICR_TYPER: usize = 0x0008;
const GICR_WAKER: usize = 0x0014;
const GICR_IGROUPR0: usize = 0x0080;
const GICR_ISENABLER0: usize = 0x0100;
const GICR_ICENABLER0: usize = 0x0180;
const GICR_ISPENDR0: usize = 0x0200;
const GICR_ICPENDR0: usize = 0x0280;
const GICR_IPRIORITYR: usize = 0x0400;
const GICR_ICFGR0: usize = 0x0C00;
const GICR_ICFGR1: usize = 0x0C04;

// GICR offsets for each CPU
const GICR_RD_BASE_SIZE: usize = 0x20000; // 128KB per redistributor
const GICR_SGI_BASE: usize = 0x10000; // SGI/PPI base within redistributor

static GICD_BASE: SpinLock<Option<usize>> = SpinLock::new(None);
static GICR_BASE: SpinLock<Option<usize>> = SpinLock::new(None);
static GIC_INIT_DONE: AtomicBool = AtomicBool::new(false);

fn gicv3_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    let (dist_base, dist_size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    let (redist_base, redist_size) = dev.get_resource_mem(1).ok_or(DriverError::NoMemory)?;
    
    kprintln!("gicv3: dist={:#x} size={:#x}, redist={:#x} size={:#x}", dist_base, dist_size, redist_base, redist_size);
    
    unsafe {
        // Инициализация Distributor
        write_volatile((dist_base + GICD_CTLR) as *mut u32, 0); // Disable
        
        // Make all interrupts Group 1 (non-secure)
        for i in 0..32 {
            write_volatile((dist_base + GICD_IGROUPR + i * 4) as *mut u32, 0xFFFF_FFFF);
        }
        
        // Clear all pending, disable all
        for i in 0..32 {
            write_volatile((dist_base + GICD_ICENABLER + i * 4) as *mut u32, 0xFFFF_FFFF);
            write_volatile((dist_base + GICD_ICPENDR + i * 4) as *mut u32, 0xFFFF_FFFF);
        }
        
        // Set all priorities to default (0x80)
        for i in 0..256 {
            write_volatile((dist_base + GICD_IPRIORITYR + i * 4) as *mut u32, 0x8080_8080);
        }
        
        // Enable distributor: Group1 enable
        write_volatile((dist_base + GICD_CTLR) as *mut u32, 0x02); // EnableGrp1
        
        // Инициализация Redistributor (для CPU0)
        let rd_base = redist_base;
        write_volatile((rd_base + GICR_CTLR) as *mut u32, 0); // Disable
        
        // Wait for ChildrenAsleep
        while read_volatile((rd_base + GICR_CTLR) as *const u32) & (1 << 31) == 0 {
            core::hint::spin_loop();
        }
        
        // Clear ProcessorSleep
        write_volatile((rd_base + GICR_WAKER) as *mut u32, 0);
        
        // Wait for ChildrenAsleep cleared
        while read_volatile((rd_base + GICR_CTLR) as *const u32) & (1 << 31) != 0 {
            core::hint::spin_loop();
        }
        
        // Make SGI/PPI Group 1
        for i in 0..2 {
            write_volatile((rd_base + GICR_SGI_BASE + GICR_IGROUPR0 + i * 4) as *mut u32, 0xFFFF_FFFF);
        }
        
        // Clear pending, disable all SGI/PPI
        for i in 0..2 {
            write_volatile((rd_base + GICR_SGI_BASE + GICR_ICENABLER0 + i * 4) as *mut u32, 0xFFFF_FFFF);
            write_volatile((rd_base + GICR_SGI_BASE + GICR_ICPENDR0 + i * 4) as *mut u32, 0xFFFF_FFFF);
        }
        
        // Set priorities
        for i in 0..32 {
            write_volatile((rd_base + GICR_SGI_BASE + GICR_IPRIORITYR + i * 4) as *mut u32, 0x8080_8080);
        }
        
        // Enable redistributor
        write_volatile((rd_base + GICR_CTLR) as *mut u32, 0x01);
        
        *GICD_BASE.lock() = Some(dist_base);
        *GICR_BASE.lock() = Some(redist_base);
    }
    
    GIC_INIT_DONE.store(true, Ordering::Release);
    kprintln!("gicv3: initialized");
    Ok(())
}

static GICV3_DRIVER: Driver = Driver {
    name: "gic-v3",
    compatible: ["arm,gic-v3", "", "", "", "", "", "", ""],
    compatible_n: 1,
    probe: gicv3_probe,
    remove: None,
};

pub fn register_driver() -> Result<(), DriverError> {
    platform::driver_register(&GICV3_DRIVER)
}

pub fn gicv3_enable_irq(intid: u32) {
    if !GIC_INIT_DONE.load(Ordering::Acquire) { return; }
    let dist = *GICD_BASE.lock();
    if let Some(dist) = dist {
        if intid < 1024 {
            let reg = (intid / 32) as usize;
            let bit = (intid % 32) as u32;
            let offset = dist + GICD_ISENABLER + reg * 4;
            unsafe {
                write_volatile(offset as *mut u32, 1u32 << bit);
            }
        }
    }
}

pub fn gicv3_send_sgi(intid: u32, target_mask: u32) {
    if !GIC_INIT_DONE.load(Ordering::Acquire) { return; }
    // SGI: write to GICD_SGIR (0x0F00)
    let dist = *GICD_BASE.lock();
    if let Some(dist) = dist {
        let val = ((target_mask as u64) << 16) | (intid as u64);
        unsafe {
            write_volatile((dist + 0x0F00) as *mut u64, val);
        }
    }
}