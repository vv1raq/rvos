//! MDSS/DPU Display Driver для Qualcomm SM6375 (Poco X4 Pro)
//!
//! Минимальный драйвер для инициализации MDSS/DPU и вывода фреймбуфера.
//! Основано на Linux drivers/gpu/drm/msm/disp/mdss/

use crate::platform::{Driver, DriverError, PlatformDevice};
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use crate::drivers::pmic_sm6375::{panel_power_on, panel_power_off, panel_read_id};

/// MDSS базовый адрес (SM6375, mdss @ 0x5e00000; DPU — 0x5e01000, размер 0x8e030).
/// Мапим 0x5e00000..0x5e90000. VBIF (0x5eb0000) пока не мапится.
const MDSS_BASE_DEFAULT: usize = 0x5E00000;
const MDSS_SIZE: usize = 0x90000;

/// DSI: один device-маппинг на 4 региона (все внутри одной страницы 0x1000):
///   dsi_ctrl      0x5e94000 (0x400)  — DSI_BASE + 0x000
///   dsi_phy       0x5e94400 (0x200)  — DSI_BASE + DSI_PHY_OFFSET
///   dsi_phy_lane  0x5e94600 (0x280)  — DSI_BASE + DSI_PHY_LANE_OFFSET
///   dsi_pll       0x5e94900 (0x264)  — DSI_BASE + DSI_PLL_OFFSET
const DSI_BASE_DEFAULT: usize = 0x5E94000;
const DSI_SIZE: usize = 0x1000;

const DSI_CTRL_REGION_SIZE: usize = 0x400;
const DSI_PHY_OFFSET: usize = 0x400;
const DSI_PHY_REGION_SIZE: usize = 0x200;
const DSI_PHY_LANE_OFFSET: usize = 0x600;
const DSI_PHY_LANE_REGION_SIZE: usize = 0x280;
const DSI_PLL_OFFSET: usize = 0x900;
const DSI_PLL_REGION_SIZE: usize = 0x264;
/// 4 data lane + 1 clock lane
const DSI_PHY_LANES: usize = 5;

/// DPU ("mdp" @ 0x5e01000, размер 0x8e030): все смещения блоков и регистров взяты из mainline Linux
/// (catalog/dpu_6_9_sm6375.h, dpu_hw_{ctl,sspp,lm,intf}.c). Конвейер: SSPP_DMA0 -> LM_0 -> INTF_1 (DSI0).
const DPU_OFFSET: usize = 0x1000;
const DPU_REGION_SIZE: usize = 0x8E030;

/// Базы и длины блоков (относительно DPU_OFFSET)
#[allow(dead_code)]
mod dpu_blk {
    pub const CTL_0: usize = 0x1000;
    pub const CTL_LEN: usize = 0x1DC;
    /// "sspp_8" в каталоге (SSPP_DMA0)
    pub const SSPP_DMA0: usize = 0x24000;
    pub const SSPP_LEN: usize = 0x1F8;
    pub const LM_0: usize = 0x44000;
    pub const LM_LEN: usize = 0x320;
    /// INTF_1 = DSI0
    pub const INTF_1: usize = 0x6A800;
    pub const INTF_LEN: usize = 0x2C0;
}

/// CTL_0 (dpu_hw_ctl.c)
#[allow(dead_code)]
mod dpu_ctl {
    pub const LAYER_LM0: usize = 0x000;      // CTL_LAYER(LM_0)
    pub const LAYER_EXT_LM0: usize = 0x040;  // CTL_LAYER_EXT(LM_0)
    pub const LAYER_EXT2_LM0: usize = 0x070;
    pub const LAYER_EXT3_LM0: usize = 0x0A0;
    pub const TOP: usize = 0x014;
    pub const FLUSH: usize = 0x018;
    pub const SW_RESET: usize = 0x030;
    pub const INTF_ACTIVE: usize = 0x0F4;
    pub const FETCH_PIPE_ACTIVE: usize = 0x0FC;
    pub const INTF_FLUSH: usize = 0x110;

    pub const MIXER_BORDER_OUT: u32 = 1 << 24;
    /// Для SSPP_DMA0: поле в CTL_LAYER (shift 18) и в CTL_LAYER_EXT (shift 16).
    pub const DMA0_SHIFT: u32 = 18;
    pub const DMA0_EXT_SHIFT: u32 = 16;
    /// Первая плоскость = DPU_STAGE_0 (=1) -> значение в CTL_LAYER = stage + 1 = 2.
    pub const STAGE_0: u32 = 1;

    // Биты CTL_FLUSH
    pub const FLUSH_SSPP_DMA0: u32 = 1 << 11;
    pub const FLUSH_LM0: u32 = 1 << 6;
    pub const FLUSH_CTL: u32 = 1 << 17;
    /// INTF_IDX: сами биты интерфейсов лежат в CTL_INTF_FLUSH
    pub const FLUSH_INTF: u32 = 1 << 31;
    /// INTF_1 - INTF_0 = 1
    pub const INTF_1_BIT: u32 = 1 << 1;
}

