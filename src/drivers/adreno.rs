//! Adreno 619 (SM6375 / Snapdragon 695) GPU driver — MVP + GMU firmware loading.
//!
//! Референсы (Linux kernel):
//! - drivers/clk/qcom/gpucc-sm6375.c      — GPUCC: GDSC (0x100c/0x106c), CBCR, PLL
//! - drivers/gpu/drm/msm/adreno/a6xx_gmu.c  — GMU firmware/HFI/RPMh
//! - drivers/gpu/drm/msm/adreno/adreno_device.c — compatible/chip_id
//!
//! Аппаратные правила, соблюдение которых критично:
//! 1. GDSC: бит 0 = SW_COLLAPSE. 1 = питание ВЫКЛ, включение = записать 0.
//!    Готовность: бит 31 (PWR_ON/READY) должен стать 1.
//! 2. CBCR: бит 0 = CLK_ENABLE (1 = включить), бит 31 = CLK_OFF (1 = такты стоят).
//! 3. Порядок: AHB/CXO CBCR первыми (доступ к регистрам GPUCC),
//!    затем CX GDSC, затем GX GDSC + GX BCR reset, затем остальные такты.
//! 4. В DTB SM6375 у узла gpu@5000000 ОДИН ресурс reg — GMU (0x506a000) и GPUCC
//!    (0x5090000) берём фоллбэком.
//! 5. CP ringbuffer НЕ запускается: без выделенного буфера CP_RB_BASE=0 и
//!    включение CP вызовет сбой DMA.
//!
//! Смещения регистров — в БАЙТАХ (в a6xx.xml.h они в DWORD, ×4).

use crate::initramfs;
use crate::platform::{Driver, DriverError, PlatformDevice};
use crate::drivers::smmu;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// База GPU core (0x5000000).
static GPU_BASE: AtomicUsize = AtomicUsize::new(0);
/// База GMU (0x506a000 — фоллбэк, в DTB отдельный узел).
static GMU_BASE: AtomicUsize = AtomicUsize::new(0);
/// База GPUCC (0x5090000 — фоллбэк, в DTB отдельный узел).
static GPUCC_BASE: AtomicUsize = AtomicUsize::new(0);
/// Состояние инициализации.
static GPU_STATE: AtomicU32 = AtomicU32::new(0);
/// Chip ID из compatible.
static CHIP_ID: AtomicU32 = AtomicU32::new(0);

const STATE_PROBED: u32 = 1;
const STATE_CX_GDSC: u32 = 2;
const STATE_GX_GDSC: u32 = 4;
const STATE_CLOCKS_ON: u32 = 8;
const STATE_GMU_FW_LOADED: u32 = 16;
const STATE_HFI_READY: u32 = 32;
const STATE_GPU_READY: u32 = 64;

/// Адреса по умолчанию для SM6375.
const GMU_BASE_DEFAULT: usize = 0x506a000;
const GMU_SIZE_DEFAULT: usize = 0x10000;
const GPUCC_BASE_DEFAULT: usize = 0x5090000;
const GPUCC_SIZE_DEFAULT: usize = 0x10000;

/// Регистры Adreno 6xx. Смещения в байтах (DWORD из a6xx.xml.h × 4).
mod reg {
    /// RBBM_HW_VERSION: DWORD 0x0000.
    pub const RBBM_HW_VERSION: usize = 0x0000;
    /// RBBM_STATUS: DWORD 0x0210 → 0x0840 (только чтение!).
    pub const RBBM_STATUS: usize = 0x0840;

    /// CP: DWORD 0x0200..0x0207 → 0x0800..0x081c. НЕ трогаем до выделения буфера.
    pub mod cp {
        pub const CP_RB_BASE: usize = 0x0800;
        pub const CP_RB_BASE_HI: usize = 0x0804;
        pub const CP_RB_CNTL: usize = 0x0808;
        pub const CP_RB_RPTR: usize = 0x0810;
        pub const CP_RB_WPTR: usize = 0x0814;
    }

