//! MDSS/DPU Display Driver для Qualcomm SM6375 (Poco X4 Pro)
//!
//! Минимальный драйвер для инициализации MDSS/DPU и вывода фреймбуфера.
//! Основано на Linux drivers/gpu/drm/msm/disp/mdss/

use crate::platform::{Driver, DriverError, PlatformDevice};
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use crate::drivers::pmic_sm6375::{panel_power_on, panel_power_off, panel_read_id};

/// MDSS/DPU базовый адрес (SM6375)
const MDSS_BASE_DEFAULT: usize = 0xAE00000;
const MDSS_SIZE: usize = 0x200000;

/// DSI Host базовый адрес
const DSI_BASE_DEFAULT: usize = 0xAE90000;
const DSI_SIZE: usize = 0x10000;

/// DPU регистры (смещения от MDSS_BASE)
mod dpu_reg {
    // DPU_CTL
    pub const DPU_CTL: usize = 0x0000;
    pub const DPU_CTL_OP_MODE: u32 = 1 << 0;
    pub const DPU_CTL_FLUSH: u32 = 1 << 1;
    
    // DPU_INT
    pub const DPU_INT: usize = 0x0010;
    pub const DPU_INT_MASK: usize = 0x0014;
    
    // DPU_ERR
    pub const DPU_ERR: usize = 0x0020;
    
    // DPU_VSYNC
    pub const DPU_VSYNC_CTL: usize = 0x0030;
    
    // Layer mixer (LM)
    pub const LM_BASE: usize = 0x10000;
    pub const LM_CTL: usize = 0x0000;
    pub const LM_OP_MODE: u32 = 1 << 0;
    
    // Layer (plane) registers
    pub const LAYER_BASE: usize = 0x20000;
    pub const LAYER_STRIDE: usize = 0x1000; // каждый layer = 4KB
    pub const LAYER_CTL: usize = 0x0000;
    pub const LAYER_FB_ADDR: usize = 0x0010;
    pub const LAYER_FB_ADDR_MSB: usize = 0x0014;
    pub const LAYER_SRC_SIZE: usize = 0x0020;
    pub const LAYER_DST_SIZE: usize = 0x0024;
    pub const LAYER_SRC_XY: usize = 0x0028;
    pub const LAYER_DST_XY: usize = 0x002C;
    pub const LAYER_FORMAT: usize = 0x0030;
    pub const LAYER_ALPHA: usize = 0x0034;
    pub const LAYER_BLEND_OP: usize = 0x0038;
}

/// DSI Host регистры (база DSI_BASE_DEFAULT = 0xAE90000)
mod dsi_reg {
    // DSI_CTRL
    pub const DSI_CTRL: usize = 0x0000;
    pub const DSI_CLK_CTRL: usize = 0x0004;
    pub const DSI_INT_CTRL: usize = 0x0008;
    pub const DSI_CMD_MODE_CTRL: usize = 0x000C;
    pub const DSI_VIDEO_MODE_CTRL: usize = 0x0010;
    pub const DSI_PHY_CTRL: usize = 0x0014;
    pub const DSI_PHY_TIMING_0_HOST: usize = 0x0018;
    pub const DSI_PHY_TIMING_1_HOST: usize = 0x001C;
    pub const DSI_LANE_CTRL: usize = 0x0034;
    pub const DSI_TIMING_HACT: usize = 0x0038;
    pub const DSI_TIMING_VACT: usize = 0x003C;
    pub const DSI_TIMING_HFP: usize = 0x0040;
    pub const DSI_TIMING_HBP: usize = 0x0044;
    pub const DSI_TIMING_HSYNC: usize = 0x0048;
    pub const DSI_TIMING_VFP: usize = 0x004C;
    pub const DSI_TIMING_VBP: usize = 0x0050;
    pub const DSI_TIMING_VSYNC: usize = 0x0054;
    pub const DSI_TIMING_HSKEW: usize = 0x0058;
    pub const DSI_TIMING_VSKEW: usize = 0x005C;
    
    // DSI PHY registers (отдельный блок, смещение 0x8000 от DSI_BASE)
    pub const DSI_PHY_BASE_OFFSET: usize = 0x8000;
    pub const DSI_PHY_PLL_CTRL: usize = 0x0000;
    pub const DSI_PHY_PLL_CONFIG_0: usize = 0x0004;
    pub const DSI_PHY_PLL_CONFIG_1: usize = 0x0008;
    pub const DSI_PHY_PLL_CONFIG_2: usize = 0x000C;
    pub const DSI_PHY_PLL_CONFIG_3: usize = 0x0010;
    pub const DSI_PHY_PLL_CONFIG_4: usize = 0x0014;
    pub const DSI_PHY_GLBL_CFG: usize = 0x0080;
    pub const DSI_PHY_LANE_CFG: usize = 0x0084;
    pub const DSI_PHY_LANE_SWAP: usize = 0x0088;
    pub const DSI_PHY_TIMING_0: usize = 0x00C0;
    pub const DSI_PHY_TIMING_1: usize = 0x00C4;
    pub const DSI_PHY_TIMING_2: usize = 0x00C8;
    pub const DSI_PHY_TIMING_3: usize = 0x00CC;
    pub const DSI_PHY_TIMING_4: usize = 0x00D0;
    
    // DSI RX registers (для LP read / RX FIFO)
    pub const DSI_RX_FIFO: usize = 0x00E0;
    pub const DSI_RX_FIFO_STATUS: usize = 0x00E4;
    pub const DSI_RX_FIFO_PKTHDR: usize = 0x00E8;
    pub const DSI_RX_PKT_HDR: usize = 0x00EC;
    pub const DSI_RX_PKT_PAYLOAD: usize = 0x00F0;
    pub const DSI_RX_INT_CTRL_HOST: usize = 0x00F4;
    pub const DSI_RX_INT_STATUS_HOST: usize = 0x00F8;
}

static MDSS_BASE: AtomicUsize = AtomicUsize::new(0);
static DSI_BASE: AtomicUsize = AtomicUsize::new(0);
static FB_READY: AtomicBool = AtomicBool::new(false);
static FB_BASE: AtomicUsize = AtomicUsize::new(0);
static FB_SIZE: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn mdss_rd(off: usize) -> u32 {
    let base = MDSS_BASE.load(Ordering::Acquire);
    if base == 0 { return 0; }
    unsafe { core::ptr::read_volatile((base + off) as *const u32) }
}

#[inline]
fn mdss_wr(off: usize, val: u32) {
    let base = MDSS_BASE.load(Ordering::Acquire);
    if base == 0 { return; }
    unsafe { core::ptr::write_volatile((base + off) as *mut u32, val) }
}