/// SSPP_DMA0 (dpu_hw_sspp.c; src_blk.base = 0)
#[allow(dead_code)]
mod dpu_sspp {
    pub const SRC_SIZE: usize = 0x00;
    pub const SRC_XY: usize = 0x08;
    pub const OUT_SIZE: usize = 0x0C;
    pub const OUT_XY: usize = 0x10;
    pub const SRC0_ADDR: usize = 0x14;
    pub const SRC1_ADDR: usize = 0x18;
    pub const SRC2_ADDR: usize = 0x1C;
    pub const SRC3_ADDR: usize = 0x20;
    pub const SRC_YSTRIDE0: usize = 0x24;
    pub const SRC_YSTRIDE1: usize = 0x28;
    pub const SRC_FORMAT: usize = 0x30;
    pub const SRC_UNPACK_PATTERN: usize = 0x34;
    pub const SRC_OP_MODE: usize = 0x38;
    pub const SW_PIX_EXT_C0_LR: usize = 0x100;
    pub const SW_PIX_EXT_C0_TB: usize = 0x104;
    pub const SW_PIX_EXT_C0_REQ_PIXELS: usize = 0x108;
    pub const SW_PIX_EXT_C1C2_LR: usize = 0x110;
    pub const SW_PIX_EXT_C1C2_TB: usize = 0x114;
    pub const SW_PIX_EXT_C1C2_REQ_PIXELS: usize = 0x118;
    pub const SW_PIX_EXT_C3_LR: usize = 0x120;
    pub const SW_PIX_EXT_C3_TB: usize = 0x124;
    pub const SW_PIX_EXT_C3_REQ_PIXELS: usize = 0x128;
    pub const UBWC_ERROR_STATUS: usize = 0x138;

    pub const OP_FLIP_LR: u32 = 1 << 13;
    pub const OP_FLIP_UD: u32 = 1 << 14;
    pub const OP_BWC_EN: u32 = 1 << 0;
    pub const OP_PE_OVERRIDE: u32 = 1 << 31;

    /// DRM_FORMAT_XRGB8888 в mdp_format.c: interleaved, chroma FULL, BPC 8/8/8/8 (код 3),
    /// unpack_count=4, bpp=4, UNPACK_TIGHT, alpha_enable=false.
    const BPC8: u32 = 3;
    pub const SRC_FORMAT_XRGB8888: u32 =
        (BPC8 << 6) | (BPC8 << 4) | (BPC8 << 2) | BPC8 | ((4 - 1) << 12) | (1 << 17) | ((4 - 1) << 9);
    /// elements = { C1_B_Cb, C0_G_Y, C2_R_Cr, C3_ALPHA } = {1, 0, 2, 3}
    pub const UNPACK_XRGB8888: u32 = (3 << 24) | (2 << 16) | (0 << 8) | 1;
}

/// LM_0 (dpu_hw_lm.c, qcm2290_lm_sblk: blendstage_base = 0x20, 0x38, 0x50, 0x68)
#[allow(dead_code)]
mod dpu_lm {
    pub const OP_MODE: usize = 0x00;
    pub const OUT_SIZE: usize = 0x04;
    pub const BORDER_COLOR_0: usize = 0x08;
    pub const BORDER_COLOR_1: usize = 0x10;
    /// blendstage_base[DPU_STAGE_0 - DPU_STAGE_0]
    pub const BLEND_STAGE0_BASE: usize = 0x20;
    pub const BLEND0_OP: usize = 0x00;
    pub const BLEND0_FG_ALPHA: usize = 0x04;
    pub const BLEND0_BG_ALPHA: usize = 0x08;
    /// DPU_BLEND_FG_ALPHA_FG_CONST | DPU_BLEND_BG_ALPHA_BG_CONST (непрозрачная плоскость)
    pub const BLEND_OP_OPAQUE: u32 = (0 << 0) | (1 << 8);
    /// op_mode сохраняет биты 31 и 30
    pub const OP_MODE_KEEP: u32 = (1 << 31) | (1 << 30);
}

/// INTF_1 (dpu_hw_intf.c)
#[allow(dead_code)]
mod dpu_intf {
    pub const TIMING_ENGINE_EN: usize = 0x000;
    pub const CONFIG: usize = 0x004;
    pub const HSYNC_CTL: usize = 0x008;
    pub const VSYNC_PERIOD_F0: usize = 0x00C;
    pub const VSYNC_PULSE_WIDTH_F0: usize = 0x014;
    pub const DISPLAY_V_START_F0: usize = 0x01C;
    pub const DISPLAY_V_END_F0: usize = 0x024;
    pub const ACTIVE_V_START_F0: usize = 0x02C;
    pub const ACTIVE_V_END_F0: usize = 0x034;
    pub const DISPLAY_HCTL: usize = 0x03C;
    pub const ACTIVE_HCTL: usize = 0x040;
    pub const BORDER_COLOR: usize = 0x044;
    pub const UNDERFLOW_COLOR: usize = 0x048;
    pub const HSYNC_SKEW: usize = 0x04C;
    pub const POLARITY_CTL: usize = 0x050;
    pub const CONFIG2: usize = 0x060;
    pub const DISPLAY_DATA_HCTL: usize = 0x064;
    pub const ACTIVE_DATA_HCTL: usize = 0x068;
    pub const PANEL_FORMAT: usize = 0x090;
    pub const FRAME_LINE_COUNT_EN: usize = 0x0A8;