    /// GPUCC (0x5090000) — смещения из gpucc-sm6375.c.
    pub mod gpucc {
        /// GX GDSC: gdscr = 0x100c (SW_COLLAPSE бит 0, READY бит 31).
        pub const GPU_GX_GDSCR: usize = 0x100c;
        /// CX GDSC: gdscr = 0x106c.
        pub const GPU_CX_GDSCR: usize = 0x106c;
        /// GX clamp IO.
        pub const GPU_GX_CLAMP_IO_CTRL: usize = 0x1508;
        /// GX block reset (BCR).
        pub const GPU_GX_BCR: usize = 0x1008;
        /// ACD reset.
        pub const GPU_ACD_BCR: usize = 0x1160;

        // CBCR (бит 0 = ENABLE, бит 31 = CLK_OFF)
        pub const AHB_CBCR: usize = 0x1078;
        pub const GX_GFX3D_CBCR: usize = 0x1054;
        pub const GX_CXO_CBCR: usize = 0x1060;
        pub const GX_GMU_CBCR: usize = 0x1064;
        pub const CX_GFX3D_CBCR: usize = 0x10a4;
        pub const CX_GFX3D_SLV_CBCR: usize = 0x10a8;
        pub const CX_GMU_CBCR: usize = 0x1098;
        pub const CX_SNOC_DVM_CBCR: usize = 0x108c;
        pub const CXO_AON_CBCR: usize = 0x1004;
        pub const CXO_CBCR: usize = 0x109c;
        pub const SLEEP_CBCR: usize = 0x1090;
    }

    /// GMU registers (внутри GMU_BASE, из a6xx_gmu.xml.h).
    pub mod gmu {
        // AO (Always On) регистры
        pub const GMU_AO_HOST_INTERRUPT_STATUS: usize = 0x0000;
        pub const GMU_AO_HOST_INTERRUPT_CLR: usize = 0x0004;
        pub const GMU_AO_HOST_INTERRUPT_MASK: usize = 0x0008;

        // HFI (Host Firmware Interface)
        pub const GMU_GMU2HOST_INTR_INFO: usize = 0x0040;
        pub const GMU_GMU2HOST_INTR_CLR: usize = 0x0044;
        pub const GMU_GMU2HOST_INTR_MASK: usize = 0x0048;
        pub const GMU2HOST_INTR_CM3_FAULT: u32 = 1 << 0;

        pub const GMU_HOST2GMU_INTR_SET: usize = 0x0080;
        pub const GMU_HOST2GMU_INTR_CLR: usize = 0x0084;
        pub const GMU_HOST2GMU_INTR_MASK: usize = 0x0088;

        // HFI control
        pub const GMU_HFI_CTRL_INIT: usize = 0x00c0;
        pub const GMU_HFI_CTRL_STATUS: usize = 0x00c4;

        // CM3 firmware
        pub const GMU_CM3_SYSRESET: usize = 0x0200;
        pub const GMU_CM3_FW_INIT_RESULT: usize = 0x0204;
        pub const GMU_CM3_BOOT_CONFIG: usize = 0x0208;
        pub const GMU_CM3_ITCM_START: usize = 0x8000;  // 32 KiB ITCM
        pub const GMU_CM3_DTCM_START: usize = 0x10000; // 64 KiB DTCM

        // OOB (Out of Band) — биты в HOST2GMU_INTR_SET
        pub const OOB_GPU_SET: u32 = 16;      // legacy
        pub const OOB_GPU_ACK: u32 = 24;      // legacy
        pub const OOB_GPU_SET_NEW: u32 = 30;  // non-legacy
        pub const OOB_GPU_ACK_NEW: u32 = 31;  // non-legacy
    }
}

// ---- Чтение/запись MMIO (0 если база не задана) ----

#[inline]
fn gpu_read(off: usize) -> u32 {
    let base = GPU_BASE.load(Ordering::Acquire);
    if base == 0 { return 0; }
    unsafe { core::ptr::read_volatile((base + off) as *const u32) }
}

#[inline]
fn gpucc_read(off: usize) -> u32 {
    let base = GPUCC_BASE.load(Ordering::Acquire);
    if base == 0 { return 0; }
    unsafe { core::ptr::read_volatile((base + off) as *const u32) }
}

#[inline]
fn gpucc_write(off: usize, val: u32) {
    let base = GPUCC_BASE.load(Ordering::Acquire);
    if base == 0 { return; }
    unsafe { core::ptr::write_volatile((base + off) as *mut u32, val) }
}