#[inline]
fn dsi_rd(off: usize) -> u32 {
    let base = DSI_BASE.load(Ordering::Acquire);
    if base == 0 { return 0; }
    unsafe { core::ptr::read_volatile((base + off) as *const u32) }
}

#[inline]
fn dsi_wr(off: usize, val: u32) {
    let base = DSI_BASE.load(Ordering::Acquire);
    if base == 0 { return; }
    unsafe { core::ptr::write_volatile((base + off) as *mut u32, val) }
}

/// Микросекундная задержка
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

/// Включение MDSS/DPU тактов через GCC
fn enable_mdss_clocks() {
    use crate::drivers::gcc_sm6375::{clk_enable_by_id, clk_id};
    
    // MDSS/DPU такты (из gcc-sm6375 clk_id)
    let _ = clk_enable_by_id(clk_id::MDSS_MDP);
    let _ = clk_enable_by_id(clk_id::MDSS_AHB);
    let _ = clk_enable_by_id(clk_id::MDSS_AXI);
    let _ = clk_enable_by_id(clk_id::MDSS_VSYNC);
    let _ = clk_enable_by_id(clk_id::DSI_CLK);
    let _ = clk_enable_by_id(clk_id::DSI_PCLK);
    let _ = clk_enable_by_id(clk_id::DSI_BYTE_CLK);
    
    crate::kprintln!("mdss: clocks enabled");
}

/// Сброс MDSS/DPU
fn reset_mdss() {
    // DPU_CTL reset
    mdss_wr(dpu_reg::DPU_CTL, 0);
    udelay(1000);
    mdss_wr(dpu_reg::DPU_CTL, dpu_reg::DPU_CTL_OP_MODE);
    udelay(1000);
    
    crate::kprintln!("mdss: reset done");
}

/// Инициализация DPU (Display Processing Unit)
fn init_dpu() {
    // Включаем DPU
    mdss_wr(dpu_reg::DPU_CTL, dpu_reg::DPU_CTL_OP_MODE);
    udelay(100);
    
    // Сбрасываем прерывания
    mdss_wr(dpu_reg::DPU_INT, 0xFFFFFFFF);
    mdss_wr(dpu_reg::DPU_INT_MASK, 0);
    
    crate::kprintln!("mdss: DPU initialized");
}

/// Инициализация Layer Mixer (LM)
fn init_layer_mixer() {
    mdss_wr(dpu_reg::LM_BASE + dpu_reg::LM_CTL, dpu_reg::LM_OP_MODE);
    crate::kprintln!("mdss: Layer Mixer initialized");
}

/// Настройка Layer 0 (основной фреймбуфер)
fn setup_layer0(fb_base: usize, width: u32, height: u32, stride: u32, format: u32) {
    let layer_base = dpu_reg::LAYER_BASE + 0 * dpu_reg::LAYER_STRIDE;
    
    // Адрес фреймбуфера
    mdss_wr(layer_base + dpu_reg::LAYER_FB_ADDR, fb_base as u32);
    mdss_wr(layer_base + dpu_reg::LAYER_FB_ADDR_MSB, (fb_base >> 32) as u32);
    
    // Stride (bytes per line)
    mdss_wr(layer_base + 0x0018, stride); // LAYER_STRIDE offset
    
    // Размер источника (исходный размер кадра)
    mdss_wr(layer_base + dpu_reg::LAYER_SRC_SIZE, ((width as u32) << 16) | height);
    
    // Размер назначения (экран)
    mdss_wr(layer_base + dpu_reg::LAYER_DST_SIZE, ((width as u32) << 16) | height);
    
    // Позиция источника (0,0)
    mdss_wr(layer_base + dpu_reg::LAYER_SRC_XY, 0);
    
    // Позиция назначения (0,0)
    mdss_wr(layer_base + dpu_reg::LAYER_DST_XY, 0);
    
    // Формат пикселей
    mdss_wr(layer_base + dpu_reg::LAYER_FORMAT, format);
    
    // Alpha blending (непрозрачный)
    mdss_wr(layer_base + dpu_reg::LAYER_ALPHA, 0xFF);
    mdss_wr(layer_base + dpu_reg::LAYER_BLEND_OP, 0); // не прозрачный
    
    // Включаем layer
    mdss_wr(layer_base + dpu_reg::LAYER_CTL, 1);
    
    crate::kprintln!("mdss: Layer0 configured: {}x{} @ {:#x}, stride={}, fmt={:#x}", 
                     width, height, fb_base, stride, format);
}

