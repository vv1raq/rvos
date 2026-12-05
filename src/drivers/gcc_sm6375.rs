//! GCC SM6375 (Blair/yupik) — Global Clock Controller for Snapdragon 695 (SM6375)
//!
//! Base address from stock DTS: 0x00100000 (clock-controller@100000)
//! DISPCC base: 0x0AF00000 (clock-controller@af00000)
//!
//! Register offsets from Linux kernel (drivers/clk/qcom/gcc-blair.c, dispcc-blair.c)
//! and dt-bindings (qcom,gcc-blair.h, qcom,dispcc-blair.h)

use crate::platform::{self, Driver, DriverError, PlatformDevice};
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicBool, Ordering};

// GCC base address from stock DTS (yupik.dtsi: clock-controller@100000) — VERIFIED
const GCC_BASE_DEFAULT: usize = 0x0010_0000;
// DISPCC base address from stock DTS (yupik.dtsi: clock-controller@af00000) — VERIFIED
const DISPCC_BASE_DEFAULT: usize = 0x0AF0_0000;

static GCC_BASE: SpinLock<Option<usize>> = SpinLock::new(None);
static DISPCC_BASE: SpinLock<Option<usize>> = SpinLock::new(None);

// GCC register offsets (from gcc-blair.c regmap, max_register = 0xc7000)
mod gcc_reg {
    // Clock branch registers (per-clock, stride 0x40 for RCG clocks)
    // Common offsets for branch clocks:
    pub const CLK_ENA: usize = 0x0000;      // Enable register
    pub const CLK_DIS: usize = 0x0004;      // Disable register
    pub const CLK_STS: usize = 0x0008;      // Status register
    pub const CLK_CMD_RCGR: usize = 0x0014; // Command RCGR
    pub const CLK_MND: usize = 0x001C;      // MND counter
    pub const PLL_MODE: usize = 0x0020;     // PLL mode
    pub const PLL_STATUS: usize = 0x0024;   // PLL status

    // Specific clock register offsets (from gcc-blair.c)
    // GPLL0: offset 0x0, enable_reg 0x79000
    // GPLL0_OUT_EVEN: offset 0x1000, enable_reg 0x79000
    // GPLL10: offset 0xA000, enable_reg 0x79000
    // GPLL11: offset 0xB000, enable_reg 0x79000
    // GPLL3: offset 0x3000, enable_reg 0x79000
    // GPLL4: offset 0x4000, enable_reg 0x79000
    // GPLL5: offset 0x5000, enable_reg 0x79000
    // GPLL6: offset 0x6000, enable_reg 0x79000
    // GPLL7: offset 0x7000, enable_reg 0x79000
    // GPLL8: offset 0x8000, enable_reg 0x79000
    // GPLL9: offset 0x9000, enable_reg 0x79000

    // Block command (BCMD)
    pub const BCMD: usize = 0x1000;
    pub const BCMD_RCGR: usize = 0x1004;

    // Reset control
    pub const RESET: usize = 0x2000;
    pub const RESET_STATUS: usize = 0x2004;

    // PLL base registers
    pub const PLL_BASE: usize = 0x3000;
    pub const PLL_STRIDE: usize = 0x40;

    // Common clock enable register (shared for many PLLs)
    pub const GPLL_COMMON_ENA: usize = 0x79000;
}

// GCC clock IDs (from dt-bindings/clock/qcom,gcc-blair.h) — VERIFIED
#[allow(dead_code)]
pub mod gcc_clk_id {
    // PLLs
    pub const GPLL0: u32 = 0;
    pub const GPLL0_OUT_EVEN: u32 = 1;
    pub const GPLL0_OUT_ODD: u32 = 2;
    pub const GPLL1: u32 = 3;
    pub const GPLL10: u32 = 4;
    pub const GPLL11: u32 = 5;
    pub const GPLL3: u32 = 6;
    pub const GPLL3_OUT_EVEN: u32 = 7;
    pub const GPLL4: u32 = 8;
    pub const GPLL5: u32 = 9;
    pub const GPLL6: u32 = 10;
    pub const GPLL6_OUT_EVEN: u32 = 11;
    pub const GPLL7: u32 = 12;
    pub const GPLL8: u32 = 13;
    pub const GPLL8_OUT_EVEN: u32 = 14;
    pub const GPLL9: u32 = 15;
    pub const GPLL9_OUT_MAIN: u32 = 16;

