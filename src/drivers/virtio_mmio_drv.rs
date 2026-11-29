//! VirtIO MMIO driver для QEMU virt

use crate::platform::{self, Driver, DriverError, PlatformDevice};
use crate::sync::SpinLock;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

const VIRTIO_MMIO_MAGIC_VALUE: usize = 0x000;
const VIRTIO_MMIO_VERSION: usize = 0x004;
const VIRTIO_MMIO_DEVICE_ID: usize = 0x008;
const VIRTIO_MMIO_VENDOR_ID: usize = 0x00C;
const VIRTIO_MMIO_DEVICE_FEATURES: usize = 0x010;
const VIRTIO_MMIO_DRIVER_FEATURES: usize = 0x020;
const VIRTIO_MMIO_GUEST_PAGE_SIZE: usize = 0x028;
const VIRTIO_MMIO_QUEUE_SEL: usize = 0x030;
const VIRTIO_MMIO_QUEUE_NUM_MAX: usize = 0x034;
const VIRTIO_MMIO_QUEUE_NUM: usize = 0x038;
const VIRTIO_MMIO_QUEUE_ALIGN: usize = 0x03C;
const VIRTIO_MMIO_QUEUE_PFN: usize = 0x040;
const VIRTIO_MMIO_QUEUE_READY: usize = 0x044;
const VIRTIO_MMIO_QUEUE_NOTIFY: usize = 0x050;
const VIRTIO_MMIO_INTERRUPT_STATUS: usize = 0x060;
const VIRTIO_MMIO_INTERRUPT_ACK: usize = 0x064;
const VIRTIO_MMIO_STATUS: usize = 0x070;

const VIRTIO_STATUS_ACKNOWLEDGE: u32 = 1;
const VIRTIO_STATUS_DRIVER: u32 = 2;
const VIRTIO_STATUS_DRIVER_OK: u32 = 4;
const VIRTIO_STATUS_FEATURES_OK: u32 = 8;
const VIRTIO_STATUS_DEVICE_NEEDS_RESET: u32 = 64;
const VIRTIO_STATUS_FAILED: u32 = 128;

static VIRTIO_DEVICES: SpinLock<[(usize, u32); 8]> = SpinLock::new([(0, 0); 8]);
static VIRTIO_COUNT: AtomicUsize = AtomicUsize::new(0);

fn virtio_mmio_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    let (base, size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    let irq = dev.get_resource_irq(0).map(|i| i.number).unwrap_or(0);
    
    kprintln!("virtio_mmio: probe at {:#x} size={:#x} irq={}", base, size, irq);
    
    unsafe {
        let magic = read_volatile((base + VIRTIO_MMIO_MAGIC_VALUE) as *const u32);
        let version = read_volatile((base + VIRTIO_MMIO_VERSION) as *const u32);
        let device_id = read_volatile((base + VIRTIO_MMIO_DEVICE_ID) as *const u32);
        let vendor_id = read_volatile((base + VIRTIO_MMIO_VENDOR_ID) as *const u32);
        
        if magic != 0x74726976 { // "virt"
            kprintln!("virtio_mmio: bad magic {:#x} at {:#x}", magic, base);
            return Err(DriverError::NotSupported);
        }
        
        kprintln!("virtio_mmio: device at {:#x}: id={}, vendor={:#x}, version={}", 
                  base, device_id, vendor_id, version);
        
        // Reset device
        write_volatile((base + VIRTIO_MMIO_STATUS) as *mut u32, 0);
        
        // Acknowledge
        write_volatile((base + VIRTIO_MMIO_STATUS) as *mut u32, VIRTIO_STATUS_ACKNOWLEDGE);
        
        // Driver
        write_volatile((base + VIRTIO_MMIO_STATUS) as *mut u32, 
                      VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
        
        // Read device features
        let device_features = read_volatile((base + VIRTIO_MMIO_DEVICE_FEATURES) as *const u32);
        kprintln!("virtio_mmio: device features={:#x}", device_features);
        
        // Accept features (none for now)
        write_volatile((base + VIRTIO_MMIO_DRIVER_FEATURES) as *mut u32, 0);
        
        // Features OK
        let mut status = read_volatile((base + VIRTIO_MMIO_STATUS) as *const u32);
        status |= VIRTIO_STATUS_FEATURES_OK;
        write_volatile((base + VIRTIO_MMIO_STATUS) as *mut u32, status);
        
        // Driver OK
        status |= VIRTIO_STATUS_DRIVER_OK;
        write_volatile((base + VIRTIO_MMIO_STATUS) as *mut u32, status);
        
        kprintln!("virtio_mmio: device at {:#x} initialized (type={})", base, device_id);
        
        // Store device info
        let mut devices = VIRTIO_DEVICES.lock();
        let count = VIRTIO_COUNT.load(Ordering::Acquire);
        if count < 8 {
            devices[count] = (base, device_id);
            VIRTIO_COUNT.store(count + 1, Ordering::Release);
        }
    }
    
    Ok(())
}

static VIRTIO_MMIO_DRIVER: Driver = Driver {
    name: "virtio-mmio",
    compatible: ["virtio,mmio", "", "", "", "", "", "", ""],
    compatible_n: 1,
    probe: virtio_mmio_probe,
    remove: None,
};

pub fn register_driver() -> Result<(), DriverError> {
    platform::driver_register(&VIRTIO_MMIO_DRIVER)
}

pub fn list_devices() {
    let devices = VIRTIO_DEVICES.lock();
    let count = VIRTIO_COUNT.load(Ordering::Acquire);
    for i in 0..count {
        kprintln!("virtio_mmio[{}] base={:#x} device_id={}", i, devices[i].0, devices[i].1);
    }
}