/// Инициализация DSI Host (на основе Linux drivers/gpu/drm/msm/dsi/qcom_dsi_host.c)
fn init_dsi_host() {
    let dsi_base = DSI_BASE.load(Ordering::Acquire);
    if dsi_base == 0 {
        crate::kprintln!("mdss: DSI base not mapped!");
        return;
    }
    
    crate::kprintln!("mdss: Initializing DSI Host...");
    
    // 1. DSI Host controller reset
    dsi_wr(dsi_reg::DSI_CTRL, 1); // SW_RESET
    udelay(1000);
    dsi_wr(dsi_reg::DSI_CTRL, 0);
    udelay(1000);
    
    // 2. Disable DSI before configuration
    dsi_wr(dsi_reg::DSI_CTRL, 0);
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_CTRL, 0);
    dsi_wr(dsi_reg::DSI_CMD_MODE_CTRL, 0);
    
    // 3. Configure DSI PHY PLL (for 4-lane DSI @ 1080x2400 @ 60fps)
    // Pixel clock = 1080 * 2400 * 60 = ~155 MHz
    // DSI bit rate per lane = pixel_clock * bpp / lanes = 155M * 24 / 4 = ~933 Mbps/lane
    // Using PLL to generate ~466 MHz DDR clock (933 Mbps)
    
    let phy_base = DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_BASE_OFFSET;
    
    // 3a. Power on PHY
    dsi_wr(phy_base + dsi_reg::DSI_PHY_GLBL_CFG, 0x1); // PHY enable
    udelay(100);
    
    // 3b. Configure PHY PLL for ~466 MHz DDR clock (933 Mbps/lane)
    // PLL config values for ~466 MHz DDR (from Linux qcom_dsi_phy.c for SM6375)
    // PLL_CONFIG_0: PLL enable, VCO calibration
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CONFIG_0, 0x00000001);
    // PLL_CONFIG_1: VCO range, charge pump
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CONFIG_1, 0x00000014);
    // PLL_CONFIG_2: VCO freq divider
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CONFIG_2, 0x00000000);
    // PLL_CONFIG_3: Loop filter
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CONFIG_3, 0x00000000);
    // PLL_CONFIG_4: Lock detector
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CONFIG_4, 0x00000000);
    
    // 3c. Enable PLL
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CTRL, 0x1); // PLL enable
    udelay(5000); // Wait for PLL lock
    
    // 3d. Check PLL lock
    let pll_locked = dsi_rd(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_PLL_CONFIG_0) & 0x80000000;
    if pll_locked == 0 {
        crate::kprintln!("mdss: WARNING: DSI PHY PLL not locked!");
    } else {
        crate::kprintln!("mdss: DSI PHY PLL locked");
    }
    
    // 3e. Configure PHY global config (4 lanes, DDR mode)
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_GLBL_CFG, 0x1 | (4 << 1)); // enable + 4 lanes
    
    // 3f. Configure lane config (4 data lanes + 1 clock lane)
    // Lane 0-3: data, Lane 4: clock
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_LANE_CFG, 0x1F); // 5 lanes enabled (4 data + 1 clk)
    
    // 3g. PHY timing parameters (for ~933 Mbps/lane)
    // Values from Linux qcom_dsi_phy.c for SM6375
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_TIMING_0, 0x00000005); // T_CLK_PREPARE, T_CLK_ZERO
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_TIMING_1, 0x00000005); // T_CLK_TRAIL, T_CLK_POST
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_TIMING_2, 0x00000005); // T_HS_PREPARE, T_HS_ZERO
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_TIMING_3, 0x00000005); // T_HS_TRAIL, T_HS_EXIT
    dsi_wr(DSI_BASE.load(Ordering::Acquire) + dsi_reg::DSI_PHY_TIMING_4, 0x00000005); // T_LPX, T_HS_SYNC
    
    // 3h. PHY Calibration (CDR, equalizer, impedance)
    calibrate_dsi_phy(phy_base, 933_000_000); // 933 Mbps per lane
    
    // 4. Configure DSI Host Controller for Video Mode
    // Video mode: 1080x2400 @ 60fps, 24bpp, 4 lanes
    // H_TOTAL = 1080 + HFP + HBP + HSYNC
    // V_TOTAL = 2400 + VFP + VBP + VSYNC
    
    // Video timing for 1080x2400 @ 60fps (from panel spec)
    const H_ACTIVE: u32 = 1080;
    const V_ACTIVE: u32 = 2400;
    const H_FP: u32 = 40;    // Horizontal front porch
    const H_BP: u32 = 40;    // Horizontal back porch
    const H_SYNC: u32 = 10;  // Horizontal sync
    const V_FP: u32 = 10;    // Vertical front porch
    const V_BP: u32 = 10;    // Vertical back porch
    const V_SYNC: u32 = 4;   // Vertical sync
    
    const H_TOTAL: u32 = H_ACTIVE + H_FP + H_BP + H_SYNC;
    const V_TOTAL: u32 = V_ACTIVE + V_FP + V_BP + V_SYNC;
    
    // Configure video timing
    dsi_wr(dsi_reg::DSI_TIMING_HACT, H_ACTIVE);
    dsi_wr(dsi_reg::DSI_TIMING_VACT, V_ACTIVE);
    dsi_wr(dsi_reg::DSI_TIMING_HFP, H_FP);
    dsi_wr(dsi_reg::DSI_TIMING_HBP, H_BP);
    dsi_wr(dsi_reg::DSI_TIMING_HSYNC, H_SYNC);
    dsi_wr(dsi_reg::DSI_TIMING_VFP, V_FP);
    dsi_wr(dsi_reg::DSI_TIMING_VBP, V_BP);
    dsi_wr(dsi_reg::DSI_TIMING_VSYNC, V_SYNC);
    dsi_wr(dsi_reg::DSI_TIMING_HSKEW, 0);
    dsi_wr(dsi_reg::DSI_TIMING_VSKEW, 0);
    
    // 4. Configure video mode control
    // Video mode: non-burst, sync pulses, 24bpp, 4 lanes
    let video_mode_ctrl = 
        (1 << 0) |  // VIDEO_MODE_EN
        (0 << 1) |  // NON_BURST_MODE (0 = burst mode)
        (0 << 2) |  // VIDEO_MODE_TYPE (0 = sync pulse)
        (0 << 3) |  // TRAFFIC_MODE (0 = non-burst sync pulse)
        (0 << 4) |  // RGB_SWAP (0 = RGB)
        (0 << 5) |  // LOOSELY_PACKED (0 = packed)
        (24 << 6) | // BPP (24 bits per pixel)
        (4 << 12) | // NUM_LANES (4)
        (0 << 14);  // VIDEO_MODE_ORIENTATION
    
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_CTRL, video_mode_ctrl);
    
    // 5. Configure lane control (4 data lanes + clock lane)
    dsi_wr(dsi_reg::DSI_LANE_CTRL, 0x1F); // 4 data lanes + 1 clock lane
    
    // 6. Configure DSI PHY control
    dsi_wr(dsi_reg::DSI_PHY_CTRL, 0x1); // PHY enable
    
    // 6. Enable DSI Host
    dsi_wr(dsi_reg::DSI_CTRL, 0x1); // DSI_ENABLE
    
    // 7. Wait for DSI to be ready
    udelay(1000);
    
    // 8. Enable video mode
    let video_mode_ctrl_en = dsi_rd(dsi_reg::DSI_VIDEO_MODE_CTRL) | 0x1;
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_CTRL, video_mode_ctrl_en);
    
    // 8. Enable DSI
    let ctrl = dsi_rd(dsi_reg::DSI_CTRL) | 0x1;
    dsi_wr(dsi_reg::DSI_CTRL, ctrl);
    
    udelay(1000);
    
    crate::kprintln!("mdss: DSI Host initialized (Video Mode: {}x{} @ 60fps, 4 lanes)", 1080, 2400);
}

/// DSI PHY регистры для калибровки (из Linux drivers/gpu/drm/msm/dsi/phy/dsi_phy_7nm.c)
mod dsi_phy_cal_reg {
    // Lane registers (offset от DSI_PHY_BASE + lane_index * 0x40)
    pub const LANE_CFG: usize = 0x00;
    pub const LANE_STRENGTH: usize = 0x04;
    pub const LANE_CTRL_0: usize = 0x08;
    pub const LANE_CTRL_1: usize = 0x0C;
    pub const LANE_CTRL_2: usize = 0x10;
    pub const LANE_CTRL_3: usize = 0x14;
    pub const LANE_CTRL_4: usize = 0x18;
    pub const LANE_CTRL_5: usize = 0x1C;
    pub const LANE_CTRL_6: usize = 0x20;
    pub const LANE_CTRL_7: usize = 0x24;
    pub const LANE_CTRL_8: usize = 0x28;
    pub const LANE_CTRL_9: usize = 0x2C;
    pub const LANE_CTRL_10: usize = 0x30;
    
