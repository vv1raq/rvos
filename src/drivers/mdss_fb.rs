//! MDSS/DPU Display Driver для Qualcomm SM6375 (Poco X4 Pro)
//!
//! Минимальный драйвер для инициализации MDSS/DPU и вывода фреймбуфера.
//! Адреса и смещения — из stock DTS SM6375 (yupik):
//!   arch/arm64/boot/dts/vendor/qcom/display/yupik-sde-common.dtsi
//!   arch/arm64/boot/dts/vendor/qcom/yupik.dtsi
//! и заголовков stock-ядра (dsi_ctrl_reg.h, dsi_ctrl_hw_cmn.c, dsi_phy_7nm.c).
//!
//! Каждое значение помечено статусом:
//!   VERIFIED   — взято напрямую из DTS/исходника stock-ядра;
//!   INFERRED   — собрано из формулы/соседних полей;
//!   UNVERIFIED — требует проверки на железе (см. TODO).

use crate::platform::{Driver, DriverError, PlatformDevice};
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use crate::drivers::pmic_sm6375::{panel_power_on, panel_power_off, panel_read_id};

/// MDSS MDP: `qcom,mdss_mdp@ae00000`, reg = <0x0ae00000 0x84000> (VERIFIED).
/// DPU top (SDE_OFF) = 0x1000, размер MDP = 0x84000.
const MDSS_BASE_DEFAULT: usize = 0x0AE0_0000;
const MDSS_SIZE: usize = 0x0008_4000;

/// cont_splash region (ABL-initialized framebuffer) — VERIFIED from DTB:
/// reserved-memory node `cont_splash_region` at 0x8520_0000, size 0x00C0_0000 (12 MiB).
/// ABL initializes Samsung E4 AMOLED panel (1080x2400, XRGB8888, stride=4320)
/// and configures DPU to scan this region.
pub const CONT_SPLASH_BASE: usize = 0x8520_0000;
pub const CONT_SPLASH_SIZE: usize = 0x00C0_0000;
pub const SPLASH_FB_WIDTH: u32 = 1080;
pub const SPLASH_FB_HEIGHT: u32 = 2400;
pub const SPLASH_FB_STRIDE: u32 = 4320; // 1080 * 4 (XRGB8888)
pub const SPLASH_FB_BPP: u32 = 4;

/// DSI: отдельные окна внутри страницы 0x0AE94000:
///   dsi_ctrl      0x0AE94000 (0x400)  — DSI_BASE + 0x000
///   dsi_phy       0x0AE94400 (0x200)  — DSI_BASE + DSI_PHY_OFFSET
///   dsi_phy_lane  0x0AE94600 (0x280)  — DSI_BASE + DSI_PHY_LANE_OFFSET
///   dsi_pll       0x0AE94900 (0x27C)  — DSI_BASE + DSI_PLL_OFFSET
/// DSI_CTRL base и длины — `yupik-sde-common.dtsi:247,287,288` (VERIFIED).
const DSI_BASE_DEFAULT: usize = 0x0AE9_4000;
const DSI_SIZE: usize = 0x1000;

const DSI_CTRL_REGION_SIZE: usize = 0x400;
const DSI_PHY_OFFSET: usize = 0x400;
const DSI_PHY_REGION_SIZE: usize = 0x200;
const DSI_PHY_LANE_OFFSET: usize = 0x600;
const DSI_PHY_LANE_REGION_SIZE: usize = 0x280;
const DSI_PLL_OFFSET: usize = 0x900;
const DSI_PLL_REGION_SIZE: usize = 0x27C;
/// 4 data lane + 1 clock lane
const DSI_PHY_LANES: usize = 5;

/// DPU: `mdp_phys + qcom,sde-off` = 0x0AE00000 + 0x1000 (VERIFIED).
/// Смещения блоков — из stock `yupik-sde-common.dtsi`:
///   CTL_0 0x16000, VIG0 0x5000, DMA0 0x25000, LM_0 0x45000,
///   DSPP_0 0x55000, INTF_1 0x36000, PP_0 0x6A000, DSC_0 0x81000.
const DPU_OFFSET: usize = 0x1000;
const DPU_REGION_SIZE: usize = MDSS_SIZE - DPU_OFFSET;

/// Базы и длины блоков (относительно DPU_OFFSET, т.е. относительно 0x0AE00000)
#[allow(dead_code)]
mod dpu_blk {
    /// CTL_0: `qcom,sde-ctl-off = <0x16000 ...>`, size 0x1E8 (VERIFIED).
    pub const CTL_0: usize = 0x16000;
    pub const CTL_LEN: usize = 0x1E8;
    /// SSPP VIG0: `qcom,sde-sspp-off = <0x5000 ...>` (VERIFIED).
    pub const SSPP_VIG0: usize = 0x5000;
    /// SSPP DMA0: второй элемент `qcom,sde-sspp-off` = 0x25000 (VERIFIED).
    pub const SSPP_DMA0: usize = 0x25000;
    pub const SSPP_LEN: usize = 0x1F8;
    /// LM_0: `qcom,sde-mixer-off = <0x45000 ...>` (VERIFIED).
    pub const LM_0: usize = 0x45000;
    pub const LM_LEN: usize = 0x320;
    /// DSPP_0: `qcom,sde-dspp-off = <0x55000>` (VERIFIED).
    pub const DSPP_0: usize = 0x55000;
    pub const DSPP_LEN: usize = 0x1800;
    /// INTF_1 = DSI0: `qcom,sde-intf-off = <0x35000 0x36000 ...>` (VERIFIED).
    pub const INTF_1: usize = 0x36000;
    pub const INTF_LEN: usize = 0x2C4;
    /// PP_0: `qcom,sde-pp-off = <0x6a000 ...>` (VERIFIED).
    pub const PP_0: usize = 0x6A000;
    pub const PP_LEN: usize = 0x100;
    /// DSC_0: `qcom,sde-dsc-off = <0x81000 ...>` (VERIFIED).
    pub const DSC_0: usize = 0x81000;
    pub const DSC_LEN: usize = 0x100;
}

/// CTL_0 (dpu_hw_ctl.c)
#[allow(dead_code)]
mod dpu_ctl {
    pub const LAYER_LM0: usize = 0x000;      // CTL_LAYER(LM_0)
    pub const LAYER_EXT_LM0: usize = 0x040;  // CTL_LAYER_EXT(LM_0)
    pub const LAYER_EXT2_LM0: usize = 0x070;
    pub const LAYER_EXT3_LM0: usize = 0x0A0;
    pub const LAYER_EXT4_LM0: usize = 0x0B8;
    pub const TOP: usize = 0x014;
    pub const FLUSH: usize = 0x018;
    pub const SW_RESET: usize = 0x030;
    pub const PREPARE: usize = 0x0D0;
    pub const INTF_ACTIVE: usize = 0x0F4;
    pub const FETCH_PIPE_ACTIVE: usize = 0x0FC;
    pub const INTF_FLUSH: usize = 0x110;

    /// INTF_ACTIVE register: bit 1 = INTF_1 (VERIFIED: used in init_sequence).
    pub const INTF_1_BIT: u32 = 1 << 1;
    pub const MIXER_BORDER_OUT: u32 = 1 << 24;
    /// Для SSPP_DMA0: поле в CTL_LAYER (shift 18) и в CTL_LAYER_EXT (shift 16).
    pub const DMA0_SHIFT: u32 = 18;
    pub const DMA0_EXT_SHIFT: u32 = 16;
    /// Первая плоскость = DPU_STAGE_0 (=1) -> значение в CTL_LAYER = stage + 1 = 2.
    pub const STAGE_0: u32 = 1;

    // Биты CTL_FLUSH (drivers/gpu/drm/msm/disp/dpu1/dpu_hw_ctl.c) — VERIFIED:
    //   [0] SSPP_VIG0, [1] SSPP_VIG1, [2] SSPP_VIG2, [3] SSPP_RGB0,
    //   [4] SSPP_RGB1, [5] SSPP_RGB2, [6] LM_0, [7] LM_1, [8] LM_2,
    //   [9] LM_3, [10] LM_4, [11] SSPP_DMA0, [12] SSPP_DMA1,
    //   [16] WB, [17] CTL, [18] SSPP_VIG3, [19] SSPP_RGB3,
    //   [20] LM_5, [22] SSPP_CURSOR0, [23] SSPP_CURSOR1,
    //   [24] SSPP_DMA2, [25] SSPP_DMA3,
    //   [28] INTF_3, [29] INTF_2, [30] INTF_1, [31] INTF_0.
    pub const FLUSH_SSPP_VIG0: u32 = 1 << 0;
    pub const FLUSH_SSPP_VIG1: u32 = 1 << 1;
    pub const FLUSH_SSPP_VIG2: u32 = 1 << 2;
    pub const FLUSH_SSPP_RGB0: u32 = 1 << 3;
    pub const FLUSH_SSPP_RGB1: u32 = 1 << 4;
    pub const FLUSH_SSPP_RGB2: u32 = 1 << 5;
    pub const FLUSH_LM0: u32 = 1 << 6;
    pub const FLUSH_LM1: u32 = 1 << 7;
    pub const FLUSH_LM2: u32 = 1 << 8;
    pub const FLUSH_LM3: u32 = 1 << 9;
    pub const FLUSH_LM4: u32 = 1 << 10;
    pub const FLUSH_SSPP_DMA0: u32 = 1 << 11;
    pub const FLUSH_SSPP_DMA1: u32 = 1 << 12;
    pub const FLUSH_WB: u32 = 1 << 16;
    pub const FLUSH_CTL: u32 = 1 << 17;
    pub const FLUSH_SSPP_VIG3: u32 = 1 << 18;
    pub const FLUSH_SSPP_RGB3: u32 = 1 << 19;
    pub const FLUSH_LM5: u32 = 1 << 20;
    pub const FLUSH_SSPP_CURSOR0: u32 = 1 << 22;
    pub const FLUSH_SSPP_CURSOR1: u32 = 1 << 23;
    pub const FLUSH_SSPP_DMA2: u32 = 1 << 24;
    pub const FLUSH_SSPP_DMA3: u32 = 1 << 25;
    pub const FLUSH_INTF_3: u32 = 1 << 28;
    pub const FLUSH_INTF_2: u32 = 1 << 29;
    pub const FLUSH_INTF_1: u32 = 1 << 30;
    pub const FLUSH_INTF_0: u32 = 1 << 31;
    // CTL_FETCH_PIPE_ACTIVE: bit(pipe). Для DMA0 (pipe 1?) — TODO: номер pipe
    // зависит от каталога; в stock SM6375 SSPP-индексы 0..3 (VIG0, DMA0..2).
    pub const FETCH_PIPE_DMA0: u32 = 1 << 1;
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