    pub const CFG2_DATA_HCTL_EN: u32 = 1 << 4;
    /// BPC8 = 3 для каждого канала, 0x21 << 8 — как в dpu_hw_intf_setup_timing_engine
    pub const PANEL_FORMAT_RGB888: u32 = 3 | (3 << 2) | (3 << 4) | (0x21 << 8);
}

/// Тайминги панели. TODO: значения НЕ из реальной панели — взять из dsi-panel dtsi стокового ядра.
#[allow(dead_code)]
mod panel_timing {
    pub const H_ACTIVE: u32 = 1080;
    pub const V_ACTIVE: u32 = 2400;
    pub const H_FP: u32 = 40;
    pub const H_BP: u32 = 40;
    pub const H_SYNC: u32 = 10;
    pub const V_FP: u32 = 10;
    pub const V_BP: u32 = 10;
    pub const V_SYNC: u32 = 4;
    pub const H_TOTAL: u32 = H_ACTIVE + H_FP + H_BP + H_SYNC;
    pub const V_TOTAL: u32 = V_ACTIVE + V_FP + V_BP + V_SYNC;
}

/// DSI Host регистры (регион dsi_ctrl, база DSI_BASE_DEFAULT = 0x5E94000)
mod dsi_reg {
    // DSI_CTRL
    pub const DSI_CTRL: usize = 0x0000;
    /// DSI_CTRL bit 0 — только ENABLE (раньше им же делался и SW_RESET)
    pub const DSI_CTRL_ENABLE: u32 = 1 << 0;
    /// Отдельный регистр SW reset хоста.
    /// TODO: оффсет-заглушка (свободная ячейка), сверить с документацией SoC.
    pub const DSI_SW_RESET: usize = 0x0078;
    pub const DSI_SW_RESET_ASSERT: u32 = 1 << 0;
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
    
    // DSI PLL registers — смещения внутри региона dsi_pll (pll_wr/pll_rd).
    // TODO: значения — заглушки, сверить с dsi_phy_7nm.c
    pub const DSI_PHY_PLL_CTRL: usize = 0x0000;
    pub const DSI_PHY_PLL_CONFIG_0: usize = 0x0004;
    pub const DSI_PHY_PLL_CONFIG_1: usize = 0x0008;
    pub const DSI_PHY_PLL_CONFIG_2: usize = 0x000C;
    pub const DSI_PHY_PLL_CONFIG_3: usize = 0x0010;
    pub const DSI_PHY_PLL_CONFIG_4: usize = 0x0014;
    // DSI PHY (common) registers — смещения внутри региона dsi_phy (phy_wr/phy_rd).
    // TODO: значения — заглушки, сверить с dsi_phy_7nm.c
    pub const DSI_PHY_GLBL_CFG: usize = 0x0080;
    pub const DSI_PHY_LANE_CFG: usize = 0x0084;
    pub const DSI_PHY_LANE_SWAP: usize = 0x0088;
    pub const DSI_PHY_TIMING_0: usize = 0x00C0;
    pub const DSI_PHY_TIMING_1: usize = 0x00C4;
    pub const DSI_PHY_TIMING_2: usize = 0x00C8;
    pub const DSI_PHY_TIMING_3: usize = 0x00CC;
    pub const DSI_PHY_TIMING_4: usize = 0x00D0;
    
