//! GIC-v3 driver для QEMU virt.
//!
//! Платформенный probe только передаёт адреса из DT в `crate::gic`, где живёт
//! вся инициализация: distributor, redistributor текущего CPU и системные
//! регистры ICC_*. Дублировать MMIO-инициализацию здесь не нужно: старый
//! вариант ждал `GICR_CTLR.RWP` вместо `GICR_WAKER.ChildrenAsleep` и вешал boot
//! (RWP в норме равен 0, поэтому `while RWP == 0` не завершался никогда).

use crate::gic;
use crate::platform::{self, Driver, DriverError, PlatformDevice};

fn gicv3_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    let (dist_base, dist_size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    let (redist_base, redist_size) = dev.get_resource_mem(1).ok_or(DriverError::NoMemory)?;

    kprintln!(
        "gicv3: dist={:#x} size={:#x}, redist={:#x} size={:#x}",
        dist_base,
        dist_size,
        redist_base,
        redist_size
    );

    unsafe { gic::init(dist_base, redist_base, redist_size) }.map_err(|e| {
        kprintln!("gicv3: init failed: {}", e);
        DriverError::Timeout
    })?;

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
    gic::enable_irq(intid, 0x80);
}

/// Отправляет SGI текущему CPU. В GICv3 с affinity routing SGI шлётся через
/// ICC_SGI1R_EL1, а не через legacy GICD_SGIR (0x0F00).
pub fn gicv3_send_sgi(intid: u32, _target_mask: u32) {
    gic::send_sgi_self(intid);
}