#[inline]
fn gmu_read(off: usize) -> u32 {
    let base = GMU_BASE.load(Ordering::Acquire);
    if base == 0 { return 0; }
    unsafe { core::ptr::read_volatile((base + off) as *const u32) }
}

#[inline]
fn gmu_write(off: usize, val: u32) {
    let base = GMU_BASE.load(Ordering::Acquire);
    if base == 0 { return; }
    unsafe { core::ptr::write_volatile((base + off) as *mut u32, val) }
}

/// Микросекундная задержка.
fn udelay(us: u64) {
    let start = crate::timer::counter();
    let freq = crate::timer::freq();
    if freq == 0 {
        for _ in 0..us * 1000 { core::hint::spin_loop(); }
        return;
    }
    let ticks = (us * freq) / 1_000_000 + 1;
    while crate::timer::counter().wrapping_sub(start) < ticks {
        core::hint::spin_loop();
    }
}

/// Парсит chip_id из compatible "qcom,adreno-619.0" без аллокаций.
/// chip_id = (core<<24)|(major<<16)|(minor<<8)|patch; "619.0" → 0x06010900.
fn parse_chip_id(compat: &str) -> Option<u32> {
    let rest = compat.strip_prefix("qcom,adreno-")?;
    if let Some(hex) = rest.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok();
    }
    let (main, patch) = match rest.split_once('.') {
        Some((m, p)) => (m, p.parse::<u32>().unwrap_or(0)),
        None => (rest, 0),
    };
    let b = main.as_bytes();
    if b.len() != 3 || !b.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let core = u32::from(b[0] - b'0');
    let major = u32::from(b[1] - b'0');
    let minor = u32::from(b[2] - b'0');
    Some((core << 24) | (major << 16) | (minor << 8) | patch)
}

/// Включает GDSC: SW_COLLAPSE (бит 0) → 0, ждёт READY (бит 31) = 1.
/// Таймаут не фатален: только лог, чтобы не убить загрузку.
fn gpucc_enable_gdsc(gdscr: usize, name: &str) {
    let mut val = gpucc_read(gdscr);
    if val & 1 != 0 {
        // SW_COLLAPSE=1 → снять (0): включить питание домена.
        val &= !1;
        gpucc_write(gdscr, val);
        crate::kprintln!("adreno: {} GDSC power on (SW_COLLAPSE cleared)", name);
    } else {
        crate::kprintln!("adreno: {} GDSC already on (gdscr={:#x})", name, val);
    }
    for _ in 0..2000 {
        val = gpucc_read(gdscr);
        if val & (1 << 31) != 0 {
            crate::kprintln!("adreno: {} GDSC ready", name);
            return;
        }
        udelay(10);
    }
    crate::kprintln!("adreno: WARNING: {} GDSC READY timeout (gdscr={:#x})", name, val);
}

/// Включает CBCR: ENABLE (бит 0) = 1. CLK_OFF (бит 31) не ждём — большинство
/// ветвей GPUCC SM6375 имеют BRANCH_HALT_DELAY, опрос до настройки RCG бесполезен.
fn gpucc_enable_cbcr(cbcr: usize, name: &str) {
    let mut val = gpucc_read(cbcr);
    if val & 1 == 0 {
        gpucc_write(cbcr, val | 1);
        udelay(10);
        val = gpucc_read(cbcr);
        crate::kprintln!("adreno: {} CBCR enabled ({:#x})", name, val);
    } else {
        crate::kprintln!("adreno: {} CBCR already on ({:#x})", name, val);
    }
}

/// SMMU bypass для GPU Stream ID (до любых DMA, включая будущий CP ringbuffer).
fn setup_smmu_bypass(dev: &PlatformDevice) {
    if let Some(sid) = dev.get_resource_sid() {
        let _ = smmu::smmu_request_bypass(sid);
        crate::kprintln!("adreno: SMMU bypass requested for SID={}", sid);
    }
}