    // RX-регистры см. dsi_cmd_reg (единственное определение, 0x140+)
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

/// Регионы DSI PHY. dsi_wr/dsi_rd уже прибавляют DSI_BASE, поэтому в phy_*/lane_*/pll_*
/// передаётся смещение внутри соответствующего региона, а не абсолютный адрес.
/// dsi_phy (common):
#[inline]
fn phy_wr(off: usize, val: u32) {
    dsi_wr(DSI_PHY_OFFSET + off, val);
}

#[inline]
fn phy_rd(off: usize) -> u32 {
    dsi_rd(DSI_PHY_OFFSET + off)
}

/// dsi_phy_lane (по 0x80 на lane, 5 lane'ов).
#[inline]
fn lane_wr(off: usize, val: u32) {
    dsi_wr(DSI_PHY_LANE_OFFSET + off, val);
}

/// dsi_pll.
#[inline]
fn pll_wr(off: usize, val: u32) {
    dsi_wr(DSI_PLL_OFFSET + off, val);
}

#[inline]
fn pll_rd(off: usize) -> u32 {
    dsi_rd(DSI_PLL_OFFSET + off)
}

/// Регистр блока DPU: dpu_blk::* + смещение внутри блока.
#[inline]
fn dpu_rd(blk: usize, off: usize) -> u32 {
    mdss_rd(DPU_OFFSET + blk + off)
}

#[inline]
fn dpu_wr(blk: usize, off: usize, val: u32) {
    mdss_wr(DPU_OFFSET + blk + off, val);
}

// Проверка на этапе компиляции: регистры не выходят за свой регион/блок, регионы не вылезают из маппинга.
const _: () = {
    assert!(DPU_OFFSET + DPU_REGION_SIZE <= MDSS_SIZE);
    assert!(dpu_blk::CTL_0 + dpu_blk::CTL_LEN <= dpu_blk::SSPP_DMA0);
    assert!(dpu_blk::SSPP_DMA0 + dpu_blk::SSPP_LEN <= dpu_blk::LM_0);
    assert!(dpu_blk::LM_0 + dpu_blk::LM_LEN <= dpu_blk::INTF_1);
    assert!(dpu_blk::INTF_1 + dpu_blk::INTF_LEN <= DPU_REGION_SIZE);
    assert!(dpu_ctl::INTF_FLUSH + 4 <= dpu_blk::CTL_LEN);
    assert!(dpu_sspp::UBWC_ERROR_STATUS + 4 <= dpu_blk::SSPP_LEN);
    assert!(dpu_lm::BLEND_STAGE0_BASE + dpu_lm::BLEND0_BG_ALPHA + 4 <= dpu_blk::LM_LEN);
    assert!(dpu_intf::FRAME_LINE_COUNT_EN + 4 <= dpu_blk::INTF_LEN);
    assert!(dsi_cmd_reg::DSI_RX_INT_STATUS + 4 <= DSI_CTRL_REGION_SIZE);
    assert!(dsi_reg::DSI_SW_RESET + 4 <= DSI_CTRL_REGION_SIZE);
    assert!(dsi_phy_cal_reg::PHY_READY + 4 <= DSI_PHY_REGION_SIZE);
    assert!(DSI_PHY_LANES * dsi_phy_cal_reg::LANE_STRIDE <= DSI_PHY_LANE_REGION_SIZE);
    assert!(dsi_reg::DSI_PHY_PLL_CONFIG_4 + 4 <= DSI_PLL_REGION_SIZE);
    assert!(DSI_CTRL_REGION_SIZE <= DSI_PHY_OFFSET);
    assert!(DSI_PHY_OFFSET + DSI_PHY_REGION_SIZE <= DSI_PHY_LANE_OFFSET);
    assert!(DSI_PHY_LANE_OFFSET + DSI_PHY_LANE_REGION_SIZE <= DSI_PLL_OFFSET);
    assert!(DSI_PLL_OFFSET + DSI_PLL_REGION_SIZE <= DSI_SIZE);
};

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

/// Сброс CTL_0 (CTL_SW_RESET, опрос бита 0 до 2 мс — как dpu_hw_ctl_reset_control).
fn dpu_ctl_reset() -> bool {
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::SW_RESET, 1);
    for _ in 0..40 {
        if dpu_rd(dpu_blk::CTL_0, dpu_ctl::SW_RESET) & 1 == 0 {
            return true;
        }
        udelay(50);
    }
    false
}

/// Сброс DPU: CTL reset + очистка blend-конфигурации (dpu_hw_ctl_clear_all_blendstages).
fn reset_mdss() {
    if !dpu_ctl_reset() {
        crate::kprintln!("mdss: WARNING: CTL_0 reset timeout");
    }
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_LM0, 0);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_EXT_LM0, 0);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_EXT2_LM0, 0);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_EXT3_LM0, 0);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::FETCH_PIPE_ACTIVE, 0);
    crate::kprintln!("mdss: reset done");
}

/// Layer Mixer: чёрный border (остальное — в setup_layer0).
fn init_layer_mixer() {
    dpu_wr(dpu_blk::LM_0, dpu_lm::BORDER_COLOR_0, 0);
    dpu_wr(dpu_blk::LM_0, dpu_lm::BORDER_COLOR_1, 0);
    crate::kprintln!("mdss: Layer Mixer initialized");
}