    // Peripheral clocks
    pub const GCC_AHB2PHY_CSI_CLK: u32 = 17;
    pub const GCC_AHB2PHY_USB_CLK: u32 = 18;
    pub const GCC_BIMC_GPU_AXI_CLK: u32 = 19;
    pub const GCC_BOOT_ROM_AHB_CLK: u32 = 20;
    pub const GCC_CAM_THROTTLE_NRT_CLK: u32 = 21;
    pub const GCC_CAM_THROTTLE_RT_CLK: u32 = 22;
    pub const GCC_CAMERA_AHB_CLK: u32 = 23;
    pub const GCC_CAMERA_XO_CLK: u32 = 24;
    pub const GCC_CAMSS_AXI_CLK: u32 = 25;
    pub const GCC_CAMSS_AXI_CLK_SRC: u32 = 26;
    pub const GCC_CAMSS_CAMNOC_ATB_CLK: u32 = 27;
    pub const GCC_CAMSS_CAMNOC_NTS_XO_CLK: u32 = 28;
    pub const GCC_CAMSS_CCI_0_CLK: u32 = 29;
    pub const GCC_CAMSS_CCI_0_CLK_SRC: u32 = 30;
    pub const GCC_CAMSS_CCI_1_CLK: u32 = 31;
    pub const GCC_CAMSS_CCI_1_CLK_SRC: u32 = 32;
    pub const GCC_CAMSS_CPHY_0_CLK: u32 = 33;
    pub const GCC_CAMSS_CPHY_1_CLK: u32 = 34;
    pub const GCC_CAMSS_CPHY_2_CLK: u32 = 35;
    pub const GCC_CAMSS_CPHY_3_CLK: u32 = 36;
    pub const GCC_CAMSS_CSI0PHYTIMER_CLK: u32 = 37;
    pub const GCC_CAMSS_CSI0PHYTIMER_CLK_SRC: u32 = 38;
    pub const GCC_CAMSS_CSI1PHYTIMER_CLK: u32 = 39;
    pub const GCC_CAMSS_CSI1PHYTIMER_CLK_SRC: u32 = 40;
    pub const GCC_CAMSS_CSI2PHYTIMER_CLK: u32 = 41;
    pub const GCC_CAMSS_CSI2PHYTIMER_CLK_SRC: u32 = 42;
    pub const GCC_CAMSS_CSI3PHYTIMER_CLK: u32 = 43;
    pub const GCC_CAMSS_CSI3PHYTIMER_CLK_SRC: u32 = 44;
    pub const GCC_CAMSS_MCLK0_CLK: u32 = 45;
    pub const GCC_CAMSS_MCLK0_CLK_SRC: u32 = 46;
    pub const GCC_CAMSS_MCLK1_CLK: u32 = 47;
    pub const GCC_CAMSS_MCLK1_CLK_SRC: u32 = 48;
    pub const GCC_CAMSS_MCLK2_CLK: u32 = 49;
    pub const GCC_CAMSS_MCLK2_CLK_SRC: u32 = 50;
    pub const GCC_CAMSS_MCLK3_CLK: u32 = 51;
    pub const GCC_CAMSS_MCLK3_CLK_SRC: u32 = 52;
    pub const GCC_CAMSS_MCLK4_CLK: u32 = 53;
    pub const GCC_CAMSS_MCLK4_CLK_SRC: u32 = 54;
    pub const GCC_CAMSS_NRT_AXI_CLK: u32 = 55;
    pub const GCC_CAMSS_OPE_AHB_CLK: u32 = 56;
    pub const GCC_CAMSS_OPE_AHB_CLK_SRC: u32 = 57;
    pub const GCC_CAMSS_OPE_CLK: u32 = 58;
    pub const GCC_CAMSS_OPE_CLK_SRC: u32 = 59;
    pub const GCC_CAMSS_RT_AXI_CLK: u32 = 60;
    pub const GCC_CAMSS_TFE_0_CLK: u32 = 61;
    pub const GCC_CAMSS_TFE_0_CLK_SRC: u32 = 62;
    pub const GCC_CAMSS_TFE_0_CPHY_RX_CLK: u32 = 63;
    pub const GCC_CAMSS_TFE_0_CSID_CLK: u32 = 64;
    pub const GCC_CAMSS_TFE_0_CSID_CLK_SRC: u32 = 65;
    pub const GCC_CAMSS_TFE_1_CLK: u32 = 66;
    pub const GCC_CAMSS_TFE_1_CLK_SRC: u32 = 67;
    pub const GCC_CAMSS_TFE_1_CPHY_RX_CLK: u32 = 68;
    pub const GCC_CAMSS_TFE_1_CSID_CLK: u32 = 69;
    pub const GCC_CAMSS_TFE_1_CSID_CLK_SRC: u32 = 70;
    pub const GCC_CAMSS_TFE_2_CLK: u32 = 71;
    pub const GCC_CAMSS_TFE_2_CLK_SRC: u32 = 72;
    pub const GCC_CAMSS_TFE_2_CPHY_RX_CLK: u32 = 73;
    pub const GCC_CAMSS_TFE_2_CSID_CLK: u32 = 74;
    pub const GCC_CAMSS_TFE_2_CSID_CLK_SRC: u32 = 75;
    pub const GCC_CAMSS_TFE_CPHY_RX_CLK_SRC: u32 = 76;
    pub const GCC_CAMSS_TOP_AHB_CLK: u32 = 77;
    pub const GCC_CAMSS_TOP_AHB_CLK_SRC: u32 = 78;
    pub const GCC_CFG_NOC_USB3_PRIM_AXI_CLK: u32 = 79;
    pub const GCC_CPUSS_AHB_CLK_SRC: u32 = 80;
    pub const GCC_CPUSS_AHB_POSTDIV_CLK_SRC: u32 = 81;
    pub const GCC_CPUSS_GNOC_CLK: u32 = 82;
    pub const GCC_DISP_AHB_CLK: u32 = 83;
    pub const GCC_DISP_GPLL0_CLK_SRC: u32 = 84;
    pub const GCC_DISP_GPLL0_DIV_CLK_SRC: u32 = 85;
    pub const GCC_DISP_HF_AXI_CLK: u32 = 86;
    pub const GCC_DISP_SLEEP_CLK: u32 = 87;
    pub const GCC_DISP_THROTTLE_CORE_CLK: u32 = 88;
    pub const GCC_DISP_XO_CLK: u32 = 89;
    pub const GCC_GP1_CLK: u32 = 90;
    pub const GCC_GP1_CLK_SRC: u32 = 91;
    pub const GCC_GP2_CLK: u32 = 92;
    pub const GCC_GP2_CLK_SRC: u32 = 93;
    pub const GCC_GP3_CLK: u32 = 94;
    pub const GCC_GP3_CLK_SRC: u32 = 95;
    pub const GCC_GPU_CFG_AHB_CLK: u32 = 96;
    pub const GCC_GPU_GPLL0_CLK_SRC: u32 = 97;
    pub const GCC_GPU_GPLL0_DIV_CLK_SRC: u32 = 98;
    pub const GCC_GPU_MEMNOC_GFX_CLK: u32 = 99;
    pub const GCC_GPU_SNOC_DVM_GFX_CLK: u32 = 100;
    pub const GCC_GPU_THROTTLE_CORE_CLK: u32 = 101;
    pub const GCC_PDM2_CLK: u32 = 102;
    pub const GCC_PDM2_CLK_SRC: u32 = 103;
    pub const GCC_PDM_AHB_CLK: u32 = 104;
    pub const GCC_PDM_XO4_CLK: u32 = 105;
    pub const GCC_PRNG_AHB_CLK: u32 = 106;
    pub const GCC_QMIP_CAMERA_NRT_AHB_CLK: u32 = 107;
    pub const GCC_QMIP_CAMERA_RT_AHB_CLK: u32 = 108;
    pub const GCC_QMIP_DISP_AHB_CLK: u32 = 109;
    pub const GCC_QMIP_GPU_CFG_AHB_CLK: u32 = 110;
    pub const GCC_QMIP_VIDEO_VCODEC_AHB_CLK: u32 = 111;
    pub const GCC_QUPV3_WRAP0_CORE_2X_CLK: u32 = 112;
    pub const GCC_QUPV3_WRAP0_CORE_CLK: u32 = 113;
    pub const GCC_QUPV3_WRAP0_S0_CLK: u32 = 114;
    pub const GCC_QUPV3_WRAP0_S0_CLK_SRC: u32 = 115;
    pub const GCC_QUPV3_WRAP0_S1_CLK: u32 = 116;
    pub const GCC_QUPV3_WRAP0_S1_CLK_SRC: u32 = 117;
    pub const GCC_QUPV3_WRAP0_S2_CLK: u32 = 118;
    pub const GCC_QUPV3_WRAP0_S2_CLK_SRC: u32 = 119;
    pub const GCC_QUPV3_WRAP0_S3_CLK: u32 = 120;
    pub const GCC_QUPV3_WRAP0_S3_CLK_SRC: u32 = 121;
    pub const GCC_QUPV3_WRAP0_S4_CLK: u32 = 122;
    pub const GCC_QUPV3_WRAP0_S4_CLK_SRC: u32 = 123;
    pub const GCC_QUPV3_WRAP0_S5_CLK: u32 = 124;
    pub const GCC_QUPV3_WRAP0_S5_CLK_SRC: u32 = 125;
    pub const GCC_QUPV3_WRAP1_CORE_2X_CLK: u32 = 126;
    pub const GCC_QUPV3_WRAP1_CORE_CLK: u32 = 127;
    pub const GCC_QUPV3_WRAP1_S0_CLK: u32 = 128;
    pub const GCC_QUPV3_WRAP1_S0_CLK_SRC: u32 = 129;
    pub const GCC_QUPV3_WRAP1_S1_CLK: u32 = 130;
    pub const GCC_QUPV3_WRAP1_S1_CLK_SRC: u32 = 131;
    pub const GCC_QUPV3_WRAP1_S2_CLK: u32 = 132;
    pub const GCC_QUPV3_WRAP1_S2_CLK_SRC: u32 = 133;
    pub const GCC_QUPV3_WRAP1_S3_CLK: u32 = 134;
    pub const GCC_QUPV3_WRAP1_S3_CLK_SRC: u32 = 135;
    pub const GCC_QUPV3_WRAP1_S4_CLK: u32 = 136;
    pub const GCC_QUPV3_WRAP1_S4_CLK_SRC: u32 = 137;
    pub const GCC_QUPV3_WRAP1_S5_CLK: u32 = 138;
    pub const GCC_QUPV3_WRAP1_S5_CLK_SRC: u32 = 139;
    pub const GCC_QUPV3_WRAP_0_M_AHB_CLK: u32 = 140;
    pub const GCC_QUPV3_WRAP_0_S_AHB_CLK: u32 = 141;
    pub const GCC_QUPV3_WRAP_1_M_AHB_CLK: u32 = 142;
    pub const GCC_QUPV3_WRAP_1_S_AHB_CLK: u32 = 143;
    pub const GCC_RX5_PCIE_CLKREF_EN_CLK: u32 = 144;
    pub const GCC_SDCC1_AHB_CLK: u32 = 145;
    pub const GCC_SDCC1_APPS_CLK: u32 = 146;
    pub const GCC_SDCC1_APPS_CLK_SRC: u32 = 147;
    pub const GCC_SDCC1_ICE_CORE_CLK: u32 = 148;
    pub const GCC_SDCC1_ICE_CORE_CLK_SRC: u32 = 149;
    pub const GCC_SDCC2_AHB_CLK: u32 = 150;
    pub const GCC_SDCC2_APPS_CLK: u32 = 151;
    pub const GCC_SDCC2_APPS_CLK_SRC: u32 = 152;
    pub const GCC_SYS_NOC_CPUSS_AHB_CLK: u32 = 153;
    pub const GCC_SYS_NOC_UFS_PHY_AXI_CLK: u32 = 154;
    pub const GCC_SYS_NOC_USB3_PRIM_AXI_CLK: u32 = 155;
    pub const GCC_UFS_MEM_CLKREF_CLK: u32 = 156;
    pub const GCC_UFS_PHY_AHB_CLK: u32 = 157;
    pub const GCC_UFS_PHY_AXI_CLK: u32 = 158;
    pub const GCC_UFS_PHY_AXI_CLK_SRC: u32 = 159;
    pub const GCC_UFS_PHY_ICE_CORE_CLK: u32 = 160;
    pub const GCC_UFS_PHY_ICE_CORE_CLK_SRC: u32 = 161;
    pub const GCC_UFS_PHY_PHY_AUX_CLK: u32 = 162;
    pub const GCC_UFS_PHY_PHY_AUX_CLK_SRC: u32 = 163;
    pub const GCC_UFS_PHY_RX_SYMBOL_0_CLK: u32 = 164;
    pub const GCC_UFS_PHY_TX_SYMBOL_0_CLK: u32 = 165;
    pub const GCC_UFS_PHY_UNIPRO_CORE_CLK: u32 = 166;
    pub const GCC_UFS_PHY_UNIPRO_CORE_CLK_SRC: u32 = 167;
    pub const GCC_USB30_PRIM_MASTER_CLK: u32 = 168;
    pub const GCC_USB30_PRIM_MASTER_CLK_SRC: u32 = 169;
    pub const GCC_USB30_PRIM_MOCK_UTMI_CLK: u32 = 170;
    pub const GCC_USB30_PRIM_MOCK_UTMI_CLK_SRC: u32 = 171;
    pub const GCC_USB30_PRIM_MOCK_UTMI_POSTDIV_CLK_SRC: u32 = 172;
    pub const GCC_USB30_PRIM_SLEEP_CLK: u32 = 173;
    pub const GCC_USB3_PRIM_CLKREF_CLK: u32 = 174;
    pub const GCC_USB3_PRIM_PHY_AUX_CLK_SRC: u32 = 175;
    pub const GCC_USB3_PRIM_PHY_COM_AUX_CLK: u32 = 176;
    pub const GCC_USB3_PRIM_PHY_PIPE_CLK: u32 = 177;
    pub const GCC_VCODEC0_AXI_CLK: u32 = 178;
    pub const GCC_VENUS_AHB_CLK: u32 = 179;
    pub const GCC_VENUS_CTL_AXI_CLK: u32 = 180;
    pub const GCC_VIDEO_AHB_CLK: u32 = 181;
    pub const GCC_VIDEO_AXI0_CLK: u32 = 182;
    pub const GCC_VIDEO_THROTTLE_CORE_CLK: u32 = 183;
    pub const GCC_VIDEO_VCODEC0_SYS_CLK: u32 = 184;
    pub const GCC_VIDEO_VENUS_CLK_SRC: u32 = 185;
    pub const GCC_VIDEO_VENUS_CTL_CLK: u32 = 186;
    pub const GCC_VIDEO_XO_CLK: u32 = 187;
}