    /// DRM_FORMAT_XRGB8888 (dpu_hw_sspp.c:252-270, mdp_format.c:264-268) — VERIFIED:
    /// FRAME_FORMAT=LINEAR(0), CHROMA_SAMP=FULL(0), SOLID_FILL=0, FETCH_TYPE=LINEAR(0),
    /// UNPACK_TIGHT=0, UNPACK_ALIGN_MSB=0, YUV_CSC=0, DX=0, UNPACK_COUNT-1=3 (4 компонента),
    /// ROT90=0, BPP-1=3 (4 байта/пиксель), SRCC3_EN=0, BPC=3 (8 бит) для G/Y,B/Cb,R/Cr,A.
    /// Итог: 0x0000_36FF.
    pub const SRC_FORMAT_XRGB8888: u32 = 0x0000_36FF;
    /// elements = { C1_B_Cb, C0_G_Y, C2_R_Cr, C3_ALPHA } = {1, 0, 2, 3} — VERIFIED.
    pub const UNPACK_XRGB8888: u32 = 0x0302_0001;
}

/// LM_0 (dpu_hw_lm.c, dpu_hw_catalog.c:406-411).
/// stock `qcom,sde-mixer-blendstages = <0x9>` (yupik-sde-common.dtsi:131),
/// база stage 0 = 0x20, шаг 0x18 (VERIFIED).
#[allow(dead_code)]
mod dpu_lm {
    pub const OP_MODE: usize = 0x00;
    pub const OUT_SIZE: usize = 0x04;
    pub const BORDER_COLOR_0: usize = 0x08;
    pub const BORDER_COLOR_1: usize = 0x10;
    /// blendstage_base[DPU_STAGE_0 - DPU_STAGE_0]
    pub const BLEND_STAGE0_BASE: usize = 0x20;
    pub const BLEND_STAGE_STRIDE: usize = 0x18;
    pub const BLEND_STAGE_COUNT: usize = 9;
    pub const BLEND0_OP: usize = 0x00;
    pub const BLEND0_FG_ALPHA: usize = 0x04;
    pub const BLEND0_BG_ALPHA: usize = 0x08;
    pub const MISR_CTRL: usize = 0x310;
    pub const MISR_SIGNATURE: usize = 0x314;
    /// DPU_BLEND_FG_ALPHA_FG_CONST | DPU_BLEND_BG_ALPHA_BG_CONST (непрозрачная плоскость).
    /// TODO: enum-значения полей [1:0]/[9:8] в карте не извлечены.
    pub const BLEND_OP_OPAQUE: u32 = (0 << 0) | (1 << 8);
    /// LM_OP_MODE: [31] SPLIT_LEFT_RIGHT (VERIFIED). Бит 30 сохраняем как раньше.
    pub const OP_MODE_KEEP: u32 = (1 << 31) | (1 << 30);
    pub const OP_MODE_SPLIT_LEFT_RIGHT: u32 = 1 << 31;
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
    pub const DSI_CMD_MODE_TRIGGER_EN: usize = 0x084;
    pub const PANEL_FORMAT: usize = 0x090;
    pub const FRAME_LINE_COUNT_EN: usize = 0x0A8;
    pub const PROG_FETCH_START: usize = 0x170;
    pub const INTF_MUX: usize = 0x25C;
    pub const STATUS: usize = 0x26C;

    // INTF_CONFIG (dpu_hw_intf.c:91-92,279) — VERIFIED:
    pub const CFG_ACTIVE_H_EN: u32 = 1 << 29;
    pub const CFG_ACTIVE_V_EN: u32 = 1 << 30;
    pub const CFG_PROG_FETCH_EN: u32 = 1 << 31;
    pub const CFG2_DATA_HCTL_EN: u32 = 1 << 4;
    pub const CFG2_DATABUS_WIDEN: u32 = 1 << 0;
    pub const CFG2_DCE_DATA_COMPRESS: u32 = 1 << 12;
    /// BPC8 = 3 для каждого канала, 0x21 << 8 — как в dpu_hw_intf_setup_timing_engine.
    /// Итог: 0x0000_213F (VERIFIED).
    pub const PANEL_FORMAT_RGB888: u32 = 0x0000_213F;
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

/// DSI Host регистры (регион dsi_ctrl, база DSI_BASE_DEFAULT = 0x0AE94000).
///
/// Источник: stock `dsi_ctrl_reg.h` (5.4.302) — оффсеты VERIFIED.
/// ВАЖНО: mainline `dsi.xml` использует другие оффсеты (CTRL 0x0/STATUS 0x4),
/// для SM6375 нужно брать stock-карту.
mod dsi_reg {
    pub const DSI_HW_VERSION: usize = 0x0000;
    pub const DSI_CTRL: usize = 0x0004;
    pub const DSI_STATUS: usize = 0x0008;
    pub const DSI_FIFO_STATUS: usize = 0x000C;
    pub const DSI_VIDEO_MODE_CTRL: usize = 0x0010;
    pub const DSI_VIDEO_MODE_SYNC_DATATYPE: usize = 0x0014;
    pub const DSI_VIDEO_MODE_PIXEL_DATATYPE: usize = 0x0018;
    pub const DSI_VIDEO_MODE_BLANKING_DATATYPE: usize = 0x001C;
    pub const DSI_VIDEO_MODE_DATA_CTRL: usize = 0x0020;
    pub const DSI_VIDEO_MODE_ACTIVE_H: usize = 0x0024;
    pub const DSI_VIDEO_MODE_ACTIVE_V: usize = 0x0028;
    pub const DSI_VIDEO_MODE_TOTAL: usize = 0x002C;
    pub const DSI_VIDEO_MODE_HSYNC: usize = 0x0030;
    pub const DSI_VIDEO_MODE_VSYNC: usize = 0x0034;
    pub const DSI_VIDEO_MODE_VSYNC_VPOS: usize = 0x0038;
    pub const DSI_COMMAND_MODE_DMA_CTRL: usize = 0x003C;
    pub const DSI_COMMAND_MODE_MDP_CTRL: usize = 0x0040;
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD_CTRL: usize = 0x0044;
    pub const DSI_DMA_CMD_OFFSET: usize = 0x0048;
    pub const DSI_DMA_CMD_LENGTH: usize = 0x004C;
    pub const DSI_DMA_FIFO_CTRL: usize = 0x0050;
    pub const DSI_DMA_NULL_PACKET_DATA: usize = 0x0054;
    pub const DSI_COMMAND_MODE_MDP_STREAM0_CTRL: usize = 0x0058;
    pub const DSI_COMMAND_MODE_MDP_STREAM0_TOTAL: usize = 0x005C;
    pub const DSI_COMMAND_MODE_MDP_STREAM1_CTRL: usize = 0x0060;
    pub const DSI_COMMAND_MODE_MDP_STREAM1_TOTAL: usize = 0x0064;
    pub const DSI_ACK_ERR_STATUS: usize = 0x0068;
    pub const DSI_RDBK_DATA0: usize = 0x006C;
    pub const DSI_RDBK_DATA1: usize = 0x0070;
    pub const DSI_RDBK_DATA2: usize = 0x0074;
    pub const DSI_RDBK_DATA3: usize = 0x0078;
    pub const DSI_RDBK_DATATYPE0: usize = 0x007C;
    pub const DSI_RDBK_DATATYPE1: usize = 0x0080;
    pub const DSI_TRIG_CTRL: usize = 0x0084;
    pub const DSI_EXT_MUX: usize = 0x0088;
    pub const DSI_EXT_MUX_TE_PULSE_DETECT_CTRL: usize = 0x008C;
    pub const DSI_CMD_MODE_DMA_SW_TRIGGER: usize = 0x0090;
    pub const DSI_CMD_MODE_MDP_SW_TRIGGER: usize = 0x0094;
    pub const DSI_CMD_MODE_BTA_SW_TRIGGER: usize = 0x0098;
    pub const DSI_RESET_SW_TRIGGER: usize = 0x009C;
    pub const DSI_MISR_CMD_CTRL: usize = 0x00A0;
    pub const DSI_MISR_VIDEO_CTRL: usize = 0x00A4;
    pub const DSI_LANE_STATUS: usize = 0x00A8;
    pub const DSI_LANE_CTRL: usize = 0x00AC;
    pub const DSI_LANE_SWAP_CTRL: usize = 0x00B0;
    pub const DSI_DLN0_PHY_ERR: usize = 0x00B4;
    pub const DSI_LP_TIMER_CTRL: usize = 0x00B8;
    pub const DSI_HS_TIMER_CTRL: usize = 0x00BC;
    pub const DSI_TIMEOUT_STATUS: usize = 0x00C0;
    pub const DSI_CLKOUT_TIMING_CTRL: usize = 0x00C4;
    pub const DSI_EOT_PACKET: usize = 0x00C8;
    pub const DSI_EOT_PACKET_CTRL: usize = 0x00CC;
    pub const DSI_ERR_INT_MASK0: usize = 0x010C;
    pub const DSI_INT_CTRL: usize = 0x0110;
    pub const DSI_SOFT_RESET: usize = 0x0118;
    pub const DSI_CLK_CTRL: usize = 0x011C;
    pub const DSI_CLK_STATUS: usize = 0x0120;
    pub const DSI_PHY_SW_RESET: usize = 0x012C;
    pub const DSI_COMMAND_MODE_MDP_IDLE_CTRL: usize = 0x0194;
    pub const DSI_COMMAND_MODE_MDP_CTRL2: usize = 0x01B8;
    pub const DSI_RDBK_DATA_CTRL: usize = 0x01D4;
    pub const DSI_TEST_PATTERN_GEN_CTRL: usize = 0x015C;
    pub const DSI_TEST_PATTERN_GEN_CMD_DMA_INIT_VAL: usize = 0x017C;
    pub const DSI_TPG_DMA_FIFO_STATUS: usize = 0x01DC;
    pub const DSI_TPG_DMA_FIFO_WRITE_TRIGGER: usize = 0x01E0;
    pub const DSI_DSI_TIMING_FLUSH: usize = 0x01E4;
    pub const DSI_DSI_TIMING_DB_MODE: usize = 0x01E8;
    pub const DSI_TPG_DMA_FIFO_RESET: usize = 0x01EC;
    pub const DSI_VERSION: usize = 0x01F4;