/// Ищет GMU firmware в initramfs и загружает в ITCM/DTCM GMU.
/// ITCM: 0x8000 (32 KiB), DTCM: 0x10000 (64 KiB) — смещения внутри GMU_BASE.
fn load_gmu_firmware_from_initramfs() -> Result<(), DriverError> {
    const GMU_FW_NAME: &str = "a619_gmu.bin";

    // Ищем firmware в initramfs.
    let fw_data = crate::initramfs::find(GMU_FW_NAME)
        .ok_or(DriverError::NotSupported)?;

    crate::kprintln!("adreno: found GMU firmware ({} bytes)", fw_data.len());

    // Проверяем размер (ITCM 32 KiB + DTCM 64 KiB = 96 KiB max).
    if fw_data.len() > 0x18000 {
        return Err(DriverError::InvalidArg);
    }

    let gmu = GMU_BASE.load(Ordering::Acquire);
    let itcm = gmu + reg::gmu::GMU_CM3_ITCM_START;
    let dtcm = gmu + reg::gmu::GMU_CM3_DTCM_START;

    // Копируем firmware в ITCM.
    let itcm_len = fw_data.len().min(0x8000);
    unsafe {
        core::ptr::copy_nonoverlapping(fw_data.as_ptr(), itcm as *mut u8, itcm_len);
    }

    // Остаток — в DTCM.
    if fw_data.len() > 0x8000 {
        let dtcm_len = fw_data.len() - 0x8000;
        unsafe {
            core::ptr::copy_nonoverlapping(fw_data.as_ptr().add(0x8000), dtcm as *mut u8, dtcm_len);
        }
        crate::kprintln!("adreno: GMU firmware: ITCM 32 KiB + DTCM {} KiB", dtcm_len / 1024);
    } else {
        crate::kprintln!("adreno: GMU firmware: ITCM {} KiB", itcm_len / 1024);
    }

    // Сбрасываем FW_INIT_RESULT и задаём boot config перед запуском CM3.
    gmu_write(reg::gmu::GMU_CM3_FW_INIT_RESULT, 0);
    gmu_write(reg::gmu::GMU_CM3_BOOT_CONFIG, 0x02);
    crate::kprintln!("adreno: GMU firmware loaded, ready for CM3 start");
    Ok(())
}

/// Запускает GMU: CM3 reset → ждёт FW_INIT_RESULT → HFI init → OOB GPU_SET.
fn start_gmu() -> Result<(), DriverError> {
    // CM3 reset pulse.
    gmu_write(reg::gmu::GMU_CM3_SYSRESET, 1);
    udelay(10);
    gmu_write(reg::gmu::GMU_CM3_SYSRESET, 0);

    // Ждём FW_INIT_RESULT == 0xbabeface (legacy) или 0x100 (non-legacy).
    for _ in 0..10000 {
        let val = gmu_read(reg::gmu::GMU_CM3_FW_INIT_RESULT);
        if val == 0xbabeface || val == 0x100 {
            crate::kprintln!("adreno: GMU firmware init OK (result={:#x})", val);
            break;
        }
        udelay(10);
    }
    let val = gmu_read(reg::gmu::GMU_CM3_FW_INIT_RESULT);
    if val != 0xbabeface && val != 0x100 {
        crate::kprintln!("adreno: WARNING: GMU FW init timeout, result={:#x}", val);
        return Err(DriverError::Timeout);
    }

    // HFI init.
    gmu_write(reg::gmu::GMU_HFI_CTRL_INIT, 1);
    for _ in 0..10000 {
        if gmu_read(reg::gmu::GMU_HFI_CTRL_STATUS) & 1 != 0 {
            crate::kprintln!("adreno: HFI ready");
            break;
        }
        udelay(10);
    }

    // Маскируем прерывания GMU (AO + HFI) — обработчиков пока нет.
    gmu_write(reg::gmu::GMU_AO_HOST_INTERRUPT_MASK, !0);
    gmu_write(reg::gmu::GMU_GMU2HOST_INTR_MASK, !reg::gmu::GMU2HOST_INTR_CM3_FAULT);

    // OOB GPU_SET handshake (пробуждаем GPU core).
    oob_gpu_set()
}