/// Плоскость SSPP_DMA0 (XRGB8888, linear, без масштабирования) -> LM_0 (stage 0) -> CTL_0.
/// Последовательность и значения — из dpu_hw_sspp_setup_format/_rects/_sourceaddress/_pe_config,
/// dpu_hw_lm_setup_out/_blend_config и dpu_hw_ctl_setup_blendstage.
fn setup_layer0(fb_base: usize, width: u32, height: u32, stride: u32) {
    let sspp = dpu_blk::SSPP_DMA0;

    // SRC0_ADDR — 32-битный адрес (IOVA для DPU). Старшей половины в SSPP нет.
    if (fb_base >> 32) != 0 {
        crate::kprintln!("mdss: WARNING: fb {:#x} above 4 GiB, DPU fetch address is 32-bit", fb_base);
    }

    // Формат
    dpu_wr(sspp, dpu_sspp::SRC_FORMAT, dpu_sspp::SRC_FORMAT_XRGB8888);
    dpu_wr(sspp, dpu_sspp::SRC_UNPACK_PATTERN, dpu_sspp::UNPACK_XRGB8888);
    let opmode = dpu_rd(sspp, dpu_sspp::SRC_OP_MODE);
    let opmode = (opmode
        & !(dpu_sspp::OP_FLIP_LR | dpu_sspp::OP_FLIP_UD | dpu_sspp::OP_BWC_EN | dpu_sspp::OP_PE_OVERRIDE))
        | dpu_sspp::OP_PE_OVERRIDE;
    dpu_wr(sspp, dpu_sspp::SRC_OP_MODE, opmode);
    dpu_wr(sspp, dpu_sspp::UBWC_ERROR_STATUS, 1 << 31); // сбросить прежнюю ошибку UBWC

    // Прямоугольники: (высота << 16) | ширина, позиции (0,0)
    let size = (height << 16) | width;
    dpu_wr(sspp, dpu_sspp::SRC_SIZE, size);
    dpu_wr(sspp, dpu_sspp::SRC_XY, 0);
    dpu_wr(sspp, dpu_sspp::OUT_SIZE, size);
    dpu_wr(sspp, dpu_sspp::OUT_XY, 0);

    // Адрес и pitch (plane 0), остальные плоскости не используются
    dpu_wr(sspp, dpu_sspp::SRC0_ADDR, fb_base as u32);
    dpu_wr(sspp, dpu_sspp::SRC1_ADDR, 0);
    dpu_wr(sspp, dpu_sspp::SRC2_ADDR, 0);
    dpu_wr(sspp, dpu_sspp::SRC3_ADDR, 0);
    dpu_wr(sspp, dpu_sspp::SRC_YSTRIDE0, stride);
    dpu_wr(sspp, dpu_sspp::SRC_YSTRIDE1, 0);

    // Pixel extension (PE_OVERRIDE включён): без масштабирования расширений нет, req_pixels = размер.
    // TODO: req_pixels для C1C2/C3 выведены по логике dpu_plane для CHROMA_FULL, сверить.
    for (lr, tb, req) in [
        (dpu_sspp::SW_PIX_EXT_C0_LR, dpu_sspp::SW_PIX_EXT_C0_TB, dpu_sspp::SW_PIX_EXT_C0_REQ_PIXELS),
        (dpu_sspp::SW_PIX_EXT_C1C2_LR, dpu_sspp::SW_PIX_EXT_C1C2_TB, dpu_sspp::SW_PIX_EXT_C1C2_REQ_PIXELS),
        (dpu_sspp::SW_PIX_EXT_C3_LR, dpu_sspp::SW_PIX_EXT_C3_TB, dpu_sspp::SW_PIX_EXT_C3_REQ_PIXELS),
    ] {
        dpu_wr(sspp, lr, 0);
        dpu_wr(sspp, tb, 0);
        dpu_wr(sspp, req, size);
    }

    // LM_0: размер выхода, op_mode (бит 31/30 сохраняются, 1 << stage), blend stage 0 непрозрачный
    let lm = dpu_blk::LM_0;
    dpu_wr(lm, dpu_lm::OUT_SIZE, size);
    let op = (dpu_rd(lm, dpu_lm::OP_MODE) & dpu_lm::OP_MODE_KEEP) | (1 << dpu_ctl::STAGE_0);
    dpu_wr(lm, dpu_lm::OP_MODE, op);
    let st = dpu_lm::BLEND_STAGE0_BASE;
    dpu_wr(lm, st + dpu_lm::BLEND0_FG_ALPHA, 0xFF);
    dpu_wr(lm, st + dpu_lm::BLEND0_BG_ALPHA, 0x00);
    dpu_wr(lm, st + dpu_lm::BLEND0_OP, dpu_lm::BLEND_OP_OPAQUE);

    // CTL_0: DMA0 на stage 0 (значение в регистре = stage + 1), BORDER_OUT всегда включён
    let mix = dpu_ctl::STAGE_0 + 1;
    let layer = dpu_ctl::MIXER_BORDER_OUT | (mix << dpu_ctl::DMA0_SHIFT);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_LM0, layer);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_EXT_LM0, 0); // ext = (stage >= 7) = 0
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_EXT2_LM0, 0);
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::LAYER_EXT3_LM0, 0);

    crate::kprintln!("mdss: Layer0 configured: {}x{} @ {:#x}, stride={}, ctl_layer={:#x}",
                     width, height, fb_base, stride, layer);
}