    // DSI_CTRL (0x004) поля (dsi_ctrl_hw_cmn.c:135-144,659-716) — VERIFIED.
    pub const DSI_CTRL_DSI_EN: u32 = 1 << 0;
    pub const DSI_CTRL_VIDEO_MODE_EN: u32 = 1 << 1;
    pub const DSI_CTRL_CMD_MODE_EN: u32 = 1 << 2;
    pub const DSI_CTRL_CLK_LANE_EN: u32 = 1 << 8;
    pub const DSI_CTRL_DATA_LANE0_EN: u32 = 1 << 4;
    pub const DSI_CTRL_DATA_LANE1_EN: u32 = 1 << 5;
    pub const DSI_CTRL_DATA_LANE2_EN: u32 = 1 << 6;
    pub const DSI_CTRL_DATA_LANE3_EN: u32 = 1 << 7;
    pub const DSI_CTRL_ECC_CHECK: u32 = 1 << 20;
    pub const DSI_CTRL_CRC_CHECK: u32 = 1 << 24;

    // DSI_SOFT_RESET (0x118): 0x1, затем 0x0 (dsi_ctrl_hw_cmn.c:196-199) — VERIFIED.
    pub const DSI_SOFT_RESET_ASSERT: u32 = 1 << 0;
    // DSI_PHY_SW_RESET (0x12C): BIT(24)|BIT(0), затем 0 (dsi_ctrl_hw_cmn.c:160-163) — VERIFIED.
    pub const DSI_PHY_SW_RESET_MASK: u32 = (1 << 24) | (1 << 0);
    // DSI_CLK_CTRL (0x11C): host_setup пишет 0x23F (dsi_ctrl_hw_cmn.c:132) — VERIFIED.
    pub const DSI_CLK_CTRL_ENABLE_CLKS: u32 = 0x23F;
    // force-on маска [0..5,8,9,11,21] (dsi_ctrl_hw_cmn.c:21,681) — VERIFIED.
    pub const DSI_CLK_CTRL_FORCE_ON: u32 =
        (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5)
        | (1 << 8) | (1 << 9) | (1 << 11) | (1 << 21);
    // DSI_INT_CTRL (0x110): [0] CMD_DMA_DONE, [5] BTA_DONE, [8] CMD_MDP_DONE (VERIFIED).
    pub const DSI_INT_CMD_DMA_DONE: u32 = 1 << 0;
    pub const DSI_INT_BTA_DONE: u32 = 1 << 5;
    pub const DSI_INT_CMD_MDP_DONE: u32 = 1 << 8;
    // DSI_STATUS (0x008): [2] CMD_MODE_MDP_BUSY (dsi_ctrl_hw_cmn.c:1678) — VERIFIED.
    pub const DSI_STATUS_CMD_MODE_MDP_BUSY: u32 = 1 << 2;
    // DSI_COMMAND_MODE_MDP_DCS_CMD_CTRL (0x044): [16] INSERT_DCS_COMMAND (VERIFIED).
    pub const DSI_DCS_INSERT_CMD: u32 = 1 << 16;
    // DSI_TRIG_CTRL (0x084): [31] TRIGGER (VERIFIED).
    pub const DSI_TRIG_CTRL_TRIGGER: u32 = 1 << 31;
    // DSI_LANE_CTRL (0x0AC): ULPS enter [4:0], exit [12:8] (VERIFIED).
    pub const DSI_LANE_CTRL_ULPS_ENTER: u32 = 0x1F;
    pub const DSI_LANE_CTRL_ULPS_EXIT: u32 = 0x1F << 8;
    // DSI_VIDEO_MODE_CTRL (0x010) поля (dsi_ctrl_hw_cmn.c:584-594) — VERIFIED.
    pub const DSI_VIDEO_MODE_CTRL_LAST_LINE_INTERLEAVE: u32 = 1 << 31;
    pub const DSI_VIDEO_MODE_CTRL_AVR: u32 = 1 << 29;
    pub const DSI_VIDEO_MODE_CTRL_PULSE_MODE_HSA_HE: u32 = 1 << 28;
    pub const DSI_VIDEO_MODE_CTRL_DCE: u32 = 1 << 25;
    pub const DSI_VIDEO_MODE_CTRL_HFP_LP11: u32 = 1 << 24;
    pub const DSI_VIDEO_MODE_CTRL_HBP_LP11: u32 = 1 << 20;
    pub const DSI_VIDEO_MODE_CTRL_HSA_LP11: u32 = 1 << 16;
    pub const DSI_VIDEO_MODE_CTRL_EOF_BLLP_LP11: u32 = 1 << 15;
    pub const DSI_VIDEO_MODE_CTRL_BLLP_LP11: u32 = 1 << 12;
    // DSI_COMMAND_MODE_DMA_CTRL (0x03C) поля (VERIFIED, кроме bit30/26 — UNVERIFIED).
    pub const DSI_DMA_CTRL_ENABLE: u32 = 1 << 31;
    pub const DSI_DMA_CTRL_WC_SEL: u32 = 1 << 29;
    pub const DSI_DMA_CTRL_EMBEDDED_MODE: u32 = 1 << 28;
    pub const DSI_DMA_CTRL_PACKET_TYPE: u32 = 1 << 24;
}

static MDSS_BASE: AtomicUsize = AtomicUsize::new(0);
static DSI_BASE: AtomicUsize = AtomicUsize::new(0);
static FB_READY: AtomicBool = AtomicBool::new(false);
static FB_BASE: AtomicUsize = AtomicUsize::new(0);
static FB_SIZE: AtomicUsize = AtomicUsize::new(0);

/// Text console state for splash framebuffer (2x scaled font8x16 = 16x32 per char)
/// Screen: 1080x2400 -> grid 67x75 chars (with 2x scaling)
static SPLASH_CURSOR_X: AtomicU32 = AtomicU32::new(0);
static SPLASH_CURSOR_Y: AtomicU32 = AtomicU32::new(0);
const SPLASH_CHAR_W: u32 = 16; // 8 * 2
const SPLASH_CHAR_H: u32 = 32; // 16 * 2
const SPLASH_COLS: u32 = SPLASH_FB_WIDTH / SPLASH_CHAR_W; // 67
const SPLASH_ROWS: u32 = SPLASH_FB_HEIGHT / SPLASH_CHAR_H; // 75
const SPLASH_TAB_SIZE: u32 = 4;

/// Dark background color for splash (XRGB8888): 0xFF000814
const SPLASH_BG_COLOR: u32 = 0xFF000814;
/// Startup indicator bar color: bright cyan
const SPLASH_BAR_COLOR: u32 = 0xFF00FFFF;
/// Text color: white
const SPLASH_FG_COLOR: u32 = 0xFFFFFFFF;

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
// Блоки DPU разбросаны в адресном пространстве (не последовательно), проверяем что каждый блок
// + его длина <= DPU_REGION_SIZE (VERIFIED из stock DTS).
const _: () = {
    assert!(DPU_OFFSET + DPU_REGION_SIZE <= MDSS_SIZE);
    assert!(dpu_blk::CTL_0 + dpu_blk::CTL_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::SSPP_VIG0 + dpu_blk::SSPP_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::SSPP_DMA0 + dpu_blk::SSPP_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::LM_0 + dpu_blk::LM_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::DSPP_0 + dpu_blk::DSPP_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::INTF_1 + dpu_blk::INTF_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::PP_0 + dpu_blk::PP_LEN <= DPU_REGION_SIZE);
    assert!(dpu_blk::DSC_0 + dpu_blk::DSC_LEN <= DPU_REGION_SIZE);
    assert!(dpu_ctl::INTF_FLUSH + 4 <= dpu_blk::CTL_LEN);
    assert!(dpu_sspp::UBWC_ERROR_STATUS + 4 <= dpu_blk::SSPP_LEN);
    assert!(dpu_lm::BLEND_STAGE0_BASE + dpu_lm::BLEND0_BG_ALPHA + 4 <= dpu_blk::LM_LEN);
    assert!(dpu_intf::FRAME_LINE_COUNT_EN + 4 <= dpu_blk::INTF_LEN);
    assert!(dsi_reg::DSI_RDBK_DATA_CTRL + 4 <= DSI_CTRL_REGION_SIZE);
    assert!(dsi_reg::DSI_PHY_SW_RESET + 4 <= DSI_CTRL_REGION_SIZE);
    assert!(dsi_phy_cal_reg::PHY_STATUS + 4 <= DSI_PHY_REGION_SIZE);
    assert!(DSI_PHY_LANES * dsi_phy_cal_reg::LANE_STRIDE <= DSI_PHY_LANE_REGION_SIZE);
    assert!(dsi_phy_cal_reg::PLL_PERF_OPTIMIZE + 4 <= DSI_PLL_REGION_SIZE);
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

/// Включение MDSS/DPU тактов через GCC (stock gcc-blair.h clock IDs) — VERIFIED.
fn enable_mdss_clocks() {
    use crate::drivers::gcc_sm6375::{gcc_clk_enable, gcc_clk_id};
    
    // Display clocks from GCC (per yupik.dtsi / gcc-blair.h)
    let _ = gcc_clk_enable(gcc_clk_id::GCC_DISP_AHB_CLK);           // 83
    let _ = gcc_clk_enable(gcc_clk_id::GCC_DISP_GPLL0_CLK_SRC);     // 84
    let _ = gcc_clk_enable(gcc_clk_id::GCC_DISP_GPLL0_DIV_CLK_SRC); // 85
    let _ = gcc_clk_enable(gcc_clk_id::GCC_DISP_HF_AXI_CLK);        // 86
    let _ = gcc_clk_enable(gcc_clk_id::GCC_DISP_SLEEP_CLK);         // 87
    let _ = gcc_clk_enable(gcc_clk_id::GCC_DISP_XO_CLK);            // 89
    
    // DISPCC clocks for DSI
    use crate::drivers::gcc_sm6375::{dispcc_clk_enable, dispcc_reg};
    let _ = dispcc_clk_enable(dispcc_reg::DISP_CC_MDSS_AHB_CLK);        // 1
    let _ = dispcc_clk_enable(dispcc_reg::DISP_CC_MDSS_MDP_CLK);        // 9
    let _ = dispcc_clk_enable(dispcc_reg::DISP_CC_MDSS_PCLK0_CLK);      // 13
    let _ = dispcc_clk_enable(dispcc_reg::DISP_CC_MDSS_BYTE0_CLK);      // 3
    let _ = dispcc_clk_enable(dispcc_reg::DISP_CC_MDSS_ESC0_CLK);       // 7
    let _ = dispcc_clk_enable(dispcc_reg::DISP_CC_MDSS_VSYNC_CLK);      // 19
    
    crate::kprintln!("mdss: clocks enabled (GCC + DISPCC)");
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
    dpu_wr(dpu_blk::CTL_0, dpu_ctl::INTF_FLUSH, dpu_ctl::FLUSH_INTF_1);
    dpu_wr(
        dpu_blk::CTL_0,
        dpu_ctl::FLUSH,
        dpu_ctl::FLUSH_SSPP_DMA0 | dpu_ctl::FLUSH_LM0 | dpu_ctl::FLUSH_CTL | dpu_ctl::FLUSH_INTF_1,
    );
}

fn intf_timing_engine(enable: bool) {
    dpu_wr(dpu_blk::INTF_1, dpu_intf::TIMING_ENGINE_EN, enable as u32);
}

/// Инициализация DSI Host.
///
/// Последовательность — stock `dsi_ctrl_hw_cmn.c` (dsi_ctrl_hw_cmn_sw_reset,
/// dsi_ctrl_hw_cmn_host_init, dsi_ctrl_hw_cmn_ctrl_enable) и mainline
/// `dsi_host.c` (dsi_sw_reset / dsi_ctrl_enable / dsi_timing_setup).
fn init_dsi_host() {
    if DSI_BASE.load(Ordering::Acquire) == 0 {
        crate::kprintln!("mdss: DSI base not mapped!");
        return;
    }

    crate::kprintln!("mdss: Initializing DSI Host...");

    // 1. DSI_CTRL = 0 (контроллер выключен), затем SOFT_RESET (0x118) — VERIFIED.
    dsi_wr(dsi_reg::DSI_CTRL, 0);
    dsi_wr(dsi_reg::DSI_SOFT_RESET, dsi_reg::DSI_SOFT_RESET_ASSERT);
    udelay(1000);
    dsi_wr(dsi_reg::DSI_SOFT_RESET, 0);
    udelay(100);

    // 2. PHY SW reset (host-side): 0x12C = BIT(24)|BIT(0), затем 0 — VERIFIED.
    dsi_wr(dsi_reg::DSI_PHY_SW_RESET, dsi_reg::DSI_PHY_SW_RESET_MASK);
    udelay(1000);
    dsi_wr(dsi_reg::DSI_PHY_SW_RESET, 0);
    udelay(100);

    // 3. Такты DSI: ENABLE_CLKS = 0x23F (mainline dsi_host.c) — VERIFIED.
    dsi_wr(dsi_reg::DSI_CLK_CTRL, dsi_reg::DSI_CLK_CTRL_ENABLE_CLKS);

    // 4. PHY + PLL.
    dsi_phy_enable(933_000_000);

    // 5. Видео-тайминги (stock dsi_ctrl_hw_cmn_set_video_timing) — VERIFIED.
    use self::panel_timing::*;
    let h_total = H_TOTAL - 1;
    let v_total = V_TOTAL - 1;
    let active_h_start = H_SYNC + H_BP;
    let active_h_end = active_h_start + H_ACTIVE;
    let active_v_start = V_SYNC + V_BP;
    let active_v_end = active_v_start + V_ACTIVE;

    dsi_wr(
        dsi_reg::DSI_VIDEO_MODE_ACTIVE_H,
        ((active_h_end & 0xFFFF) << 16) | (active_h_start & 0xFFFF),
    );
    dsi_wr(
        dsi_reg::DSI_VIDEO_MODE_ACTIVE_V,
        ((active_v_end & 0xFFFF) << 16) | (active_v_start & 0xFFFF),
    );
    dsi_wr(
        dsi_reg::DSI_VIDEO_MODE_TOTAL,
        ((v_total & 0xFFFF) << 16) | (h_total & 0xFFFF),
    );
    dsi_wr(
        dsi_reg::DSI_VIDEO_MODE_HSYNC,
        ((H_SYNC & 0xFFFF) << 16),
    );
    dsi_wr(
        dsi_reg::DSI_VIDEO_MODE_VSYNC,
        ((V_SYNC & 0xFFFF) << 16),
    );
    dsi_wr(
        dsi_reg::DSI_VIDEO_MODE_VSYNC_VPOS,
        ((V_SYNC & 0xFFFF) << 16),
    );
    // RGB888: dst_format=0, traffic_mode=0 (non-burst sync pulses), vc_id=0.
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_CTRL, 0);
    dsi_wr(dsi_reg::DSI_VIDEO_MODE_DATA_CTRL, 0);
    dsi_wr(dsi_reg::DSI_DSI_TIMING_DB_MODE, 0);
    dsi_wr(dsi_reg::DSI_HS_TIMER_CTRL, 0x3FD08);
    dsi_wr(dsi_reg::DSI_MISR_VIDEO_CTRL, 0x10100);
    dsi_wr(dsi_reg::DSI_DSI_TIMING_FLUSH, 0x1);
    // DSI_LANE_CTRL: без ULPS.
    dsi_wr(dsi_reg::DSI_LANE_CTRL, 0);

    // 6. DSI_CTRL: enable + video mode + clock lane + 4 data lanes — VERIFIED.
    let ctrl = dsi_reg::DSI_CTRL_DSI_EN
        | dsi_reg::DSI_CTRL_VIDEO_MODE_EN
        | dsi_reg::DSI_CTRL_CLK_LANE_EN
        | dsi_reg::DSI_CTRL_DATA_LANE0_EN
        | dsi_reg::DSI_CTRL_DATA_LANE1_EN
        | dsi_reg::DSI_CTRL_DATA_LANE2_EN
        | dsi_reg::DSI_CTRL_DATA_LANE3_EN;
    dsi_wr(dsi_reg::DSI_CTRL, ctrl);
    udelay(1000);

    crate::kprintln!(
        "mdss: DSI Host initialized (Video Mode: {}x{} @ 60fps, 4 lanes)",
        1080, 2400
    );
}

/// DSI PHY регистры (регион dsi_phy = DSI_BASE + 0x400; lane = DSI_BASE + 0x600;
/// pll = DSI_BASE + 0x900). Источник: stock `dsi_phy_7nm.xml`,
/// `dsi_phy_hw_v4_0.c`, `dsi_phy_7nm.c` — оффсеты VERIFIED.
#[allow(dead_code)]
mod dsi_phy_cal_reg {
    // Lane: 5 lane'ов (n=0..4), stride 0x80 (dsi_phy_hw_v4_0.c:66).
    pub const LANE_STRIDE: usize = 0x80;
    pub const LNX_CFG0: usize = 0x00;
    pub const LNX_CFG1: usize = 0x04;
    pub const LNX_CFG2: usize = 0x08;
    pub const LNX_TEST_DATAPATH: usize = 0x0C;
    pub const LNX_PIN_SWAP: usize = 0x10;
    pub const LNX_LPRX_CTRL: usize = 0x14;
    pub const LNX_TX_DCTRL: usize = 0x18;

