//! Generic Timer driver (ARMv8 architected timer).
//!
//! Драйвер только сообщает параметры из DT/CNTFRQ. Реальным периодическим
//! таймером владеет `crate::timer` (CNTP_*): именно его перезаряжает
//! `irq::irq_handler`. Раньше probe включал CNTV_* с TVAL=0, а обработчик
//! снимал запрос у CNTP_* — после размаскирования IRQ получался шторм.

use crate::platform::{self, Driver, DriverError, PlatformDevice};
use crate::timer;
use core::sync::atomic::{AtomicU32, Ordering};

static TIMER_FREQ: AtomicU32 = AtomicU32::new(0);
static TIMER_INTID: AtomicU32 = AtomicU32::new(0);

fn timer_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    // Timer node в DTB обычно не имеет reg, но может иметь interrupts
    if let Some(irq) = dev.get_resource_irq(0) {
        TIMER_INTID.store(irq.number, Ordering::Release);
    }

    // Частота читается из CNTFRQ_EL0 (установлена прошивкой)
    let freq: u64;
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq);
    }
    if freq == 0 {
        // Fallback: 100MHz для QEMU
        TIMER_FREQ.store(100_000_000, Ordering::Release);
    } else {
        TIMER_FREQ.store(freq as u32, Ordering::Release);
    }

    kprintln!(
        "timer: freq={} Hz, intid={}",
        TIMER_FREQ.load(Ordering::Acquire),
        TIMER_INTID.load(Ordering::Acquire)
    );
    Ok(())
}

static TIMER_DRIVER: Driver = Driver {
    name: "arm-timer",
    compatible: ["arm,armv8-timer", "", "", "", "", "", "", ""],
    compatible_n: 1,
    probe: timer_probe,
    remove: None,
};

pub fn register_driver() -> Result<(), DriverError> {
    platform::driver_register(&TIMER_DRIVER)
}

pub fn freq() -> u64 {
    let f = TIMER_FREQ.load(Ordering::Acquire) as u64;
    if f != 0 {
        f
    } else {
        timer::freq()
    }
}

/// Запускает периодический тик через подсистему `timer` (CNTP_*).
pub fn start_periodic(intid: u32, hz: u32) {
    timer::start_periodic(intid, hz as u64);
}