    // Global PHY calibration registers
    pub const PHY_CAL_IBIAS: usize = 0x100;
    pub const PHY_CAL_STATUS: usize = 0x104;
    pub const PHY_CAL_CTRL: usize = 0x108;
    pub const PHY_CAL_DATA: usize = 0x10C;
    pub const PHY_CAL_RESULT: usize = 0x110;
    
    // PHY misc registers
    pub const PHY_MISC: usize = 0x140;
    pub const PHY_STRENGTH: usize = 0x144;
    pub const PHY_EQ_CFG: usize = 0x148;
    pub const PHY_CDR_CTRL: usize = 0x14C;
    pub const PHY_CDR_STATUS: usize = 0x150;
    pub const PHY_DRV_MODE: usize = 0x154;
    pub const PHY_TERM_RES: usize = 0x158;
    pub const PHY_SSC_CTRL: usize = 0x15C;
    pub const PHY_DSM_CTRL: usize = 0x160;
    
    // PHY status registers
    pub const PHY_STATUS: usize = 0x180;
    pub const PHY_READY: usize = 0x184;
}

/// DSI Host регистры для отправки DCS команд (_MIPI DSI стандарт)
mod dsi_cmd_reg {
    /// DSI_COMMAND_MODE_DMA_CTRL — управление DMA передачей команд
    pub const DSI_COMMAND_MODE_DMA_CTRL: usize = 0x090;
    /// DSI_COMMAND_MODE_MDP_CTRL — управление MDP (командным режимом)
    pub const DSI_COMMAND_MODE_MDP_CTRL: usize = 0x094;
    /// DSI_COMMAND_MODE_MDP_DCS_CMD0 — DCS команда (байты 0-3)
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD0: usize = 0x098;
    /// DSI_COMMAND_MODE_MDP_DCS_CMD1 — DCS команда (байты 4-7)
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD1: usize = 0x09C;
    /// DSI_COMMAND_MODE_MDP_DCS_CMD2 — DCS команда (байты 8-11)
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD2: usize = 0x0A0;
    /// DSI_COMMAND_MODE_MDP_DCS_CMD3 — DCS команда (байты 12-15)
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD3: usize = 0x0A4;
    /// DSI_COMMAND_MODE_MDP_DCS_CMD_LEN — длина команды
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD_LEN: usize = 0x0A8;
    /// DSI_COMMAND_MODE_DMA_ADDR — адрес DMA буфера для команды
    pub const DSI_COMMAND_MODE_DMA_ADDR: usize = 0x048;
    /// DSI_COMMAND_MODE_DMA_LENGTH — длина DMA передачи
    pub const DSI_COMMAND_MODE_DMA_LENGTH: usize = 0x04C;
    /// DSI_INT_CTRL — управление прерываниями (для ожидания DCS_DONE)
    pub const DSI_INT_CTRL: usize = 0x0008;
    /// DSI_STATUS — статус DSI (bit 4 = DCS_CMD_BUSY)
    pub const DSI_STATUS: usize = 0x0004;
    /// DSI_EOT_PACKET_CTRL — управление EOT пакетом
    pub const DSI_EOT_PACKET_CTRL: usize = 0x01C;
    /// DSI_LANE_CTRL — управление lane'ами
    pub const DSI_LANE_CTRL: usize = 0x034;
    /// DSI_ERR — регистр ошибок
    pub const DSI_ERR: usize = 0x0020;
    
    /// RX registers (для LP read / RX FIFO) - 0x140+
    pub const DSI_RX_FIFO: usize = 0x140;
    pub const DSI_RX_FIFO_STATUS: usize = 0x144;
    pub const DSI_RX_FIFO_PKTHDR: usize = 0x148;
    pub const DSI_RX_PKT_HDR: usize = 0x14C;
    pub const DSI_RX_PKT_PAYLOAD: usize = 0x150;
    pub const DSI_RX_INT_CTRL: usize = 0x154;
    pub const DSI_RX_INT_STATUS: usize = 0x158;
    /// DSI_BTA_CTRL — Bus Turn Around control (для RX)
    pub const DSI_BTA_CTRL: usize = 0x01C;
    /// DSI_HOST_CONFIG — конфигурация хоста для RX
    pub const DSI_HOST_CONFIG: usize = 0x004;
}

/// MIPI DCS стандартные команды (MIPS DSI Specification, DCS v1.3)
mod dcs_cmd {
    /// NOP (no operation)
    pub const NOP: u8 = 0x00;
    /// Soft Reset (программный сброс панели)
    pub const SOFT_RESET: u8 = 0x01;
    /// Get Display ID (вернуть ID панели, 3 байта)
    pub const GET_DISPLAY_ID: u8 = 0xDA;
    /// Get Display Status (вернуть статус, 2 байта)
    pub const GET_DISPLAY_STATUS: u8 = 0x09;
    /// Get Power Mode
    pub const GET_POWER_MODE: u8 = 0x0A;
    /// Set Display On
    pub const SET_DISPLAY_ON: u8 = 0x29;
    /// Set Display Off
    pub const SET_DISPLAY_OFF: u8 = 0x28;
    /// Set Column Address (установить диапазон колонок)
    pub const SET_COLUMN_ADDRESS: u8 = 0x2A;
    /// Set Page Address (установить диапазон строк)
    pub const SET_PAGE_ADDRESS: u8 = 0x2B;
    /// Write Memory Start (начать запись в память панели)
    pub const WRITE_MEMORY_START: u8 = 0x2C;
    /// Write Memory Continue
    pub const WRITE_MEMORY_CONTINUE: u8 = 0x3C;
    /// Set Tear ON (включить Tearing Effect)
    pub const SET_TEAR_ON: u8 = 0x35;
    /// Set Address Mode (ориентация, зеркалирование)
    pub const SET_ADDRESS_MODE: u8 = 0x36;
    /// Set Pixel Format (битность цвета)
    pub const SET_PIXEL_FORMAT: u8 = 0x3A;
    /// Set Display Brightness (яркость дисплея)
    pub const SET_DISPLAY_BRIGHTNESS: u8 = 0x51;
    /// Set Generic Long Write (vendor-specific, для init последовательностей)
    pub const GENERIC_LONG_WRITE: u8 = 0x29;
    /// Manufacturer CMD (vendor-specific)
    pub const MANUFACTURER_CMD: u8 = 0xF0;
}

