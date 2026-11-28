//! Generic Timer driver (ARMv8 architected timer)

use crate::platform::{self, Driver, DriverError, PlatformDevice};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static TIMER_FREQ: AtomicU32 = AtomicU32::new(0);
static TIMER_INTID: AtomicU32 = AtomicU32::new(0);
static TIMER_INIT_DONE: AtomicBool = AtomicBool::new(false);

fn timer_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    // Timer node в DTB обычно не имеет reg, но может иметь interrupts
    if let Some(irq) = dev.get_resource_irq(0) {
        TIMER_INTID.store(irq.number, Ordering::Release);
        kprintln!("timer: intid={}", irq.number);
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
    
    kprintln!("timer: freq={} Hz, intid={}", TIMER_FREQ.load(Ordering::Acquire), TIMER_INTID.load(Ordering::Acquire));
    
    // Инициализация таймера EL1
    unsafe {
        // CNTV_CTL_EL0: enable
        core::arch::asm!("msr cntv_ctl_el0, {}", in(reg) 1u64);
        // CNTV_TVAL_EL0: 0 (будет установлен в start_periodic)
        core::arch::asm!("msr cntv_tval_el0, {}", in(reg) 0u64);
    }
    
    TIMER_INIT_DONE.store(true, Ordering::Release);
    kprintln!("timer: initialized");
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
    TIMER_FREQ.load(Ordering::Acquire) as u64
}

pub fn counter() -> u64 {
    let cnt: u64;
    unsafe { core::arch::asm!("mrs {}, cntvct_el0", out(reg) cnt); }
    cnt
}

pub fn start_periodic(_intid: u32, hz: u32) {
    if !TIMER_INIT_DONE.load(Ordering::Acquire) { return; }
    let freq = freq();
    if freq == 0 { return; }
    let tval = freq / hz as u64;
    unsafe {
        core::arch::asm!("msr cntv_tval_el0, {}", in(reg) tval);
    }
}

pub fn counter_read() -> u64 {
    counter()
}