    // PHY common (dsi_phy_7nm.xml).
    pub const PHY_REVISION_ID0: usize = 0x000;
    pub const PHY_REVISION_ID1: usize = 0x004;
    pub const PHY_REVISION_ID2: usize = 0x008;
    pub const PHY_REVISION_ID3: usize = 0x00C;
    pub const PHY_CLK_CFG0: usize = 0x010;
    pub const PHY_CLK_CFG1: usize = 0x014;
    pub const PHY_GLBL_CTRL: usize = 0x018;
    pub const PHY_RBUF_CTRL: usize = 0x01C;
    pub const PHY_VREG_CTRL_0: usize = 0x020;
    pub const PHY_CTRL_0: usize = 0x024;
    pub const PHY_CTRL_1: usize = 0x028;
    pub const PHY_CTRL_2: usize = 0x02C;
    pub const PHY_CTRL_3: usize = 0x030;
    pub const PHY_LANE_CFG0: usize = 0x034;
    pub const PHY_LANE_CFG1: usize = 0x038;
    pub const PHY_PLL_CNTRL: usize = 0x03C;
    pub const PHY_LANE_CTRL0: usize = 0x0A0;
    pub const PHY_TIMING_CTRL_0: usize = 0x0B4;
    pub const PHY_TIMING_CTRL_1: usize = 0x0B8;
    pub const PHY_TIMING_CTRL_2: usize = 0x0BC;
    pub const PHY_TIMING_CTRL_3: usize = 0x0C0;
    pub const PHY_TIMING_CTRL_4: usize = 0x0C4;
    pub const PHY_TIMING_CTRL_5: usize = 0x0C8;
    pub const PHY_TIMING_CTRL_6: usize = 0x0CC;
    pub const PHY_TIMING_CTRL_7: usize = 0x0D0;
    pub const PHY_TIMING_CTRL_8: usize = 0x0D4;
    pub const PHY_TIMING_CTRL_9: usize = 0x0D8;
    pub const PHY_TIMING_CTRL_10: usize = 0x0DC;
    pub const PHY_TIMING_CTRL_11: usize = 0x0E0;
    pub const PHY_TIMING_CTRL_12: usize = 0x0E4;
    pub const PHY_TIMING_CTRL_13: usize = 0x0E8;
    pub const PHY_GLBL_HSTX_STR_CTRL_0: usize = 0x0EC;
    pub const PHY_GLBL_HSTX_STR_CTRL_1: usize = 0x0F0;
    pub const PHY_GLBL_RESCODE_OFFSET_TOP_CTRL: usize = 0x0F4;
    pub const PHY_GLBL_RESCODE_OFFSET_BOT_CTRL: usize = 0x0F8;
    pub const PHY_GLBL_RESCODE_OFFSET_MID_CTRL: usize = 0x0FC;
    pub const PHY_GLBL_LPTX_STR_CTRL: usize = 0x100;
    pub const PHY_GLBL_PEMPH_CTRL_0: usize = 0x104;
    pub const PHY_GLBL_PEMPH_CTRL_1: usize = 0x108;
    pub const PHY_GLBL_STR_SWI_CAL_SEL_CTRL: usize = 0x10C;
    pub const PHY_VREG_CTRL_1: usize = 0x110;
    pub const PHY_CTRL_4: usize = 0x114;
    pub const PHY_GLBL_DIGTOP_SPARE4: usize = 0x128;
    pub const PHY_STATUS: usize = 0x140;
    pub const PHY_LANE_STATUS0: usize = 0x148;
    pub const PHY_LANE_STATUS1: usize = 0x14C;