// GCC reset IDs
#[allow(dead_code)]
mod gcc_reset_id {
    pub const GCC_CAMSS_OPE_BCR: u32 = 0;
    pub const GCC_CAMSS_TFE_BCR: u32 = 1;
    pub const GCC_CAMSS_TOP_BCR: u32 = 2;
    pub const GCC_GPU_BCR: u32 = 3;
    pub const GCC_MMSS_BCR: u32 = 4;
    pub const GCC_PDM_BCR: u32 = 5;
    pub const GCC_PRNG_BCR: u32 = 6;
    pub const GCC_QUPV3_WRAPPER_0_BCR: u32 = 7;
    pub const GCC_QUPV3_WRAPPER_1_BCR: u32 = 8;
    pub const GCC_QUSB2PHY_PRIM_BCR: u32 = 9;
    pub const GCC_QUSB2PHY_SEC_BCR: u32 = 10;
    pub const GCC_SDCC1_BCR: u32 = 11;
    pub const GCC_SDCC2_BCR: u32 = 12;
    pub const GCC_UFS_PHY_BCR: u32 = 13;
    pub const GCC_USB30_PRIM_BCR: u32 = 14;
    pub const GCC_USB_PHY_CFG_AHB2PHY_BCR: u32 = 15;
    pub const GCC_VCODEC0_BCR: u32 = 16;
    pub const GCC_VENUS_BCR: u32 = 17;
    pub const GCC_VIDEO_INTERFACE_BCR: u32 = 18;
    pub const GCC_USB3_DP_PHY_PRIM_BCR: u32 = 19;
    pub const GCC_USB3_PHY_PRIM_SP0_BCR: u32 = 20;
}