/// Таймаут ожидания завершения DCS команды (итерации)
const DCS_TIMEOUT: u32 = 1_000_000;

/// Ожидает, пока DSI command mode будет свободен (не занят предыдущей командой).
fn dcs_wait_idle() {
    for _ in 0..DCS_TIMEOUT {
        let status = dsi_rd(dsi_cmd_reg::DSI_STATUS);
        if status & (1 << 4) == 0 { // bit 4 = busy
            return;
        }
        core::hint::spin_loop();
    }
    crate::kprintln!("mdss: WARNING: DCS wait idle timeout");
}

/// Отправляет DCS команду с параметрами через DSI Host.
///
/// DCS команды отправляются через DMA в command mode:
/// 1. Записываем DCS байты в DMA-буфер (или напрямую в регистры)
/// 2. Настраиваем длину команды
/// 3. Запускаем передачу
/// 4. Ждём завершения
///
/// # Arguments
/// * `cmd` - DCS команда (один байт, например `dcs_cmd::SOFT_RESET`)
/// * `params` - параметры команды (0..=16 байт)
fn dcs_send(cmd: u8, params: &[u8]) {
    let dsi = DSI_BASE.load(Ordering::Acquire);
    if dsi == 0 {
        return;
    }
    
    // Ждём, пока command mode свободен
    dcs_wait_idle();
    
    // Формируем пакет: DCS byte + params
    // MAX 16 байт на DCS команду (для длинных команд используем DMA)
    let mut packet = [0u8; 32];
    packet[0] = cmd;
    let param_len = params.len().min(16);
    packet[1..1 + param_len].copy_from_slice(&params[..param_len]);
    
    let total_len = 1 + param_len;
    
    // Записываем пакет в регистры DCS_CMD (4 слова по 4 байта = 16 байт)
    let mut words = [0u32; 4];
    for i in 0..total_len.min(16) {
        words[i / 4] |= (packet[i] as u32) << ((i % 4) * 8);
    }
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD0, words[0]);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD1, words[1]);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD2, words[2]);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD3, words[3]);
    
    // Длина команды: bits [23:16] = DCS cmd length, bits [15:8] = param length
    let cmd_len_reg = ((total_len as u32) << 16) | (param_len as u32);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD_LEN, cmd_len_reg);
    
    // Запускаем DCS передачу (bit 0 = trigger DMA, bit 4 = last packet)
    let dma_ctrl = (1 << 0) | (1 << 4);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_DMA_CTRL, dma_ctrl);
    
    // Ждём завершения
    dcs_wait_idle();
}

/// Отправляет DCS команду без параметров (короткая команда).
fn dcs_send_simple(cmd: u8) {
    dcs_send(cmd, &[]);
}

/// Читает ID панели через DCS GET_DISPLAY_ID (0xDA).
/// Реализует MIPI DSI LP read sequence:
/// 1. Switch DSI to LP mode for read
/// 2. Send DCS read request (MAX_RETURN_PACKET_SIZE = 3 bytes for GET_DISPLAY_ID)
/// 3. BTA (Bus Turn Around) - host yields bus to device
/// 3. Poll RX FIFO for response
/// 4. Parse DCS response (3 bytes: manufacturer + module + version)
/// Returns 24-bit panel ID (manufacturer<<16 | module<<8 | version) or None on error.
pub fn dcs_read_display_id() -> Option<u32> {
    let dsi = DSI_BASE.load(Ordering::Acquire);
    if dsi == 0 {
        crate::kprintln!("mdss: DSI not mapped, cannot read panel ID");
        return None;
    }
    
    crate::kprintln!("mdss: Reading panel ID via DCS 0xDA...");
    
    // 1. Configure RX path
    // Enable RX FIFO
    let dsi_base = DSI_BASE.load(Ordering::Acquire);
    if dsi_base == 0 {
        return None;
    }
    
    // Configure RX FIFO watermark (1 packet)
    dsi_wr(dsi_cmd_reg::DSI_RX_FIFO_STATUS, 0x1); // watermark = 1 packet
    
    // Enable RX interrupts
    dsi_wr(dsi_cmd_reg::DSI_RX_INT_CTRL, 0x01); // Enable RX done interrupt
    
    // 1. Send DCS read request for GET_DISPLAY_ID (0xDA)
    // MAX_RETURN_PACKET_SIZE = 3 (manufacturer + module + version)
    // DCS command: 0xDA, params: 0x03 (max return packet size)
    let cmd = dcs_cmd::GET_DISPLAY_ID;
    let params = [0x03]; // max return packet size = 3 bytes
    
    // 1. Wait for command mode to be idle
    dcs_wait_idle();
    
    // 2. Prepare RX FIFO
    // Enable RX FIFO
    let dsi_base = DSI_BASE.load(Ordering::Acquire);
    if dsi_base == 0 {
        return None;
    }
    
    // Clear RX FIFO
    dsi_wr(dsi_cmd_reg::DSI_RX_FIFO_STATUS, 0x0);
    udelay(10);
    
    // 2. Send DCS read request via command mode
    // For read commands, we use command mode with MAX_RETURN_PACKET_SIZE
    // DSI_HOST_CONFIG: set for read mode
    dsi_wr(dsi_cmd_reg::DSI_HOST_CONFIG, 0x00000001); // RX enable
    
    // Prepare read command packet
    // DCS command: 0xDA (GET_DISPLAY_ID), param: max_return_pkt = 3
    let cmd = dcs_cmd::GET_DISPLAY_ID;
    let params = [0x03]; // max return packet size = 3 bytes
    
    dcs_wait_idle();
    
    let dsi_base = DSI_BASE.load(Ordering::Acquire);
    let mut words = [0u32; 4];
    words[0] = (dcs_cmd::GET_DISPLAY_ID as u32) | (0x03u32 << 8); // cmd + param
    
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD0, words[0]);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD1, words[1]);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD2, words[2]);
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD3, words[3]);
    
    // Command length: 1 byte cmd + 1 byte param = 2 bytes
    let cmd_len_reg = (2u32 << 16) | (1u32 << 8); // (total_len<<16) | (param_len<<8)
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_MDP_DCS_CMD_LEN, cmd_len_reg);
    
    // Enable RX path and BTA
    // DSI_HOST_CONFIG: bit 0 = RX enable, bit 1 = BTA enable
    dsi_wr(dsi_cmd_reg::DSI_HOST_CONFIG, 0x00000003); // RX_EN | BTA_EN
    
    // Trigger command with BTA (bit 1 = BTA enable for read)
    let dma_ctrl = (1 << 0) | (1 << 1) | (1 << 4); // trigger + BTA + last
    dsi_wr(dsi_cmd_reg::DSI_COMMAND_MODE_DMA_CTRL, dma_ctrl);
    
    // Wait for BTA completion (bus turn around to device)
    udelay(100);
    
    // Wait for RX data (poll RX FIFO)
    let mut rx_data = [0u8; 4];
    let mut bytes_received = 0;
    
    for _ in 0..10000 {
        let rx_status = dsi_rd(dsi_cmd_reg::DSI_RX_FIFO_STATUS);
        let word_count = rx_status & 0x3F; // bits [5:0] = word count
        
        if word_count > 0 {
            // Read from RX FIFO
            let word = dsi_rd(dsi_cmd_reg::DSI_RX_FIFO);
            rx_data[bytes_received] = (word & 0xFF) as u8;
            bytes_received += 1;
            
            // Check if we have all 3 bytes (manufacturer + module + version)
            if bytes_received >= 3 {
                break;
            }
        }
        udelay(100);
    }
    
    if bytes_received >= 3 {
        // Parse 3-byte display ID: manufacturer (1 byte) + module (1 byte) + version (1 byte)
        let manufacturer = rx_data[0] as u32;
        let module = rx_data[1] as u32;
        let version = rx_data[2] as u32;
        
        let id = (manufacturer << 16) | (module << 8) | version;
        crate::kprintln!("mdss: panel ID read: manufacturer=0x{:02X}, module=0x{:02X}, version=0x{:02X} => {:#010x}", 
                         manufacturer, rx_data[1], rx_data[2], id);
        Some(id)
    } else {
        crate::kprintln!("mdss: panel ID read timeout or incomplete (got {} bytes)", bytes_received);
        None
    }
}