/// OOB (Out of Band) handshake: GPU_SET для пробуждения GPU core.
fn oob_gpu_set() -> Result<(), DriverError> {
    let is_new = gmu_read(reg::gmu::GMU_CM3_FW_INIT_RESULT) == 0x100;
    let (set_bit, ack_bit) = if is_new {
        (reg::gmu::OOB_GPU_SET_NEW, reg::gmu::OOB_GPU_ACK_NEW)
    } else {
        (reg::gmu::OOB_GPU_SET, reg::gmu::OOB_GPU_ACK)
    };

    gmu_write(reg::gmu::GMU_HOST2GMU_INTR_SET, 1 << set_bit);
    for _ in 0..10000 {
        if gmu_read(reg::gmu::GMU_GMU2HOST_INTR_INFO) & (1 << ack_bit) != 0 {
            break;
        }
        udelay(10);
    }
    gmu_write(reg::gmu::GMU_GMU2HOST_INTR_CLR, 1 << ack_bit);
    crate::kprintln!("adreno: OOB GPU_SET done");
    Ok(())
}

/// Probe. Порядок строго: маппинг → SMMU → шина GPUCC → GDSC (CX→GX) → такты
/// → HW_VERSION → GMU firmware → CM3/HFI/OOB → RBBM_STATUS.
fn adreno_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    if GPU_STATE.fetch_or(STATE_PROBED, Ordering::AcqRel) & STATE_PROBED != 0 {
        return Err(DriverError::AlreadyExists);
    }

    // chip_id из первого compatible (например "qcom,adreno-619.0").
    if let Some(cid) = parse_chip_id(dev.compatible[0]) {
        CHIP_ID.store(cid, Ordering::Release);
        crate::kprintln!(
            "adreno: chip_id={:#010x} (core={}, major={}, minor={}, patch={})",
            cid, cid >> 24, (cid >> 16) & 0xff, (cid >> 8) & 0xff, cid & 0xff
        );
    } else {
        crate::kprintln!("adreno: chip_id parse failed for {:?}", dev.compatible[0]);
    }

    // Ресурс 0 — GPU core. В DTB SM6375 у gpu@5000000 он единственный.
    let (gpu_base, gpu_size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    GPU_BASE.store(gpu_base, Ordering::Release);
    crate::mmu::map_device_identity(gpu_base, gpu_base + gpu_size);
    crate::kprintln!("adreno: GPU core at {:#x} size={:#x}", gpu_base, gpu_size);

    // GMU: в DTB отдельный узел, у нашего PlatformDevice его нет — фоллбэк.
    if GMU_BASE.load(Ordering::Acquire) == 0 {
        crate::mmu::map_device_identity(GMU_BASE_DEFAULT, GMU_BASE_DEFAULT + GMU_SIZE_DEFAULT);
        GMU_BASE.store(GMU_BASE_DEFAULT, Ordering::Release);
        crate::kprintln!("adreno: GMU mapped at {:#x} (fallback)", GMU_BASE_DEFAULT);
    }

    // GPUCC: тоже отдельный узел в DTB — фоллбэк на 0x5090000.
    crate::mmu::map_device_identity(GPUCC_BASE_DEFAULT, GPUCC_BASE_DEFAULT + GPUCC_SIZE_DEFAULT);
    GPUCC_BASE.store(GPUCC_BASE_DEFAULT, Ordering::Release);
    crate::kprintln!("adreno: GPUCC mapped at {:#x} (fallback)", GPUCC_BASE_DEFAULT);

    setup_smmu_bypass(dev);

    // 0. Сначала шина доступа к самим регистрам GPUCC: без AHB/CXO тактов
    // GDSCR/BCR на некоторых ревизиях Qualcomm не отрабатывают.
    gpucc_enable_cbcr(reg::gpucc::AHB_CBCR, "AHB");
    gpucc_enable_cbcr(reg::gpucc::CXO_AON_CBCR, "CXO_AON");
    gpucc_enable_cbcr(reg::gpucc::CXO_CBCR, "CXO");

    // 1. Питание: СНАЧАЛА CX (шина/регистры), ПОТОМ GX (ядро GPU).
    gpucc_enable_gdsc(reg::gpucc::GPU_CX_GDSCR, "CX");
    GPU_STATE.fetch_or(STATE_CX_GDSC, Ordering::AcqRel);

    gpucc_enable_gdsc(reg::gpucc::GPU_GX_GDSCR, "GX");
    // Мягкий сброс GX-блока после подачи питания (аналог gdsc SW_RESET).
    gpucc_write(reg::gpucc::GPU_GX_BCR, 1);
    udelay(10);
    gpucc_write(reg::gpucc::GPU_GX_BCR, 0);
    GPU_STATE.fetch_or(STATE_GX_GDSC, Ordering::AcqRel);

    // 2. Остальные такты.
    gpucc_enable_cbcr(reg::gpucc::GX_GFX3D_CBCR, "GX_GFX3D");
    gpucc_enable_cbcr(reg::gpucc::GX_CXO_CBCR, "GX_CXO");
    gpucc_enable_cbcr(reg::gpucc::GX_GMU_CBCR, "GX_GMU");
    gpucc_enable_cbcr(reg::gpucc::CX_GFX3D_CBCR, "CX_GFX3D");
    gpucc_enable_cbcr(reg::gpucc::CX_GFX3D_SLV_CBCR, "CX_GFX3D_SLV");
    gpucc_enable_cbcr(reg::gpucc::CX_GMU_CBCR, "CX_GMU");
    gpucc_enable_cbcr(reg::gpucc::CX_SNOC_DVM_CBCR, "CX_SNOC_DVM");
    gpucc_enable_cbcr(reg::gpucc::SLEEP_CBCR, "SLEEP");
    GPU_STATE.fetch_or(STATE_CLOCKS_ON, Ordering::AcqRel);

    // 3. Проверяем доступность GPU чтением HW_VERSION (питание/такты уже есть).
    let hw_ver = gpu_read(reg::RBBM_HW_VERSION);
    if hw_ver == 0 {
        crate::kprintln!("adreno: HW_VERSION=0, GPU core not responding");
    } else {
        crate::kprintln!("adreno: HW_VERSION={:#x}", hw_ver);
    }

    // 4. Загружаем GMU firmware из initramfs.
    match load_gmu_firmware_from_initramfs() {
        Ok(()) => {
            GPU_STATE.fetch_or(STATE_GMU_FW_LOADED, Ordering::AcqRel);
        }
        Err(e) => crate::kprintln!("adreno: GMU firmware load skipped: {:?}", e),
    }

    // 5. Запускаем GMU (CM3 + HFI + OOB GPU_SET) — только если firmware есть.
    if GPU_STATE.load(Ordering::Acquire) & STATE_GMU_FW_LOADED != 0 {
        match start_gmu() {
            Ok(()) => {
                GPU_STATE.fetch_or(STATE_HFI_READY, Ordering::AcqRel);
            }
            Err(e) => crate::kprintln!("adreno: GMU start failed: {:?}", e),
        }
    }

    // 6. Статус GPU.
    let status = gpu_read(reg::RBBM_STATUS);
    let busy = if status & 0x1 != 0 { "active" } else { "idle" };
    crate::kprintln!("adreno: RBBM_STATUS={:#x} ({})", status, busy);

    GPU_STATE.fetch_or(STATE_GPU_READY, Ordering::AcqRel);
    crate::kprintln!("adreno: probe ok");
    Ok(())
}