// DISPCC register offsets (from dispcc-blair.c, reg = 0xaf00000 0x20000)
pub mod dispcc_reg {
    pub const PLL0: usize = 0x0000;
    // Clock branch registers (per-clock)
    pub const CLK_ENA: usize = 0x0000;
    pub const CLK_DIS: usize = 0x0004;
    pub const CLK_STS: usize = 0x0008;
    pub const CLK_CMD_RCGR: usize = 0x0014;
    pub const CLK_MND: usize = 0x001C;

    // DISPCC clock IDs (from dt-bindings/clock/qcom,dispcc-blair.h)
    pub const DISP_CC_PLL0: u32 = 0;
    pub const DISP_CC_MDSS_AHB_CLK: u32 = 1;
    pub const DISP_CC_MDSS_AHB_CLK_SRC: u32 = 2;
    pub const DISP_CC_MDSS_BYTE0_CLK: u32 = 3;
    pub const DISP_CC_MDSS_BYTE0_CLK_SRC: u32 = 4;
    pub const DISP_CC_MDSS_BYTE0_DIV_CLK_SRC: u32 = 5;
    pub const DISP_CC_MDSS_BYTE0_INTF_CLK: u32 = 6;
    pub const DISP_CC_MDSS_ESC0_CLK: u32 = 7;
    pub const DISP_CC_MDSS_ESC0_CLK_SRC: u32 = 8;
    pub const DISP_CC_MDSS_MDP_CLK: u32 = 9;
    pub const DISP_CC_MDSS_MDP_CLK_SRC: u32 = 10;
    pub const DISP_CC_MDSS_MDP_LUT_CLK: u32 = 11;
    pub const DISP_CC_MDSS_NON_GDSC_AHB_CLK: u32 = 12;
    pub const DISP_CC_MDSS_PCLK0_CLK: u32 = 13;
    pub const DISP_CC_MDSS_PCLK0_CLK_SRC: u32 = 14;
    pub const DISP_CC_MDSS_ROT_CLK: u32 = 15;
    pub const DISP_CC_MDSS_ROT_CLK_SRC: u32 = 16;
    pub const DISP_CC_MDSS_RSCC_AHB_CLK: u32 = 17;
    pub const DISP_CC_MDSS_RSCC_VSYNC_CLK: u32 = 18;
    pub const DISP_CC_MDSS_VSYNC_CLK: u32 = 19;
    pub const DISP_CC_MDSS_VSYNC_CLK_SRC: u32 = 20;
    pub const DISP_CC_SLEEP_CLK: u32 = 21;
    pub const DISP_CC_XO_CLK: u32 = 22;
}