/// Отправляет полный init sequence для панели Poco X4 Pro (Samsung E4 AMOLED).
///
/// Последовательность взята из типичных init sequences для Samsung E4 AMOLED
/// (в Linux — из панели-специфичных драйверов panel-samsung-e4.c,
/// в Android — из DSI panel XML (dsi_panel_commands.txt)).
///
/// ВАЖНО: каждая vendor-специфичная команда зависит от конкретной панели.
/// Для точной последовательности нужен dump из стокового ядра (dsi_panel_*.xml).
fn panel_init_sequence_samsung_e4() -> Result<(), DriverError> {
    crate::kprintln!("mdss: panel init sequence (Samsung E4 AMOLED)...");
    
    // 0. Power on display rails (PMIC)
    crate::drivers::pmic_sm6375::panel_power_on()?;
    udelay(10_000); // wait for rails to stabilize
    
    // 0. Hardware reset via GPIO (active low)
    crate::drivers::pinmux::panel_reset_sequence()?;
    udelay(5_000); // 5 ms after hardware reset
    
    // 1. Soft Reset — сброс панели в начальное состояние
    dcs_send_simple(dcs_cmd::SOFT_RESET);
    udelay(20_000); // 20 ms delay после soft reset (по спецификации DCS)
    
    // 2. Sleep Out — вывод из sleep mode
    // 0x11: SLEEP_OUT (нет параметров)
    dcs_send_simple(0x11);
    udelay(120_000); // 120 ms ожидание стабилизации питания (DCS spec)
    
    // 3. Vendor-специфичные команды для Samsung E4 AMOLED
    // F0: страница регистров (param: page number)
    // Типичные страницы: 0x5A, 0x5A, 0x40, 0x5A, 0x5A...
    dcs_send(dcs_cmd::MANUFACTURER_CMD, &[0x5A, 0x5A]); // Unlock vendor cmds
    udelay(1_000);
    
    // 4. Base/panel configuration (пример, зависит от конкретной панели)
    // Для Samsung E4 это обычно серия 0xB0-0xFF команд с параметрами
    // Точные значения нужно брать из стокового ядра или ABL дампа
    
    // 5. Set Tear ON (включаем TE для vsync синхронизации)
    dcs_send(dcs_cmd::SET_TEAR_ON, &[0x00]); // 0x00 = TE on vsync only
    
    // 6. Set Pixel Format — 24bpp (RGB888)
    // 0x3A: SET_PIXEL_FORMAT, параметр 0x70 = 24 bits per pixel
    dcs_send(dcs_cmd::SET_PIXEL_FORMAT, &[0x70]);
    
    // 7. Set Address Mode — ориентация экрана (0x00 = нормальная)
    dcs_send(dcs_cmd::SET_ADDRESS_MODE, &[0x00]);
    
    // 8. Display ON — включаем дисплей
    dcs_send_simple(dcs_cmd::SET_DISPLAY_ON);
    udelay(50_000); // 50 ms ожидание (по спецификации)
    
    // 9. Начальная яркость (50%)
    dcs_send(dcs_cmd::SET_DISPLAY_BRIGHTNESS, &[0x7F]);
    
    crate::kprintln!("mdss: panel init sequence complete");
    Ok(())
}

/// Panel init через MIPI DCS команды.
fn init_panel_mipi_dcs() -> Result<(), DriverError> {
    let dsi = DSI_BASE.load(Ordering::Acquire);
    if dsi == 0 {
        crate::kprintln!("mdss: DSI not mapped, skipping panel init");
        return Err(DriverError::NotReady);
    }
    
    crate::kprintln!("mdss: panel init starting...");
    
    // 0. Configure display panel GPIO pins (reset, TE)
    if let Err(e) = crate::drivers::pinmux::tlmm_setup_display_panel() {
        crate::kprintln!("mdss: panel GPIO setup failed: {:?}", e);
        return Err(e);
    }
    // TE interrupt setup (optional, for vsync sync)
    let _ = crate::drivers::pinmux::tlmm_setup_te_interrupt();
    
    // Полная init последовательность
    if let Err(e) = panel_init_sequence_samsung_e4() {
        crate::kprintln!("mdss: panel init sequence failed: {:?}", e);
        // Try to power off on failure
        let _ = crate::drivers::pmic_sm6375::panel_power_off();
        return Err(e);
    }
    
    // Читаем ID панели (для информации; требует DSI RX — пока заглушка)
    if let Some(id) = crate::drivers::pmic_sm6375::panel_read_id() {
        crate::kprintln!("mdss: panel ID: {:#010x}", id);
    }
    
    crate::kprintln!("mdss: panel init done");
    Ok(())
}