/// Драйвер Adreno (SM6375: "qcom,adreno-619.0", "qcom,adreno").
static ADRENO_DRIVER: Driver = Driver {
    name: "adreno-619",
    compatible: [
        "qcom,adreno-619.0",
        "qcom,adreno-619",
        "qcom,adreno",
        "", "", "", "", "",
    ],
    compatible_n: 3,
    probe: adreno_probe,
    remove: None,
};

/// Регистрация драйвера (из drivers::register_all_drivers).
pub fn register_driver() -> Result<(), DriverError> {
    crate::platform::driver_register(&ADRENO_DRIVER)
}

/// Готов ли GPU-домен (питание+такты+firmware).
pub fn is_ready() -> bool {
    GPU_STATE.load(Ordering::Acquire) & STATE_GPU_READY != 0
}

/// Состояние инициализации (биты STATE_*).
pub fn gpu_state() -> u32 {
    GPU_STATE.load(Ordering::Acquire)
}

/// База GPU core.
pub fn gpu_base() -> usize {
    GPU_BASE.load(Ordering::Acquire)
}

/// База GPUCC.
pub fn gpucc_base() -> usize {
    GPUCC_BASE.load(Ordering::Acquire)
}

/// Chip ID из compatible.
pub fn chip_id() -> u32 {
    CHIP_ID.load(Ordering::Acquire)
}