    // PLL (dsi_phy_7nm.c / dsi_phy_7nm.xml).
    pub const PLL_LOCK_DELAY: usize = 0x194;
    pub const PLL_COMMON_STATUS_ONE: usize = 0x1B0;
    pub const PLL_PERF_OPTIMIZE: usize = 0x260;

    // Значения (dsi_phy_hw_v4_0.c:dsi_phy_hw_dphy_enable, dsi_pll_5nm.c) — VERIFIED.
    pub const VREG_CTRL_0_LE_1500: u32 = 0x53;
    pub const VREG_CTRL_0_GT_1500: u32 = 0x52;
    pub const VREG_CTRL_1_VAL: u32 = 0x5C;
    pub const CTRL_0_POWER_UP_ALL: u32 = 0x7F;
    pub const CTRL_0_DIG_PLL_UP: u32 = (1 << 6) | (1 << 5);
    pub const CTRL_2_FULL_RATE: u32 = 0x40;
    pub const GLBL_HSTX_STR_CTRL_0_VAL: u32 = 0x88;
    pub const GLBL_LPTX_STR_CTRL_VAL: u32 = 0x55;
    pub const RESCODE_TOP_LE_1500: u32 = 0x3D;
    pub const RESCODE_TOP_GT_1500: u32 = 0x00;
    pub const RESCODE_BOT_LE_1500: u32 = 0x39;
    pub const RESCODE_BOT_GT_1500: u32 = 0x3C;
    pub const LANE_CTRL0_EN_ALL: u32 = 0x1F;
    pub const LANE_CFG0_DEFAULT: u32 = 0x21; // BIT(0) | BIT(1)<<4
    pub const LANE_CFG1_DEFAULT: u32 = 0x84; // BIT(2) | BIT(3)<<4
    pub const LANE_CFG2_DATA: u32 = 0x0A;
    pub const LANE_CFG2_CLOCK: u32 = 0x8A;
    pub const LANE_LPRX_LANE0: u32 = 0x03;
    pub const TX_DCTRL_V4_1: [u32; 5] = [0x40, 0x40, 0x40, 0x46, 0x41];
    pub const PLL_LOCK_DELAY_VAL: u32 = 0x06;
    pub const PLL_PERF_OPTIMIZE_VAL: u32 = 0x22;
    pub const PLL_LOCK_BIT: u32 = 1 << 0;
    pub const GLBL_DIGTOP_SPARE4_RESET: u32 = 1 << 0;
}

/// Включение DSI PHY и PLL (stock `dsi_phy_hw_dphy_enable` + `dsi_pll_5nm_commit`).
///
/// SM6375 использует `qcom,dsi-phy-v4.1` + `dsi_pll_5nm` (yupik-sde-common.dtsi:283,292).
/// `bitrate_per_lane` — битовая скорость на lane; при <= 1500 МГц VREG_CTRL_0 = 0x53,
/// иначе 0x52 (dsi_phy_hw_v4_0.c:346-351) — VERIFIED.
fn dsi_phy_enable(bitrate_per_lane: u64) {
    use self::dsi_phy_cal_reg as r;

    let less_than_1500 = bitrate_per_lane <= 1_500_000_000;

    // 1. De-assert digital/PLL power down, затем assert PLL core reset.
    phy_wr(r::PHY_CTRL_0, r::CTRL_0_DIG_PLL_UP);
    phy_wr(r::PHY_PLL_CNTRL, 0x0);
    phy_wr(r::PHY_RBUF_CTRL, 0x0);

    // 2. Для minor_ver == 0x2x — CMN_CTRL_4 = 0x04 (dsi_phy_hw_v4_0.c:377-379).
    if (phy_rd(r::PHY_REVISION_ID0) & 0xF0) == 0x20 {
        phy_wr(r::PHY_CTRL_4, 0x04);
    }

    // 3. Lane swap: default lane_map_v2 = {BIT(0),BIT(1),BIT(2),BIT(3)}.
    phy_wr(r::PHY_LANE_CFG0, r::LANE_CFG0_DEFAULT);
    phy_wr(r::PHY_LANE_CFG1, r::LANE_CFG1_DEFAULT);

    // 4. LDO / strength / rescode.
    let vreg = if less_than_1500 {
        r::VREG_CTRL_0_LE_1500
    } else {
        r::VREG_CTRL_0_GT_1500
    };
    let top = if less_than_1500 {
        r::RESCODE_TOP_LE_1500
    } else {
        r::RESCODE_TOP_GT_1500
    };
    let bot = if less_than_1500 {
        r::RESCODE_BOT_LE_1500
    } else {
        r::RESCODE_BOT_GT_1500
    };
    phy_wr(r::PHY_VREG_CTRL_0, vreg);
    phy_wr(r::PHY_VREG_CTRL_1, r::VREG_CTRL_1_VAL);
    phy_wr(r::PHY_CTRL_3, 0x00);
    phy_wr(r::PHY_GLBL_STR_SWI_CAL_SEL_CTRL, 0x00);
    phy_wr(r::PHY_GLBL_HSTX_STR_CTRL_0, r::GLBL_HSTX_STR_CTRL_0_VAL);
    phy_wr(r::PHY_GLBL_PEMPH_CTRL_0, 0x00);
    phy_wr(r::PHY_GLBL_RESCODE_OFFSET_TOP_CTRL, top);
    phy_wr(r::PHY_GLBL_RESCODE_OFFSET_BOT_CTRL, bot);
    phy_wr(r::PHY_GLBL_LPTX_STR_CTRL, r::GLBL_LPTX_STR_CTRL_VAL);

    // 5. Снять power-down со всех блоков, включить все lane, full-rate.
    phy_wr(r::PHY_CTRL_0, r::CTRL_0_POWER_UP_ALL);
    phy_wr(r::PHY_LANE_CTRL0, r::LANE_CTRL0_EN_ALL);
    phy_wr(r::PHY_CTRL_2, r::CTRL_2_FULL_RATE);
    // PLL source = internal (dsi_phy_hw_v4_0.c:404-410).
    phy_wr(r::PHY_CLK_CFG1, 0x0);

    // 6. Lane settings: LPRX только для lane 0, CFG0/1/2 и TX_DCTRL для всех.
    for lane in 0..DSI_PHY_LANES {
        let base = lane * r::LANE_STRIDE;
        lane_wr(base + r::LNX_LPRX_CTRL, 0);
        lane_wr(base + r::LNX_PIN_SWAP, 0);
    }
    lane_wr(r::LNX_LPRX_CTRL, r::LANE_LPRX_LANE0);

    for lane in 0..DSI_PHY_LANES {
        let base = lane * r::LANE_STRIDE;
        let cfg2 = if lane == DSI_PHY_LANES - 1 {
            r::LANE_CFG2_CLOCK
        } else {
            r::LANE_CFG2_DATA
        };
        lane_wr(base + r::LNX_CFG0, 0x00);
        lane_wr(base + r::LNX_CFG1, 0x00);
        lane_wr(base + r::LNX_CFG2, cfg2);
        lane_wr(base + r::LNX_TX_DCTRL, r::TX_DCTRL_V4_1[lane]);
    }

    // TODO(UNVERIFIED): PHY timing (TIMING_CTRL_0..13) вычисляется
    // dsi_phy_timing_calc.c из таймингов панели. Значения не входят в
    // проверенную карту регистров, поэтому пока не программируются.

    // 7. PLL: сброс через GLBL_DIGTOP_SPARE4, lock delay + perf optimize.
    // TODO(UNVERIFIED): полная программа делителей PLL (dsi_pll_5nm_commit).
    phy_wr(r::PHY_GLBL_DIGTOP_SPARE4, r::GLBL_DIGTOP_SPARE4_RESET);
    phy_wr(r::PHY_GLBL_DIGTOP_SPARE4, 0x0);
    pll_wr(r::PLL_LOCK_DELAY, r::PLL_LOCK_DELAY_VAL);
    pll_wr(r::PLL_PERF_OPTIMIZE, r::PLL_PERF_OPTIMIZE_VAL);
    udelay(5000);

    if pll_rd(r::PLL_COMMON_STATUS_ONE) & r::PLL_LOCK_BIT == 0 {
        crate::kprintln!("mdss: WARNING: DSI PHY PLL not locked!");
    } else {
        crate::kprintln!("mdss: DSI PHY PLL locked");
    }

    // 8. Диагностика статуса PHY (поля не описаны — UNVERIFIED).
    crate::kprintln!(
        "mdss: DSI PHY status={:#x} lane0={:#x} lane1={:#x}",
        phy_rd(r::PHY_STATUS),
        phy_rd(r::PHY_LANE_STATUS0),
        phy_rd(r::PHY_LANE_STATUS1)
    );
}

/// DSI Host регистры для отправки DCS команд.
///
/// Команды передаются через DMA: stock `dsi_host.c` пишет физический адрес
/// буфера в DSI_DMA_CMD_OFFSET (0x048), длину в DSI_DMA_CMD_LENGTH (0x04C)
/// и триггерит DSI_CMD_MODE_DMA_SW_TRIGGER (0x090). Формат буфера — из
/// `dsi_cmd_dma_add`: [hdr1, hdr2, hdr0, flags, payload...].
mod dsi_cmd_reg {
    pub const DSI_COMMAND_MODE_DMA_CTRL: usize = super::dsi_reg::DSI_COMMAND_MODE_DMA_CTRL;
    pub const DSI_COMMAND_MODE_MDP_CTRL: usize = super::dsi_reg::DSI_COMMAND_MODE_MDP_CTRL;
    pub const DSI_COMMAND_MODE_MDP_DCS_CMD_CTRL: usize =
        super::dsi_reg::DSI_COMMAND_MODE_MDP_DCS_CMD_CTRL;
    pub const DSI_DMA_CMD_OFFSET: usize = super::dsi_reg::DSI_DMA_CMD_OFFSET;
    pub const DSI_DMA_CMD_LENGTH: usize = super::dsi_reg::DSI_DMA_CMD_LENGTH;
    pub const DSI_CMD_MODE_DMA_SW_TRIGGER: usize = super::dsi_reg::DSI_CMD_MODE_DMA_SW_TRIGGER;
    pub const DSI_CMD_MODE_BTA_SW_TRIGGER: usize = super::dsi_reg::DSI_CMD_MODE_BTA_SW_TRIGGER;
    pub const DSI_INT_CTRL: usize = super::dsi_reg::DSI_INT_CTRL;
    pub const DSI_STATUS: usize = super::dsi_reg::DSI_STATUS;
    pub const DSI_ACK_ERR_STATUS: usize = super::dsi_reg::DSI_ACK_ERR_STATUS;
    pub const DSI_RDBK_DATA0: usize = super::dsi_reg::DSI_RDBK_DATA0;
    pub const DSI_RDBK_DATA1: usize = super::dsi_reg::DSI_RDBK_DATA1;
    pub const DSI_RDBK_DATA2: usize = super::dsi_reg::DSI_RDBK_DATA2;
    pub const DSI_RDBK_DATA3: usize = super::dsi_reg::DSI_RDBK_DATA3;
    pub const DSI_LANE_CTRL: usize = super::dsi_reg::DSI_LANE_CTRL;
    pub const DSI_ERR_INT_MASK0: usize = super::dsi_reg::DSI_ERR_INT_MASK0;
    pub const DSI_EOT_PACKET_CTRL: usize = super::dsi_reg::DSI_EOT_PACKET_CTRL;
    pub const DSI_TRIG_CTRL: usize = super::dsi_reg::DSI_TRIG_CTRL;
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

/// Ожидает, пока command mode будет свободен (DSI_STATUS[2]).
/// Таймаут — 200 мс, как в stock `dsi_ctrl_hw_cmn_wait_for_cmd_mode_mdp_idle`.
fn dcs_wait_idle() {
    for _ in 0..200_000 {
        if dsi_rd(dsi_reg::DSI_STATUS) & dsi_reg::DSI_STATUS_CMD_MODE_MDP_BUSY == 0 {
            return;
        }
        udelay(1);
    }
    crate::kprintln!("mdss: WARNING: DCS wait idle timeout");
}

/// Ждёт завершения DMA-передачи команды (DSI_INT_CTRL[0]).
fn dcs_wait_dma_done() {
    for _ in 0..100_000 {
        if dsi_rd(dsi_reg::DSI_INT_CTRL) & dsi_reg::DSI_INT_CMD_DMA_DONE != 0 {
            return;
        }
        udelay(1);
    }
    crate::kprintln!("mdss: WARNING: DCS DMA done timeout");
}

/// Отправляет DSI-пакет через TPG DMA FIFO (без внешней DMA-памяти).
///
/// Формат буфера — stock `dsi_ctrl_copy_and_pad_cmd`:
///   short (<= 2 байта): [b0, b1, DT, LAST]
///   long  (> 2 байта):  [WC_HI, WC_LO, DT, LAST|PAYLOAD, payload...]
/// Байты в MSM-порядке: заголовок переставляется как header[1],header[2],header[0].
/// Источник: dsi_ctrl.c:1098-1128, dsi_ctrl_hw_cmn.c:791-846 — VERIFIED.
fn dsi_cmd_tx(dt: u8, payload: &[u8]) {
    let mut buf = [0xFFu8; 64];
    let len = payload.len();
    if len > 60 {
        crate::kprintln!("mdss: DCS payload too long ({})", len);
        return;
    }

    let (h0, h1, h2, h3);
    if len <= 2 {
        h0 = dt;
        h1 = payload.first().copied().unwrap_or(0);
        h2 = payload.get(1).copied().unwrap_or(0);
        h3 = 1 << 7; // LAST
    } else {
        h0 = dt;
        h1 = (len >> 8) as u8;
        h2 = (len & 0xFF) as u8;
        h3 = (1 << 7) | (1 << 6); // LAST | PAYLOAD
    }

    buf[0] = h1;
    buf[1] = h2;
    buf[2] = h0;
    buf[3] = h3;
    for i in 0..len {
        buf[4 + i] = payload[i];
    }
    let size = (4 + len + 3) & !3;

    // Command engine должен быть включён.
    let ctrl = dsi_rd(dsi_reg::DSI_CTRL);
    dsi_wr(
        dsi_reg::DSI_CTRL,
        ctrl | dsi_reg::DSI_CTRL_DSI_EN | dsi_reg::DSI_CTRL_CMD_MODE_EN,
    );

    // Перезапуск TPG FIFO.
    dsi_wr(dsi_reg::DSI_TEST_PATTERN_GEN_CTRL, 0x0);
    dsi_wr(dsi_reg::DSI_TPG_DMA_FIFO_RESET, 0x1);
    udelay(1);
    dsi_wr(dsi_reg::DSI_TPG_DMA_FIFO_RESET, 0x0);
    // CMD_DMA_TPG_EN | TPG_DMA_FIFO_MODE | CMD_DMA_PATTERN_SEL=3.
    dsi_wr(
        dsi_reg::DSI_TEST_PATTERN_GEN_CTRL,
        (1 << 1) | (1 << 2) | (0x3 << 16),
    );

    let mut i = 0;
    while i < size {
        let w = (buf[i] as u32)
            | ((buf[i + 1] as u32) << 8)
            | ((buf[i + 2] as u32) << 16)
            | ((buf[i + 3] as u32) << 24);
        dsi_wr(dsi_reg::DSI_TEST_PATTERN_GEN_CMD_DMA_INIT_VAL, w);
        i += 4;
    }
    // Hardware требует лишний нулевой DWORD при нечётном числе DWORD'ов.
    if ((size / 4) & 1) != 0 {
        dsi_wr(dsi_reg::DSI_TEST_PATTERN_GEN_CMD_DMA_INIT_VAL, 0);
    }

    // Embedded mode, broadcast off, WC_SEL=0, packet type=0.
    dsi_wr(dsi_reg::DSI_COMMAND_MODE_DMA_CTRL, 1 << 28);
    let fifo = dsi_rd(dsi_reg::DSI_DMA_FIFO_CTRL);
    dsi_wr(dsi_reg::DSI_DMA_FIFO_CTRL, fifo | (1 << 20) | (1 << 16));
    dsi_wr(dsi_reg::DSI_DMA_CMD_LENGTH, size as u32);
    dsi_wr(dsi_reg::DSI_CMD_MODE_DMA_SW_TRIGGER, 0x1);
    dcs_wait_dma_done();
}

/// Отправляет DCS команду с параметрами через DSI Host.
fn dcs_send(cmd: u8, params: &[u8]) {
    if DSI_BASE.load(Ordering::Acquire) == 0 {
        return;
    }
    dcs_wait_idle();

    let mut packet = [0u8; 32];
    packet[0] = cmd;
    let param_len = params.len().min(31);
    packet[1..1 + param_len].copy_from_slice(&params[..param_len]);
    let total = 1 + param_len;

    let dt = if total == 1 {
        dsi_dt::DCS_SHORT_WRITE_0
    } else if total == 2 {
        dsi_dt::DCS_SHORT_WRITE_1
    } else {
        dsi_dt::DCS_LONG_WRITE
    };
    dsi_cmd_tx(dt, &packet[..total]);
}

/// Отправляет DCS команду без параметров (короткая команда).
fn dcs_send_simple(cmd: u8) {
    dcs_send(cmd, &[]);
}

/// Читает ID панели через DCS GET_DISPLAY_ID (0xDA).
///
/// Stock-последовательность: `dsi_set_max_return_size` (DT 0x37, 2 байта размера),
/// затем DCS read (DT 0x06, параметр 0xDA). Ответ читается из readback-регистров
/// DSI_RDBK_DATA0..3; количество байт — DSI_RDBK_DATA_CTRL[31:16]
/// (dsi_ctrl_hw_cmn.c:899-935) — VERIFIED.
pub fn dcs_read_display_id() -> Option<u32> {
    if DSI_BASE.load(Ordering::Acquire) == 0 {
        crate::kprintln!("mdss: DSI not mapped, cannot read panel ID");
        return None;
    }

    crate::kprintln!("mdss: Reading panel ID via DCS 0xDA...");

    // 1. MAX_RETURN_PACKET_SIZE = 3 (little-endian 16-bit).
    dsi_cmd_tx(dsi_dt::SET_MAX_RETURN_PKT_SIZE, &[0x03, 0x00]);

    // 2. Сброс readback-регистров.
    dsi_wr(dsi_reg::DSI_RDBK_DATA_CTRL, 0x1);
    dsi_wr(dsi_reg::DSI_RDBK_DATA_CTRL, 0x0);

    // 3. DCS read GET_DISPLAY_ID.
    dcs_wait_idle();
    dsi_cmd_tx(dsi_dt::DCS_READ, &[dcs_cmd::GET_DISPLAY_ID]);

    // 4. Ждём данные в readback (до 100 мс).
    let mut read_cnt = 0u32;
    for _ in 0..10_000 {
        read_cnt = dsi_rd(dsi_reg::DSI_RDBK_DATA_CTRL) >> 16;
        if read_cnt != 0 {
            break;
        }
        udelay(10);
    }
    if read_cnt == 0 {
        crate::kprintln!("mdss: panel ID read timeout (no readback data)");
        return None;
    }

    // 5. cnt = ceil(rx_byte/4), не больше 4; читаем от старшего DWORD к младшему.
    let mut cnt = (3 + 3) >> 2;
    if cnt > 4 {
        cnt = 4;
    }
    let mut data = [0u32; 4];
    let mut off = dsi_reg::DSI_RDBK_DATA0 + ((cnt - 1) * 4);
    for i in 0..cnt {
        data[i] = u32::from_be(dsi_rd(off));
        off -= 4;
    }

    // Для 3 байт cnt=1: RDBK_DATA0 = [b0 b1 b2 b3] big-endian.
    let id = data[0] >> 8;
    crate::kprintln!(
        "mdss: panel ID read: manufacturer=0x{:02X}, module=0x{:02X}, version=0x{:02X} => {:#010x}",
        (id >> 16) & 0xFF,
        (id >> 8) & 0xFF,
        id & 0xFF,
        id
    );
    Some(id)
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

/// Initialize splash framebuffer using ABL's cont_splash region.
/// This MUST be called early in kernel_main (before MMU is fully set up)
/// to allow early boot logging to the screen.
/// 
/// ABL has already:
/// - Initialized Samsung E4 AMOLED panel (1080x2400, XRGB8888)
/// - Configured DPU to scan cont_splash_region at 0x8520_0000
/// - Set up DSI Host, PHY, PLL, and panel power rails
/// 
/// This function:
/// 1. Maps the cont_splash region (identity mapping for early access)
/// 2. After MMU init, maps it as Device memory
/// 3. Sets FB_BASE/FB_SIZE/FB_READY
/// 4. Clears screen with dark background and draws startup indicator bar
/// 5. Resets text cursor to (0,0)
pub fn init_splash_fb() -> Result<(), DriverError> {
    if FB_READY.load(Ordering::Acquire) {
        return Ok(());
    }
    
    crate::kprintln!("fb: initializing splash framebuffer from ABL cont_splash...");
    
    // 1. Set framebuffer parameters (MMU not initialized yet - physical addressing works)
    let fb_base = CONT_SPLASH_BASE;
    let fb_size = (SPLASH_FB_STRIDE * SPLASH_FB_HEIGHT) as usize; // 4320 * 2400 = 10,368,000 bytes
    
    FB_BASE.store(fb_base, Ordering::Release);
    FB_SIZE.store(fb_size, Ordering::Release);
    
    // 2. Clear screen with dark background using 32-bit writes (not byte-wise!)
    // SPLASH_BG_COLOR = 0xFF000814, write_bytes would replicate byte 0x14 -> 0x14141414
    let fb_u32 = fb_base as *mut u32;
    let fb_u32_len = fb_size / 4;
    unsafe {
        for i in 0..fb_u32_len {
            fb_u32.add(i).write_volatile(SPLASH_BG_COLOR);
        }
    }
    
    // 4. Draw startup indicator bar at top (2 char rows = 64 pixels high)
    let bar_height = 2 * SPLASH_CHAR_H; // 64 pixels
    let bar_pixels = (SPLASH_FB_STRIDE * bar_height) as usize / 4; // in u32s
    let bar_start = fb_base as *mut u32;
    unsafe {
        for i in 0..bar_pixels {
            bar_start.add(i).write_volatile(SPLASH_BAR_COLOR);
        }
    }
    
    // 5. Reset text cursor (starts below the indicator bar)
    SPLASH_CURSOR_X.store(0, Ordering::SeqCst);
    SPLASH_CURSOR_Y.store(2, Ordering::SeqCst); // Start at row 2 (after bar)
    
    FB_READY.store(true, Ordering::Release);
    crate::kprintln!("fb: splash framebuffer ready at {:#x} ({}x{} @ {}bpp, stride={})", 
                     fb_base, SPLASH_FB_WIDTH, SPLASH_FB_HEIGHT, 32, SPLASH_FB_STRIDE);
    
    // Push initial frame to panel GRAM
    splash_flush();
    
    Ok(())
}

/// Map splash framebuffer as Device memory after MMU initialization.
/// Must be called after mmu::enable_kernel_mmu().
/// Also maps MDSS and DSI register ranges so splash_flush() works after MMU enable.
pub fn map_splash_fb_device() {
    // cont_splash framebuffer
    let fb_base = CONT_SPLASH_BASE;
    let fb_size = (SPLASH_FB_STRIDE * SPLASH_FB_HEIGHT) as usize;
    crate::mmu::map_device_identity(fb_base, fb_base + fb_size);
    
    // MDSS/DPU registers (for splash_flush)
    crate::mmu::map_device_identity(MDSS_BASE_DEFAULT, MDSS_BASE_DEFAULT + MDSS_SIZE);
    
    // DSI registers (for Command Mode trigger)
    crate::mmu::map_device_identity(DSI_BASE_DEFAULT, DSI_BASE_DEFAULT + DSI_SIZE);
    
    crate::kprintln!("fb: splash framebuffer + MDSS/DSI registers mapped as Device memory");
}

/// Force push current framebuffer to panel GRAM (Command Mode flush).
/// Does NOT reset DPU/PHY/PLL - just triggers a frame transfer using
/// the ABL-configured DPU pipeline (SSPP_DMA0 -> LM_0 -> INTF_1 -> DSI0).
pub fn splash_flush() {
    if !FB_READY.load(Ordering::Acquire) { return; }
    
    // MDSS base is already mapped
    let mdss_base = MDSS_BASE_DEFAULT;
    let dsi_base = DSI_BASE_DEFAULT;
    
    // CTL_0 flush: INTF_FLUSH first, then CTL_FLUSH
    // INTF_FLUSH: bit 30 = INTF_1 (DSI0)
    unsafe {
        // INTF_FLUSH (CTL_0 + 0x110)
        core::ptr::write_volatile(
            (mdss_base + DPU_OFFSET + dpu_blk::CTL_0 + dpu_ctl::INTF_FLUSH) as *mut u32,
            dpu_ctl::FLUSH_INTF_1
        );
        
        // CTL_FLUSH (CTL_0 + 0x018)
        // FLUSH_SSPP_DMA0 | FLUSH_LM0 | FLUSH_CTL | FLUSH_INTF_1
        // Also include FLUSH_SSPP_VIG0 in case ABL used VIG0
        core::ptr::write_volatile(
            (mdss_base + DPU_OFFSET + dpu_blk::CTL_0 + dpu_ctl::FLUSH) as *mut u32,
            dpu_ctl::FLUSH_SSPP_DMA0 | dpu_ctl::FLUSH_LM0 | dpu_ctl::FLUSH_CTL | dpu_ctl::FLUSH_INTF_1 | dpu_ctl::FLUSH_SSPP_VIG0
        );
    }
    
    // Trigger Command Mode transfer via DSI
    // DSI_CMD_MODE_MDP_SW_TRIGGER = 0x094 (from dsi_ctrl_reg.h)
    unsafe {
        core::ptr::write_volatile(
            (dsi_base + dsi_reg::DSI_CMD_MODE_MDP_SW_TRIGGER) as *mut u32,
            1
        );
    }
}

/// Call after each newline to update the panel
pub fn fb_write_byte(b: u8) {
    if !FB_READY.load(Ordering::Acquire) { return; }
    
    match b {
        b'\n' => {
            // Newline: move to next line, column 0
            SPLASH_CURSOR_X.store(0, Ordering::SeqCst);
            let cy = SPLASH_CURSOR_Y.fetch_add(1, Ordering::SeqCst) + 1;
            SPLASH_CURSOR_Y.store(cy, Ordering::SeqCst);
            // Flush to panel on newline
            splash_flush();
        }
        b'\r' => {
            // Carriage return: column 0
            SPLASH_CURSOR_X.store(0, Ordering::SeqCst);
        }
        b'\t' => {
            // Tab: advance to next tab stop
            let cx = SPLASH_CURSOR_X.load(Ordering::SeqCst);
            let new_cx = ((cx / SPLASH_TAB_SIZE) + 1) * SPLASH_TAB_SIZE;
            SPLASH_CURSOR_X.store(new_cx.min(SPLASH_COLS), Ordering::SeqCst);
        }
        b'\x08' => {
            // Backspace: move cursor back one position
            let cx = SPLASH_CURSOR_X.load(Ordering::SeqCst);
            if cx > 0 {
                SPLASH_CURSOR_X.store(cx - 1, Ordering::SeqCst);
                // Erase the character
                splash_draw_char(b' ');
                SPLASH_CURSOR_X.store(cx - 1, Ordering::SeqCst);
            }
        }
        0x20..=0x7E => {
            // Printable ASCII: draw character
            splash_draw_char(b);
        }
        _ => {
            // Ignore other control characters
        }
    }
}

/// Draw a single character (2x scaled) at the current cursor position.
/// Uses font8x16 scaled 2x -> 16x32 pixels.
fn splash_draw_char(ch: u8) {
    if !FB_READY.load(Ordering::Acquire) { return; }
    if ch < crate::font8x16::FONT_FIRST || ch > crate::font8x16::FONT_LAST { return; }
    
    let fb_base = FB_BASE.load(Ordering::Acquire);
    if fb_base == 0 { return; }
    
    let cx = SPLASH_CURSOR_X.load(Ordering::SeqCst);
    let cy = SPLASH_CURSOR_Y.load(Ordering::SeqCst);
    
    // Check if we need to scroll
    if cy >= SPLASH_ROWS {
        splash_scroll_up(1);
        let cy = SPLASH_CURSOR_Y.load(Ordering::SeqCst);
        if cx >= SPLASH_COLS {
            SPLASH_CURSOR_X.store(0, Ordering::SeqCst);
        }
    }
    
    let char_idx = (ch - crate::font8x16::FONT_FIRST) as usize;
    let glyph = crate::font8x16::FONT[char_idx];
    
    let px = cx * SPLASH_CHAR_W;
    let py = cy * SPLASH_CHAR_H;
    
    // Draw 2x scaled: each source pixel becomes 2x2 destination pixels
    for src_y in 0..crate::font8x16::FONT_H {
        let row = glyph[src_y];
        for src_x in 0..crate::font8x16::FONT_W {
            let bit = (row >> (7 - src_x)) & 1;
            if bit == 1 {
                // Draw 2x2 block - cast to u32 for arithmetic
                let dst_x = px + (src_x as u32) * 2;
                let dst_y = py + (src_y as u32) * 2;
                
                // Top-left
                fb_put_pixel(dst_x, dst_y, SPLASH_FG_COLOR);
                // Top-right
                fb_put_pixel(dst_x + 1, dst_y, SPLASH_FG_COLOR);
                // Bottom-left
                fb_put_pixel(dst_x, dst_y + 1, SPLASH_FG_COLOR);
                // Bottom-right
                fb_put_pixel(dst_x + 1, dst_y + 1, SPLASH_FG_COLOR);
            }
        }
    }
    
    // Advance cursor
    let new_cx = SPLASH_CURSOR_X.fetch_add(1, Ordering::SeqCst) + 1;
    SPLASH_CURSOR_X.store(new_cx, Ordering::SeqCst);
    
    // Line wrap: if cursor past right edge, move to next line
    if new_cx >= SPLASH_COLS {
        SPLASH_CURSOR_X.store(0, Ordering::SeqCst);
        let cy = SPLASH_CURSOR_Y.fetch_add(1, Ordering::SeqCst) + 1;
        SPLASH_CURSOR_Y.store(cy, Ordering::SeqCst);
    }
}

/// Scroll screen up by n lines (character rows)
fn splash_scroll_up(lines: u32) {
    if !FB_READY.load(Ordering::Acquire) { return; }
    let fb_base = FB_BASE.load(Ordering::Acquire);
    if fb_base == 0 { return; }
    
    let lines = lines.min(SPLASH_ROWS);
    if lines == 0 { return; }
    
    let pixel_lines = lines * SPLASH_CHAR_H;
    let stride_bytes = SPLASH_FB_STRIDE; // already in bytes (4320 = 1080 * 4)
    let src_offset = (pixel_lines * stride_bytes) as usize;
    let dst_offset = 0usize;
    let copy_bytes = ((SPLASH_FB_HEIGHT - pixel_lines) * stride_bytes) as usize;
    
    unsafe {
        core::ptr::copy(
            (fb_base + src_offset) as *const u8,
            (fb_base + dst_offset) as *mut u8,
            copy_bytes
        );
    }
    
    // Clear the bottom lines using 32-bit writes
    let clear_offset = ((SPLASH_FB_HEIGHT - pixel_lines) * stride_bytes) as usize;
    let clear_start = fb_base + clear_offset;
    let clear_u32 = clear_start as *mut u32;
    let clear_u32_len = (pixel_lines * stride_bytes / 4) as usize;
    unsafe {
        for i in 0..clear_u32_len {
            clear_u32.add(i).write_volatile(SPLASH_BG_COLOR);
        }
    }
    
    // Update cursor Y
    let cy = SPLASH_CURSOR_Y.load(Ordering::SeqCst);
    if cy >= lines {
        SPLASH_CURSOR_Y.store(cy - lines, Ordering::SeqCst);
    } else {
        SPLASH_CURSOR_Y.store(0, Ordering::SeqCst);
    }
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