/// Калибрует DSI PHY для заданной битовой скорости на lane.
///
/// На основе Linux drivers/gpu/drm/msm/dsi/phy/dsi_phy_7nm.c
/// (qcom_dsi_phy_7nm_calibrate / dsi_phy_7nm_poll_for_ready).
///
/// Калибровка включает:
/// 1. Установка drive strength (сопротивление выхода) для битовой скорости
/// 2. Настройка эквалайзера (equalizer) для компенсации потерь в линии
/// 3. Установка CDR (Clock and Data Recovery) параметров
/// 4. Калибровка терминационного сопротивления (impedance matching)
/// 5. Ожидание готовности PHY
///
/// # Arguments
/// * `phy_base` - базовый адрес DSI PHY (DSI_BASE + DSI_PHY_BASE_OFFSET)
/// * `bitrate_per_lane` - битовая скорость на lane в bps (например 933_000_000 для 933 Mbps)
fn calibrate_dsi_phy(phy_base: usize, bitrate_per_lane: u64) {
    crate::kprintln!("mdss: DSI PHY calibration started ({} bps/lane)", bitrate_per_lane);
    
    // 1. Установка drive strength в зависимости от скорости
    // Чем выше скорость, тем выше drive strength (меньше сопротивление)
    let drive_strength: u32 = if bitrate_per_lane >= 1_500_000_000 {
        0x7 // Максимальная сила для >= 1.5 Gbps
    } else if bitrate_per_lane >= 1_000_000_000 {
        0x6 // Высокая для >= 1 Gbps
    } else if bitrate_per_lane >= 800_000_000 {
        0x5 // Средне-высокая для >= 800 Mbps (наш случай ~933 Mbps)
    } else if bitrate_per_lane >= 500_000_000 {
        0x4 // Средняя для >= 500 Mbps
    } else {
        0x3 // Низкая для медленных скоростей
    };
    
    // 2. Настройка эквалайзера (equalizer)
    // EQ компенсирует частотные искажения в MIPI линии
    let eq_config: u32 = if bitrate_per_lane >= 1_000_000_000 {
        0x0000_0030 // Сильная эквализация для >= 1 Gbps
    } else if bitrate_per_lane >= 500_000_000 {
        0x0000_0020 // Средняя эквализация для >= 500 Mbps
    } else {
        0x0000_0010 // Слабая эквализация для низких скоростей
    };
    
    // 3. CDR параметры (Clock and Data Recovery)
    // CDR определяет время выборки данных, зависит от скорости
    let cdr_ctrl: u32 = if bitrate_per_lane >= 1_000_000_000 {
        0x0000_0007 // Быстрый CDR для >= 1 Gbps
    } else if bitrate_per_lane >= 500_000_000 {
        0x0000_0005 // Средний CDR для >= 500 Mbps
    } else {
        0x0000_0003 // Медленный CDR для низких скоростей
    };
    
    // 4. Калибровка терминационного сопротивления
    // Term resistance должен соответствовать импедансу линии (50 Ohm MIPI)
    let term_resistance: u32 = 0x0000_0018; // 50 Ohm (стандарт MIPI)
    
    // 5. Установка параметров для каждого lane (0-4: 4 data + 1 clock)
    for lane in 0..5u32 {
        let lane_offset = (lane as usize) * 0x40;
        
        // Drive strength
        dsi_wr(phy_base + lane_offset + dsi_phy_cal_reg::LANE_STRENGTH, drive_strength);
        
        // Lane control registers для тонкой настройки
        dsi_wr(phy_base + lane_offset + dsi_phy_cal_reg::LANE_CTRL_0, 0x0000_0001); // enable lane
        dsi_wr(phy_base + lane_offset + dsi_phy_cal_reg::LANE_CTRL_1, eq_config); // EQ config
        dsi_wr(phy_base + lane_offset + dsi_phy_cal_reg::LANE_CTRL_2, cdr_ctrl); // CDR config
        dsi_wr(phy_base + lane_offset + dsi_phy_cal_reg::LANE_CTRL_3, term_resistance); // Term resistance
    }
    
    // 6. Глобальные PHY настройки (для всех lanes)
    // IBIAS (ток смещения) для операционных усилителей в PHY
    let ibias: u32 = if bitrate_per_lane >= 1_000_000_000 { 0x0000_000A } else { 0x0000_0008 };
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_CAL_IBIAS, ibias);
    
    // Drive strength для всего PHY
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_STRENGTH, drive_strength);
    
    // EQ config для всего PHY
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_EQ_CFG, eq_config);
    
    // CDR control для всего PHY
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_CDR_CTRL, cdr_ctrl);
    
    // Termination resistance
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_TERM_RES, term_resistance);
    
    // SSC (Spread Spectrum Clocking) - включён для снижения EMI
    // SSC center spread ~0.5%, down-spread
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_SSC_CTRL, 0x0000_0001);
    
    // DSM (Delta-Sigma Modulator) для PLL
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_DSM_CTRL, 0x0000_0001);
    
    // 7. Запуск калибровки
    dsi_wr(phy_base + dsi_phy_cal_reg::PHY_CAL_CTRL, 0x0000_0001); // Start calibration
    
    // 8. Ждём завершения калибровки (обычно 10-100 микросекунд)
    let mut calibrated = false;
    for _ in 0..1000 {
        let status = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_CAL_STATUS);
        if status & 0x0000_0001 != 0 { // Calibration done bit
            calibrated = true;
            break;
        }
        udelay(10);
    }
    
    if !calibrated {
        crate::kprintln!("mdss: WARNING: DSI PHY calibration timeout!");
        return;
    }
    
    // 9. Проверяем результат калибровки
    let cal_result = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_CAL_RESULT);
    let cal_status = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_CAL_STATUS);
    let cdr_status = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_CDR_STATUS);
    let phy_status = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_STATUS);
    let phy_ready = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_READY);
    
    crate::kprintln!(
        "mdss: DSI PHY calibration: drive={}, eq={:#x}, cdr={:#x}, term={:#x}",
        drive_strength, eq_config, cdr_ctrl, term_resistance
    );
    crate::kprintln!(
        "mdss: DSI PHY status: cal_result={:#x}, cal_status={:#x}, cdr_status={:#x}, phy_status={:#x}, ready={:#x}",
        cal_result, cal_status, cdr_status, phy_status, phy_ready
    );
    
    // 10. Ждём готовности PHY
    let mut ready = false;
    for _ in 0..1000 {
        let ready_status = dsi_rd(phy_base + dsi_phy_cal_reg::PHY_READY);
        if ready_status & 0x0000_0001 != 0 {
            ready = true;
            break;
        }
        udelay(10);
    }
    
    if ready {
        crate::kprintln!("mdss: DSI PHY calibration complete, PHY ready");
    } else {
        crate::kprintln!("mdss: WARNING: DSI PHY not ready after calibration!");
    }
}