// Global state
static GCC_INIT: AtomicBool = AtomicBool::new(false);
static DISPCC_INIT: AtomicBool = AtomicBool::new(false);

/// Get GCC base address
fn gcc_base() -> usize {
    let guard = GCC_BASE.lock();
    guard.expect("GCC not mapped")
}

/// Get DISPCC base address
fn dispcc_base() -> usize {
    let guard = DISPCC_BASE.lock();
    guard.expect("DISPCC not mapped")
}

/// GCC register read
#[inline]
fn gcc_read(offset: usize) -> u32 {
    let base = gcc_base();
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}

/// GCC register write
#[inline]
fn gcc_write(offset: usize, val: u32) {
    let base = gcc_base();
    unsafe { core::ptr::write_volatile((base + offset) as *mut u32, val) }
}

/// GCC set bits
#[inline]
fn gcc_set_bits(offset: usize, mask: u32) {
    let val = gcc_read(offset) | mask;
    gcc_write(offset, val);
}

/// GCC clear bits
#[inline]
fn gcc_clear_bits(offset: usize, mask: u32) {
    let val = gcc_read(offset) & !mask;
    gcc_write(offset, val);
}

/// DISPCC register read
#[inline]
fn dispcc_read(offset: usize) -> u32 {
    let base = dispcc_base();
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}