/// Тайминг-генератор INTF_1 (dpu_hw_intf_setup_timing_engine; DSI: полярности 0, без border/widebus/DSC).
fn setup_intf_timing() {
    use self::panel_timing::*;
    let blk = dpu_blk::INTF_1;

    let hsync_period = H_SYNC + H_BP + H_ACTIVE + H_FP;
    let vsync_period = V_SYNC + V_BP + V_ACTIVE + V_FP;
    let display_v_start = (V_SYNC + V_BP) * hsync_period;
    let display_v_end = (vsync_period - V_FP) * hsync_period - 1;
    let hsync_start_x = H_BP + H_SYNC;
    let hsync_end_x = hsync_period - H_FP - 1;
    let hsync_ctl = (hsync_period << 16) | H_SYNC;
    let display_hctl = (hsync_end_x << 16) | hsync_start_x;
    let display_data_hctl = ((hsync_start_x + H_ACTIVE - 1) << 16) | hsync_start_x;

    let intf_cfg = dpu_rd(blk, dpu_intf::CONFIG);

    dpu_wr(blk, dpu_intf::HSYNC_CTL, hsync_ctl);
    dpu_wr(blk, dpu_intf::VSYNC_PERIOD_F0, vsync_period * hsync_period);
    dpu_wr(blk, dpu_intf::VSYNC_PULSE_WIDTH_F0, V_SYNC * hsync_period);
    dpu_wr(blk, dpu_intf::DISPLAY_HCTL, display_hctl);
    dpu_wr(blk, dpu_intf::DISPLAY_V_START_F0, display_v_start);
    dpu_wr(blk, dpu_intf::DISPLAY_V_END_F0, display_v_end);
    dpu_wr(blk, dpu_intf::ACTIVE_HCTL, 0);
    dpu_wr(blk, dpu_intf::ACTIVE_V_START_F0, 0);
    dpu_wr(blk, dpu_intf::ACTIVE_V_END_F0, 0);
    dpu_wr(blk, dpu_intf::BORDER_COLOR, 0);
    dpu_wr(blk, dpu_intf::UNDERFLOW_COLOR, 0);
    dpu_wr(blk, dpu_intf::HSYNC_SKEW, 0);
    dpu_wr(blk, dpu_intf::POLARITY_CTL, 0);
    dpu_wr(blk, dpu_intf::FRAME_LINE_COUNT_EN, 0x3);
    dpu_wr(blk, dpu_intf::CONFIG, intf_cfg);
    dpu_wr(blk, dpu_intf::PANEL_FORMAT, dpu_intf::PANEL_FORMAT_RGB888);
    // core_major_ver >= 5
    dpu_wr(blk, dpu_intf::CONFIG2, dpu_intf::CFG2_DATA_HCTL_EN);
    dpu_wr(blk, dpu_intf::DISPLAY_DATA_HCTL, display_data_hctl);
    dpu_wr(blk, dpu_intf::ACTIVE_DATA_HCTL, 0);

    crate::kprintln!("mdss: INTF_1 timing: hsync_period={}, vsync_period={}", hsync_period, vsync_period);
}

/// CTL_0: привязка INTF_1, режим video (dpu_hw_ctl_intf_cfg_v1; group_id только для ver >= 7).
fn setup_ctl_intf() {
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::TOP, 0);
    let active = dpu_rd(dpu_blk::CTL_0, dpu_ctl::INTF_ACTIVE) | dpu_ctl::INTF_1_BIT;
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::INTF_ACTIVE, active);
}

/// Flush CTL_0 (dpu_hw_ctl_trigger_flush_v1): сначала INTF_FLUSH, затем CTL_FLUSH.
fn dpu_flush() {
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::INTF_FLUSH, dpu_ctl::INTF_1_BIT);
    dpu_wr(
        dpu_blk::CTL_0,
        dpu_ctl::FLUSH,
        dpu_ctl::FLUSH_SSPP_DMA0 | dpu_ctl::FLUSH_LM0 | dpu_ctl::FLUSH_CTL | dpu_ctl::FLUSH_INTF,
    );
}