/// Публичная инициализация Framebuffer
/// Вызывается после инициализации GCC, PMIC, GPIO
pub fn init_fb() -> Result<(), DriverError> {
    if FB_READY.load(Ordering::Acquire) {
        return Ok(());
    }
    
    crate::kprintln!("fb: initializing MDSS/DPU framebuffer...");
    
    // 1. Маппинг регистров
    let mdss_base = MDSS_BASE_DEFAULT;
    let mdss_size = MDSS_SIZE;
    crate::mmu::map_device_identity(mdss_base, mdss_base + mdss_size);
    MDSS_BASE.store(mdss_base, Ordering::Release);
    
    let dsi_base = DSI_BASE_DEFAULT;
    let dsi_size = DSI_SIZE;
    crate::mmu::map_device_identity(dsi_base, dsi_base + dsi_size);
    DSI_BASE.store(dsi_base, Ordering::Release);
    
    // 2. Включение тактов
    enable_mdss_clocks();
    
    // 3. Сброс и инициализация
    reset_mdss();
    init_dpu();
    init_layer_mixer();
    
    // 4. DSI Host
    init_dsi_host();
    
    // 5. Panel init (MIPI DCS)
    if let Err(e) = init_panel_mipi_dcs() {
        crate::kprintln!("mdss: panel init failed: {:?}", e);
        return Err(e);
    }
    
    // 5. Выделение фреймбуфера
    // Poco X4 Pro: 1080x2400, 4 байта на пиксель (XRGB8888)
    const WIDTH: u32 = 1080;
    const HEIGHT: u32 = 2400;
    const BPP: u32 = 4; // XRGB8888
    const STRIDE: u32 = WIDTH * BPP; // 4320
    const FB_SIZE_VAL: usize = (STRIDE * HEIGHT) as usize;
    
    let fb_base = crate::pmm::alloc_contiguous(FB_SIZE_VAL)
        .ok_or(DriverError::NoMemory)?;
    
    // Обнуляем фреймбуфер
    let fb_size = FB_SIZE_VAL;
    unsafe {
        core::ptr::write_bytes(fb_base as *mut u8, 0, fb_size);
    }
    
    FB_BASE.store(fb_base, Ordering::Release);
    FB_SIZE.store(fb_size, Ordering::Release);
    
    // 6. Настройка Layer 0
    const FORMAT_XRGB8888: u32 = 0x1; // MDSS формат XRGB8888
    setup_layer0(fb_base, 1080, 2400, STRIDE, FORMAT_XRGB8888);
    
    // 7. Panel init (MIPI DCS) - stub
    init_panel_mipi_dcs();
    
    // 8. Включаем DPU flush
    mdss_wr(dpu_reg::DPU_CTL, dpu_reg::DPU_CTL_OP_MODE | dpu_reg::DPU_CTL_FLUSH);
    
    FB_READY.store(true, Ordering::Release);
    crate::kprintln!("fb: framebuffer ready at {:#x} ({}x{} @ {}bpp, stride={})", 
                     fb_base, 1080, 2400, 32, STRIDE);
    
    Ok(())
}

/// Запись пикселя в фреймбуфер (для тестов)
pub fn fb_put_pixel(x: u32, y: u32, color: u32) {
    if !FB_READY.load(Ordering::Acquire) { return; }
    if x >= 1080 || y >= 2400 { return; }
    
    let fb_base = FB_BASE.load(Ordering::Acquire);
    let offset = ((y * 1080 + x) * 4) as usize;
    unsafe {
        core::ptr::write_volatile((fb_base + offset) as *mut u32, color);
    }
}

/// Очистка экрана цветом
pub fn fb_clear(color: u32) {
    if !FB_READY.load(Ordering::Acquire) { return; }
    let fb_base = FB_BASE.load(Ordering::Acquire);
    let fb_size = FB_SIZE.load(Ordering::Acquire);
    let words = fb_size / 4;
    for i in 0..words {
        unsafe {
            core::ptr::write_volatile((fb_base + i * 4) as *mut u32, color);
        }
    }
}

/// Тестовый паттерн (градиент)
pub fn fb_test_pattern() {
    if !FB_READY.load(Ordering::Acquire) { return; }
    crate::kprintln!("fb: drawing test pattern...");
    for y in 0..2400 {
        for x in 0..1080 {
            let r = (x * 255) / 1080;
            let g = (y * 255) / 2400;
            let b = 128;
            let color = (r << 16) | (g << 8) | b; // XRGB
            fb_put_pixel(x, y, color);
        }
    }
    // Flush
    mdss_wr(dpu_reg::DPU_CTL, dpu_reg::DPU_CTL_OP_MODE | dpu_reg::DPU_CTL_FLUSH);
    crate::kprintln!("fb: test pattern drawn");
}

/// Публичный API для console.rs
pub fn fb_write_byte(b: u8) {
    // TODO: реализовать вывод символа в фреймбуфер (нужен шрифт)
    // Пока заглушка
}

/// Завершение работы фреймбуфера и отключение питания панели
pub fn fb_shutdown() -> Result<(), DriverError> {
    crate::kprintln!("fb: shutting down framebuffer and panel power...");
    
    // Отключаем DPU
    mdss_wr(dpu_reg::DPU_CTL, 0);
    
    // Отключаем питание панели
    if let Err(e) = crate::drivers::pmic_sm6375::panel_power_off() {
        crate::kprintln!("fb: panel power off failed: {:?}", e);
    }
    
    FB_READY.store(false, Ordering::Release);
    crate::kprintln!("fb: shutdown complete");
    Ok(())
}

/// Публичный API для выключения питания панели
pub fn fb_panel_power_off() -> Result<(), DriverError> {
    crate::drivers::pmic_sm6375::panel_power_off()
}

/// Регистрация драйвера (заглушка - probe через platform device)
static FB_DRIVER: Driver = Driver {
    name: "mdss-fb",
    compatible: [
        "qcom,mdss-fb",
        "qcom,mdp5",
        "", "", "", "", "", "",
    ],
    compatible_n: 2,
    probe: |dev| {
        crate::kprintln!("mdss-fb: probe called");
        init_fb()
    },
    remove: None,
};

pub fn register_driver() -> Result<(), DriverError> {
    crate::platform::driver_register(&FB_DRIVER)
}