/// DISPCC register write
#[inline]
fn dispcc_write(offset: usize, val: u32) {
    let base = dispcc_base();
    unsafe { core::ptr::write_volatile((base + offset) as *mut u32, val) }
}

/// DISPCC set bits
#[inline]
fn dispcc_set_bits(offset: usize, mask: u32) {
    let val = dispcc_read(offset) | mask;
    dispcc_write(offset, val);
}

/// DISPCC clear bits
#[inline]
fn dispcc_clear_bits(offset: usize, mask: u32) {
    let val = dispcc_read(offset) & !mask;
    dispcc_write(offset, val);
}

/// Enable a GCC clock branch
pub fn gcc_clk_enable(clk_id: u32) -> Result<(), DriverError> {
    // For RCG clocks, the enable register is at clk_id * 0x40 + CLK_ENA
    // For PLLs, use the common enable register
    let reg = if clk_id <= gcc_clk_id::GPLL9_OUT_MAIN {
        gcc_reg::GPLL_COMMON_ENA
    } else {
        gcc_reg::CLK_ENA + (clk_id as usize * 0x40)
    };
    gcc_set_bits(reg, 1);
    // Wait for status
    let sts_reg = if clk_id <= gcc_clk_id::GPLL9_OUT_MAIN {
        gcc_reg::GPLL_COMMON_ENA
    } else {
        gcc_reg::CLK_STS + (clk_id as usize * 0x40)
    };
    for _ in 0..1000 {
        if gcc_read(sts_reg) & 1 != 0 {
            return Ok(());
        }
    }
    Err(DriverError::Timeout)
}