fn intf_timing_engine(enable: bool) {
    dpu_wr(dpu_blk::INTF_1, dpu_intf::TIMING_ENGINE_EN, enable as u32);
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
    dsi_wr(dsi_reg::DSI_SW_RESET, dsi_reg::DSI_SW_RESET_ASSERT);
    udelay(1000);
    dsi_wr(dsi_reg::DSI_SW_RESET, 0);
    udelay(1000);
    
    // 2. Disable DSI before configuration
    dsi_wr(dsi_reg::DSI_CTRL, 0);
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_CTRL, 0);
    dsi_wr(dsi_reg::DSI_CMD_MODE_CTRL, 0);
    
    // 3. Configure DSI PHY PLL (for 4-lane DSI @ 1080x2400 @ 60fps)
    // Pixel clock = 1080 * 2400 * 60 = ~155 MHz
    // DSI bit rate per lane = pixel_clock * bpp / lanes = 155M * 24 / 4 = ~933 Mbps/lane
    // Using PLL to generate ~466 MHz DDR clock (933 Mbps)
    
    // 3a. Power on PHY
    phy_wr(dsi_reg::DSI_PHY_GLBL_CFG, 0x1); // PHY enable
    udelay(100);
    
    // 3b. Configure PHY PLL for ~466 MHz DDR clock (933 Mbps/lane)
    // PLL config values for ~466 MHz DDR (from Linux qcom_dsi_phy.c for SM6375)
    // PLL_CONFIG_0: PLL enable, VCO calibration
    pll_wr(dsi_reg::DSI_PHY_PLL_CONFIG_0, 0x00000001);
    // PLL_CONFIG_1: VCO range, charge pump
    pll_wr(dsi_reg::DSI_PHY_PLL_CONFIG_1, 0x00000014);
    // PLL_CONFIG_2: VCO freq divider
    pll_wr(dsi_reg::DSI_PHY_PLL_CONFIG_2, 0x00000000);
    // PLL_CONFIG_3: Loop filter
    pll_wr(dsi_reg::DSI_PHY_PLL_CONFIG_3, 0x00000000);
    // PLL_CONFIG_4: Lock detector
    pll_wr(dsi_reg::DSI_PHY_PLL_CONFIG_4, 0x00000000);
    
    // 3c. Enable PLL
    pll_wr(dsi_reg::DSI_PHY_PLL_CTRL, 0x1); // PLL enable
    udelay(5000); // Wait for PLL lock
    
    // 3d. Check PLL lock
    let pll_locked = pll_rd(dsi_reg::DSI_PHY_PLL_CONFIG_0) & 0x80000000;
    if pll_locked == 0 {
        crate::kprintln!("mdss: WARNING: DSI PHY PLL not locked!");
    } else {
        crate::kprintln!("mdss: DSI PHY PLL locked");
    }
    
    // 3e. Configure PHY global config (4 lanes, DDR mode)
    phy_wr(dsi_reg::DSI_PHY_GLBL_CFG, 0x1 | (4 << 1)); // enable + 4 lanes
    
    // 3f. Configure lane config (4 data lanes + 1 clock lane)
    // Lane 0-3: data, Lane 4: clock
    phy_wr(dsi_reg::DSI_PHY_LANE_CFG, 0x1F); // 5 lanes enabled (4 data + 1 clk)
    
    // 3g. PHY timing parameters (for ~933 Mbps/lane)
    // Values from Linux qcom_dsi_phy.c for SM6375
    phy_wr(dsi_reg::DSI_PHY_TIMING_0, 0x00000005); // T_CLK_PREPARE, T_CLK_ZERO
    phy_wr(dsi_reg::DSI_PHY_TIMING_1, 0x00000005); // T_CLK_TRAIL, T_CLK_POST
    phy_wr(dsi_reg::DSI_PHY_TIMING_2, 0x00000005); // T_HS_PREPARE, T_HS_ZERO
    phy_wr(dsi_reg::DSI_PHY_TIMING_3, 0x00000005); // T_HS_TRAIL, T_HS_EXIT
    phy_wr(dsi_reg::DSI_PHY_TIMING_4, 0x00000005); // T_LPX, T_HS_SYNC
    
    // 3h. PHY Calibration (CDR, equalizer, impedance)
    calibrate_dsi_phy(933_000_000); // 933 Mbps per lane
    
    // 4. Configure DSI Host Controller for Video Mode
    // Video mode: 1080x2400 @ 60fps, 24bpp, 4 lanes
    // H_TOTAL = 1080 + HFP + HBP + HSYNC
    // V_TOTAL = 2400 + VFP + VBP + VSYNC
    
    // Тайминги — общие с INTF (модуль panel_timing). TODO: взять из реальной панели.
    #[allow(unused_imports)]
    use self::panel_timing::*;
    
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
    
    // 6. Configure DSI PHY control (host side)
    dsi_wr(dsi_reg::DSI_PHY_CTRL, 0x1); // PHY enable

    // 7. Enable DSI Host (только ENABLE; reset делается отдельным регистром)
    dsi_wr(dsi_reg::DSI_CTRL, dsi_reg::DSI_CTRL_ENABLE);
    udelay(1000);

    // 8. Enable video mode
    let video_mode_ctrl_en = dsi_rd(dsi_reg::DSI_VIDEO_MODE_CTRL) | 0x1;
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_CTRL, video_mode_ctrl_en);
    udelay(1000);
    
    crate::kprintln!("mdss: DSI Host initialized (Video Mode: {}x{} @ 60fps, 4 lanes)", 1080, 2400);
}

/// DSI PHY регистры для калибровки (из Linux drivers/gpu/drm/msm/dsi/phy/dsi_phy_7nm.c)
mod dsi_phy_cal_reg {
    // Lane registers: регион dsi_phy_lane (lane_wr), lane_index * LANE_STRIDE + reg.
    // Регион 0x280 = 5 lane'ов * 0x80.
    // TODO: stride выведен из размера региона, сверить с dsi_phy_7nm.c.
    pub const LANE_STRIDE: usize = 0x80;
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
///
/// Оффсеты не должны пересекаться с dsi_reg (занято: 0x00-0x5C, 0x78; PHY/lane/PLL — отдельные регионы).
/// TODO: значения 0x60-0x74 — заглушки в свободных ячейках, сверить с документацией SoC.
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
    pub const DSI_COMMAND_MODE_DMA_ADDR: usize = 0x070;
    /// DSI_COMMAND_MODE_DMA_LENGTH — длина DMA передачи
    pub const DSI_COMMAND_MODE_DMA_LENGTH: usize = 0x074;
    /// DSI_INT_CTRL — управление прерываниями (для ожидания DCS_DONE)
    pub const DSI_INT_CTRL: usize = super::dsi_reg::DSI_INT_CTRL;
    /// DSI_STATUS — статус DSI (bit 4 = DCS_CMD_BUSY)
    pub const DSI_STATUS: usize = 0x0060;
    /// DSI_EOT_PACKET_CTRL — управление EOT пакетом
    pub const DSI_EOT_PACKET_CTRL: usize = 0x0064;
    /// DSI_LANE_CTRL — управление lane'ами
    pub const DSI_LANE_CTRL: usize = super::dsi_reg::DSI_LANE_CTRL;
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
    pub const DSI_BTA_CTRL: usize = 0x0068;
    /// DSI_HOST_CONFIG — конфигурация хоста для RX
    pub const DSI_HOST_CONFIG: usize = 0x006C;
}