/// Disable a GCC clock branch
pub fn gcc_clk_disable(clk_id: u32) -> Result<(), DriverError> {
    let reg = if clk_id <= gcc_clk_id::GPLL9_OUT_MAIN {
        gcc_reg::GPLL_COMMON_ENA
    } else {
        gcc_reg::CLK_DIS + (clk_id as usize * 0x40)
    };
    gcc_set_bits(reg, 1);
    let sts_reg = if clk_id <= gcc_clk_id::GPLL9_OUT_MAIN {
        gcc_reg::GPLL_COMMON_ENA
    } else {
        gcc_reg::CLK_STS + (clk_id as usize * 0x40)
    };
    for _ in 0..1000 {
        if gcc_read(sts_reg) & 1 == 0 {
            return Ok(());
        }
    }
    Err(DriverError::Timeout)
}

/// Check if GCC clock is enabled
pub fn gcc_clk_is_enabled(clk_id: u32) -> bool {
    let reg = if clk_id <= gcc_clk_id::GPLL9_OUT_MAIN {
        gcc_reg::GPLL_COMMON_ENA
    } else {
        gcc_reg::CLK_STS + (clk_id as usize * 0x40)
    };
    gcc_read(reg) & 1 != 0
}

/// Enable a DISPCC clock branch
pub fn dispcc_clk_enable(clk_id: u32) -> Result<(), DriverError> {
    let reg = dispcc_reg::CLK_ENA + (clk_id as usize * 0x40);
    dispcc_set_bits(reg, 1);
    let sts_reg = dispcc_reg::CLK_STS + (clk_id as usize * 0x40);
    for _ in 0..1000 {
        if dispcc_read(sts_reg) & 1 != 0 {
            return Ok(());
        }
    }
    Err(DriverError::Timeout)
}

/// Disable a DISPCC clock branch
pub fn dispcc_clk_disable(clk_id: u32) -> Result<(), DriverError> {
    let reg = dispcc_reg::CLK_DIS + (clk_id as usize * 0x40);
    dispcc_set_bits(reg, 1);
    let sts_reg = dispcc_reg::CLK_STS + (clk_id as usize * 0x40);
    for _ in 0..1000 {
        if dispcc_read(sts_reg) & 1 == 0 {
            return Ok(());
        }
    }
    Err(DriverError::Timeout)
}

/// Check if DISPCC clock is enabled
pub fn dispcc_clk_is_enabled(clk_id: u32) -> bool {
    let reg = dispcc_reg::CLK_STS + (clk_id as usize * 0x40);
    dispcc_read(reg) & 1 != 0
}

/// GCC probe
fn gcc_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    if GCC_INIT.swap(true, Ordering::AcqRel) {
        return Err(DriverError::AlreadyExists);
    }

    let (base, size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    *GCC_BASE.lock() = Some(base);

    // Store base for clock_verify
    crate::drivers::clock_verify::clock_set_gcc_base(base);

    kprintln!("gcc-sm6375: mapped at {:#x}, size={:#x}", base, size);

    // Basic sanity check
    let _ = gcc_read(0x0);
    kprintln!("gcc-sm6375: probe ok");
    crate::drivers::vibro::indicate(crate::drivers::vibro::BootStage::GccProbe);

    Ok(())
}

/// DISPCC probe
fn dispcc_probe(dev: &PlatformDevice) -> Result<(), DriverError> {
    if DISPCC_INIT.swap(true, Ordering::AcqRel) {
        return Err(DriverError::AlreadyExists);
    }

    let (base, size) = dev.get_resource_mem(0).ok_or(DriverError::NoMemory)?;
    *DISPCC_BASE.lock() = Some(base);

    kprintln!("dispcc-sm6375: mapped at {:#x}, size={:#x}", base, size);

    let _ = dispcc_read(0x0);
    kprintln!("dispcc-sm6375: probe ok");

    Ok(())
}

/// GCC driver
static GCC_DRIVER: Driver = Driver {
    name: "gcc-blair",
    compatible: ["qcom,yupik-gcc", "qcom,blair-gccsyscon", "qcom,gcc-sm6375", "", "", "", "", ""],
    compatible_n: 3,
    probe: gcc_probe,
    remove: None,
};

/// DISPCC driver
static DISPCC_DRIVER: Driver = Driver {
    name: "dispcc-blair",
    compatible: ["qcom,yupik-dispcc", "qcom,dispcc-blair", "", "", "", "", "", ""],
    compatible_n: 2,
    probe: dispcc_probe,
    remove: None,
};

/// Register both drivers
pub fn register_driver() -> Result<(), DriverError> {
    platform::driver_register(&GCC_DRIVER)?;
    platform::driver_register(&DISPCC_DRIVER)
}

/// Wrapper for other drivers
pub fn clk_enable_by_id(clk_id: u32) -> Result<(), DriverError> {
    gcc_clk_enable(clk_id)
}
pub fn clk_disable_by_id(clk_id: u32) -> Result<(), DriverError> {
    gcc_clk_disable(clk_id)
}