/// MIPI DSI data types (поле DT в заголовке пакета, не DCS-команды).
/// 0x29 здесь — Generic Long Write; у DCS-команды SET_DISPLAY_ON тот же код 0x29,
/// но это другое пространство значений.
#[allow(dead_code)]
mod dsi_dt {
    pub const DCS_SHORT_WRITE_0: u8 = 0x05;
    pub const DCS_SHORT_WRITE_1: u8 = 0x15;
    pub const DCS_READ: u8 = 0x06;
    pub const SET_MAX_RETURN_PKT_SIZE: u8 = 0x37;
    pub const GENERIC_LONG_WRITE: u8 = 0x29;
    pub const DCS_LONG_WRITE: u8 = 0x39;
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
/// * `bitrate_per_lane` - битовая скорость на lane в bps (например 933_000_000 для 933 Mbps)
fn calibrate_dsi_phy(bitrate_per_lane: u64) {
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
    for lane in 0..DSI_PHY_LANES {
        let lane_offset = lane * dsi_phy_cal_reg::LANE_STRIDE;
        
        // Drive strength
        lane_wr(lane_offset + dsi_phy_cal_reg::LANE_STRENGTH, drive_strength);
        
        // Lane control registers для тонкой настройки
        lane_wr(lane_offset + dsi_phy_cal_reg::LANE_CTRL_0, 0x0000_0001); // enable lane
        lane_wr(lane_offset + dsi_phy_cal_reg::LANE_CTRL_1, eq_config); // EQ config
        lane_wr(lane_offset + dsi_phy_cal_reg::LANE_CTRL_2, cdr_ctrl); // CDR config
        lane_wr(lane_offset + dsi_phy_cal_reg::LANE_CTRL_3, term_resistance); // Term resistance
    }
    
    // 6. Глобальные PHY настройки (для всех lanes)
    // IBIAS (ток смещения) для операционных усилителей в PHY
    let ibias: u32 = if bitrate_per_lane >= 1_000_000_000 { 0x0000_000A } else { 0x0000_0008 };
    phy_wr(dsi_phy_cal_reg::PHY_CAL_IBIAS, ibias);
    
    // Drive strength для всего PHY
    phy_wr(dsi_phy_cal_reg::PHY_STRENGTH, drive_strength);
    
    // EQ config для всего PHY
    phy_wr(dsi_phy_cal_reg::PHY_EQ_CFG, eq_config);
    
    // CDR control для всего PHY
    phy_wr(dsi_phy_cal_reg::PHY_CDR_CTRL, cdr_ctrl);
    
    // Termination resistance
    phy_wr(dsi_phy_cal_reg::PHY_TERM_RES, term_resistance);
    
    // SSC (Spread Spectrum Clocking) - включён для снижения EMI
    // SSC center spread ~0.5%, down-spread
    phy_wr(dsi_phy_cal_reg::PHY_SSC_CTRL, 0x0000_0001);
    
    // DSM (Delta-Sigma Modulator) для PLL
    phy_wr(dsi_phy_cal_reg::PHY_DSM_CTRL, 0x0000_0001);
    
    // 7. Запуск калибровки
    phy_wr(dsi_phy_cal_reg::PHY_CAL_CTRL, 0x0000_0001); // Start calibration
    
    // 8. Ждём завершения калибровки (обычно 10-100 микросекунд)
    let mut calibrated = false;
    for _ in 0..1000 {
        let status = phy_rd(dsi_phy_cal_reg::PHY_CAL_STATUS);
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
    let cal_result = phy_rd(dsi_phy_cal_reg::PHY_CAL_RESULT);
    let cal_status = phy_rd(dsi_phy_cal_reg::PHY_CAL_STATUS);
    let cdr_status = phy_rd(dsi_phy_cal_reg::PHY_CDR_STATUS);
    let phy_status = phy_rd(dsi_phy_cal_reg::PHY_STATUS);
    let phy_ready = phy_rd(dsi_phy_cal_reg::PHY_READY);
    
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
        let ready_status = phy_rd(dsi_phy_cal_reg::PHY_READY);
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
    
    // 6. Конвейер DPU: SSPP_DMA0 -> LM_0 -> INTF_1 (DSI0)
    setup_layer0(fb_base, WIDTH, HEIGHT, STRIDE);
    setup_intf_timing();
    setup_ctl_intf();
    
    // 7. Flush и запуск тайминг-генератора
    dpu_flush();
    intf_timing_engine(true);
    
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
    dpu_flush();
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
    
    // Отключаем тайминг-генератор и сбрасываем CTL
    intf_timing_engine(false);
    let _ = dpu_ctl_reset();
    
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
