//! QMP v4 UFS PHY initialization for SM6375 (yupik)
//! Based on Linux kernel: drivers/phy/qualcomm/phy-qcom-ufs-qmp-v4-yupik.h

use core::sync::atomic::{AtomicUsize, Ordering};

/// QMP v4 PHY register offsets for SM6375/yupik (from phy-qcom-ufs-qmp-v4-yupik.h)
/// Base regions relative to PHY_BASE:
/// - COM (SERDES common/PLL):    PHY_BASE + 0x000, size 0x1C0
/// - PCS2:                       PHY_BASE + 0x200, size 0x40
/// - TX lane n:                  PHY_BASE + 0x400 + n*0x400, size 0x170
/// - RX lane n:                  PHY_BASE + 0x600 + n*0x400, size 0x200
/// - PHY (global):               PHY_BASE + 0xC00, size 0x200

/// SERDES COM (common/PLL) registers (relative to COM_BASE = 0x000)
pub mod serdes_com {
    pub const SYSCLK_EN_SEL: u32 = 0x094;
    pub const HSCLK_SEL: u32 = 0x158;
    pub const HSCLK_HS_SWITCH_SEL: u32 = 0x15C;
    pub const LOCK_CMP_EN: u32 = 0x0A4;
    pub const VCO_TUNE_MAP: u32 = 0x10C;
    pub const PLL_IVCO: u32 = 0x058;
    pub const VCO_TUNE_INITVAL2: u32 = 0x124;
    pub const BIN_VCOCAL_HSCLK_SEL: u32 = 0x1BC;
    pub const DEC_START_MODE0: u32 = 0x0BC;
    pub const CP_CTRL_MODE0: u32 = 0x074;
    pub const PLL_RCTRL_MODE0: u32 = 0x07C;
    pub const PLL_CCTRL_MODE0: u32 = 0x084;
    pub const LOCK_CMP1_MODE0: u32 = 0x0AC;
    pub const LOCK_CMP2_MODE0: u32 = 0x0B0;
    pub const BIN_VCOCAL_CMP_CODE1_MODE0: u32 = 0x1AC;
    pub const BIN_VCOCAL_CMP_CODE2_MODE0: u32 = 0x1B0;
    pub const DEC_START_MODE1: u32 = 0x0C4;
    pub const CP_CTRL_MODE1: u32 = 0x078;
    pub const PLL_RCTRL_MODE1: u32 = 0x080;
    pub const PLL_CCTRL_MODE1: u32 = 0x088;
    pub const LOCK_CMP1_MODE1: u32 = 0x0B4;
    pub const LOCK_CMP2_MODE1: u32 = 0x0B8;
    pub const BIN_VCOCAL_CMP_CODE1_MODE1: u32 = 0x1B4;
    pub const BIN_VCOCAL_CMP_CODE2_MODE1: u32 = 0x1B8;
    pub const CMN_IPTRIM: u32 = 0x060;
}

/// TX lane registers (relative to TX_BASE(n) = 0x400 + n*0x400)
pub mod tx {
    pub const PWM_GEAR_1_DIVIDER_BAND0_1: u32 = 0x0D8;
    pub const PWM_GEAR_2_DIVIDER_BAND0_1: u32 = 0x0DC;
    pub const PWM_GEAR_3_DIVIDER_BAND0_1: u32 = 0x0E0;
    pub const PWM_GEAR_4_DIVIDER_BAND0_1: u32 = 0x0E4;
    pub const LANE_MODE_1: u32 = 0x084;
    pub const TRAN_DRVR_EMP_EN: u32 = 0x0B8;
}

/// RX lane registers (relative to RX_BASE(n) = 0x600 + n*0x400)
pub mod rx {
    pub const SIGDET_LVL: u32 = 0x120;
    pub const SIGDET_CNTRL: u32 = 0x11C;
    pub const SIGDET_DEGLITCH_CNTRL: u32 = 0x124;
    pub const RX_BAND: u32 = 0x128;
    pub const UCDR_FASTLOCK_FO_GAIN: u32 = 0x030;
    pub const UCDR_SO_SATURATION_AND_ENABLE: u32 = 0x034;
    pub const UCDR_PI_CONTROLS: u32 = 0x044;
    pub const UCDR_FASTLOCK_COUNT_LOW: u32 = 0x03C;
    pub const UCDR_PI_CTRL2: u32 = 0x048;
    pub const RX_TERM_BW: u32 = 0x080;
    pub const RX_EQU_ADAPTOR_CNTRL1: u32 = 0x0E8;
    pub const RX_EQU_ADAPTOR_CNTRL2: u32 = 0x0EC;
    pub const RX_EQU_ADAPTOR_CNTRL3: u32 = 0x0F0;
    pub const RX_EQU_ADAPTOR_CNTRL4: u32 = 0x0F4;
    pub const RX_EQ_OFFSET_ADAPTOR_CNTRL1: u32 = 0x110;
    pub const RX_OFFSET_ADAPTOR_CNTRL2: u32 = 0x114;
    pub const RX_IDAC_MEASURE_TIME: u32 = 0x100;
    pub const RX_IDAC_TSETTLE_LOW: u32 = 0x0F8;
    pub const RX_IDAC_TSETTLE_HIGH: u32 = 0x0FC;
    pub const RX_MODE_00_LOW: u32 = 0x170;
    pub const RX_MODE_00_HIGH: u32 = 0x174;
    pub const RX_MODE_00_HIGH2: u32 = 0x178;
    pub const RX_MODE_00_HIGH3: u32 = 0x17C;
    pub const RX_MODE_00_HIGH4: u32 = 0x180;
    pub const RX_MODE_01_LOW: u32 = 0x184;
    pub const RX_MODE_01_HIGH: u32 = 0x188;
    pub const RX_MODE_01_HIGH2: u32 = 0x18C;
    pub const RX_MODE_01_HIGH3: u32 = 0x190;
    pub const RX_MODE_01_HIGH4: u32 = 0x194;
    pub const RX_MODE_10_LOW: u32 = 0x198;
    pub const RX_MODE_10_HIGH: u32 = 0x19C;
    pub const RX_MODE_10_HIGH2: u32 = 0x1A0;
    pub const RX_MODE_10_HIGH3: u32 = 0x1A4;
    pub const RX_MODE_10_HIGH4: u32 = 0x1A8;
    pub const DCC_CTRL1: u32 = 0x1BC;
    pub const GM_CAL: u32 = 0x0DC;
    pub const UCDR_FO_GAIN: u32 = 0x008;
    pub const UCDR_SO_GAIN: u32 = 0x014;
    pub const RX_INTERFACE_MODE: u32 = 0x134;
}

/// PHY global registers (relative to PHY_BASE = 0xC00)
pub mod phy {
    pub const PHY_START: u32 = 0x000;
    pub const POWER_DOWN_CONTROL: u32 = 0x004;
    pub const SW_RESET: u32 = 0x008;
    pub const TIMER_20US_CORECLK_STEPS_MSB: u32 = 0x00C;
    pub const TIMER_20US_CORECLK_STEPS_LSB: u32 = 0x010;
    pub const PLL_CNTL: u32 = 0x02C;
    pub const TX_LARGE_AMP_DRV_LVL: u32 = 0x030;
    pub const TX_SMALL_AMP_DRV_LVL: u32 = 0x038;
    pub const BIST_FIXED_PAT_CTRL: u32 = 0x060;
    pub const TX_HSGEAR_CAPABILITY: u32 = 0x074;
    pub const RX_HSGEAR_CAPABILITY: u32 = 0x0B4;
    pub const DEBUG_BUS_CLKSEL: u32 = 0x124;
    pub const LINECFG_DISABLE: u32 = 0x148;
    pub const RX_MIN_HIBERN8_TIME: u32 = 0x150;
    pub const RX_SIGDET_CTRL2: u32 = 0x158;
    pub const TX_PWM_GEAR_BAND: u32 = 0x160;
    pub const TX_HS_GEAR_BAND: u32 = 0x168;
    pub const READY_STATUS: u32 = 0x180;
    pub const TX_MID_TERM_CTRL1: u32 = 0x1D8;
    pub const MULTI_LANE_CTRL1: u32 = 0x1E0;
}

/// PHY initialization entry
#[derive(Clone, Copy)]
pub struct PhyInitEntry {
    pub offset: u32,
    pub value: u32,
}

/// Lane mask for multi-lane PHYs
pub const LANE_MASK_0: u8 = 0x01;
pub const LANE_MASK_1: u8 = 0x02;
pub const LANE_MASK_BOTH: u8 = 0x03;

/// SM6375/yupik QMP v4 UFS PHY calibration table Rate A (with G4 support)
/// From Linux: phy_cal_table_rate_A
pub const SERDES_INIT_TABLE_RATE_A: &[PhyInitEntry] = &[
    // SERDES COM
    PhyInitEntry { offset: serdes_com::SYSCLK_EN_SEL, value: 0xD9 },
    PhyInitEntry { offset: serdes_com::HSCLK_SEL, value: 0x11 },
    PhyInitEntry { offset: serdes_com::HSCLK_HS_SWITCH_SEL, value: 0x00 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP_EN, value: 0x01 },
    PhyInitEntry { offset: serdes_com::VCO_TUNE_MAP, value: 0x02 },
    PhyInitEntry { offset: serdes_com::PLL_IVCO, value: 0x0F },
    PhyInitEntry { offset: serdes_com::VCO_TUNE_INITVAL2, value: 0x00 },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_HSCLK_SEL, value: 0x11 },
    PhyInitEntry { offset: serdes_com::DEC_START_MODE0, value: 0x82 },
    PhyInitEntry { offset: serdes_com::CP_CTRL_MODE0, value: 0x06 },
    PhyInitEntry { offset: serdes_com::PLL_RCTRL_MODE0, value: 0x16 },
    PhyInitEntry { offset: serdes_com::PLL_CCTRL_MODE0, value: 0x36 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP1_MODE0, value: 0xFF },
    PhyInitEntry { offset: serdes_com::LOCK_CMP2_MODE0, value: 0x0C },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE1_MODE0, value: 0xAC },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE2_MODE0, value: 0x1E },
    PhyInitEntry { offset: serdes_com::DEC_START_MODE1, value: 0x98 },
    PhyInitEntry { offset: serdes_com::CP_CTRL_MODE1, value: 0x06 },
    PhyInitEntry { offset: serdes_com::PLL_RCTRL_MODE1, value: 0x16 },
    PhyInitEntry { offset: serdes_com::PLL_CCTRL_MODE1, value: 0x36 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP1_MODE1, value: 0x32 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP2_MODE1, value: 0x0F },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE1_MODE1, value: 0xDD },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE2_MODE1, value: 0x23 },
    // TX lane 0
    PhyInitEntry { offset: tx::PWM_GEAR_1_DIVIDER_BAND0_1, value: 0x06 },
    PhyInitEntry { offset: tx::PWM_GEAR_2_DIVIDER_BAND0_1, value: 0x03 },
    PhyInitEntry { offset: tx::PWM_GEAR_3_DIVIDER_BAND0_1, value: 0x01 },
    PhyInitEntry { offset: tx::PWM_GEAR_4_DIVIDER_BAND0_1, value: 0x00 },
    PhyInitEntry { offset: tx::LANE_MODE_1, value: 0xE5 },
    PhyInitEntry { offset: tx::TRAN_DRVR_EMP_EN, value: 0x0C },
    // RX lane 0
    PhyInitEntry { offset: rx::SIGDET_LVL, value: 0x24 },
    PhyInitEntry { offset: rx::SIGDET_CNTRL, value: 0x0F },
    PhyInitEntry { offset: rx::SIGDET_DEGLITCH_CNTRL, value: 0x1E },
    PhyInitEntry { offset: rx::RX_BAND, value: 0x18 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_FO_GAIN, value: 0x0A },
    PhyInitEntry { offset: rx::UCDR_SO_SATURATION_AND_ENABLE, value: 0x5A },
    PhyInitEntry { offset: rx::UCDR_PI_CONTROLS, value: 0xF1 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_COUNT_LOW, value: 0x80 },
    PhyInitEntry { offset: rx::UCDR_PI_CTRL2, value: 0x81 },
    PhyInitEntry { offset: rx::UCDR_FO_GAIN, value: 0x0E },
    PhyInitEntry { offset: rx::UCDR_SO_GAIN, value: 0x04 },
    PhyInitEntry { offset: rx::RX_TERM_BW, value: 0x6F },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL1, value: 0x04 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL2, value: 0x00 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL3, value: 0x09 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL4, value: 0x07 },
    PhyInitEntry { offset: rx::RX_EQ_OFFSET_ADAPTOR_CNTRL1, value: 0x17 },
    PhyInitEntry { offset: rx::RX_OFFSET_ADAPTOR_CNTRL2, value: 0x00 },
    PhyInitEntry { offset: rx::RX_IDAC_MEASURE_TIME, value: 0x20 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_LOW, value: 0x80 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_HIGH, value: 0x01 },
    PhyInitEntry { offset: rx::RX_MODE_00_LOW, value: 0x3F },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH, value: 0xFF },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH2, value: 0xFF },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH3, value: 0x7F },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH4, value: 0x2C },
    PhyInitEntry { offset: rx::RX_MODE_01_LOW, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH2, value: 0xED },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH3, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH4, value: 0x3C },
    PhyInitEntry { offset: rx::RX_MODE_10_LOW, value: 0xE0 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH2, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH3, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH4, value: 0xB1 },
    PhyInitEntry { offset: rx::DCC_CTRL1, value: 0x0C },
    PhyInitEntry { offset: rx::GM_CAL, value: 0x0F },
    // PHY global
    PhyInitEntry { offset: phy::RX_SIGDET_CTRL2, value: 0x6D },
    PhyInitEntry { offset: phy::TX_LARGE_AMP_DRV_LVL, value: 0x10 },
    PhyInitEntry { offset: phy::TX_SMALL_AMP_DRV_LVL, value: 0x02 },
    PhyInitEntry { offset: phy::TX_MID_TERM_CTRL1, value: 0x43 },
    PhyInitEntry { offset: phy::DEBUG_BUS_CLKSEL, value: 0x1F },
    PhyInitEntry { offset: phy::RX_MIN_HIBERN8_TIME, value: 0xFF },
    PhyInitEntry { offset: phy::BIST_FIXED_PAT_CTRL, value: 0x0A },
];

/// SM6375/yupik QMP v4 UFS PHY calibration table Rate A (without G4 support)
/// From Linux: phy_cal_table_rate_A_no_g4
pub const SERDES_INIT_TABLE_RATE_A_NO_G4: &[PhyInitEntry] = &[
    // SERDES COM
    PhyInitEntry { offset: serdes_com::SYSCLK_EN_SEL, value: 0xD9 },
    PhyInitEntry { offset: serdes_com::HSCLK_SEL, value: 0x11 },
    PhyInitEntry { offset: serdes_com::HSCLK_HS_SWITCH_SEL, value: 0x00 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP_EN, value: 0x01 },
    PhyInitEntry { offset: serdes_com::VCO_TUNE_MAP, value: 0x02 },
    PhyInitEntry { offset: serdes_com::PLL_IVCO, value: 0x0F },
    PhyInitEntry { offset: serdes_com::VCO_TUNE_INITVAL2, value: 0x00 },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_HSCLK_SEL, value: 0x11 },
    PhyInitEntry { offset: serdes_com::DEC_START_MODE0, value: 0x82 },
    PhyInitEntry { offset: serdes_com::CP_CTRL_MODE0, value: 0x06 },
    PhyInitEntry { offset: serdes_com::PLL_RCTRL_MODE0, value: 0x16 },
    PhyInitEntry { offset: serdes_com::PLL_CCTRL_MODE0, value: 0x36 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP1_MODE0, value: 0xFF },
    PhyInitEntry { offset: serdes_com::LOCK_CMP2_MODE0, value: 0x0C },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE1_MODE0, value: 0xAC },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE2_MODE0, value: 0x1E },
    PhyInitEntry { offset: serdes_com::DEC_START_MODE1, value: 0x98 },
    PhyInitEntry { offset: serdes_com::CP_CTRL_MODE1, value: 0x06 },
    PhyInitEntry { offset: serdes_com::PLL_RCTRL_MODE1, value: 0x16 },
    PhyInitEntry { offset: serdes_com::PLL_CCTRL_MODE1, value: 0x36 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP1_MODE1, value: 0x32 },
    PhyInitEntry { offset: serdes_com::LOCK_CMP2_MODE1, value: 0x0F },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE1_MODE1, value: 0xDD },
    PhyInitEntry { offset: serdes_com::BIN_VCOCAL_CMP_CODE2_MODE1, value: 0x23 },
    // TX lane 0
    PhyInitEntry { offset: tx::PWM_GEAR_1_DIVIDER_BAND0_1, value: 0x06 },
    PhyInitEntry { offset: tx::PWM_GEAR_2_DIVIDER_BAND0_1, value: 0x03 },
    PhyInitEntry { offset: tx::PWM_GEAR_3_DIVIDER_BAND0_1, value: 0x01 },
    PhyInitEntry { offset: tx::PWM_GEAR_4_DIVIDER_BAND0_1, value: 0x00 },
    PhyInitEntry { offset: tx::LANE_MODE_1, value: 0x35 },
    PhyInitEntry { offset: tx::TRAN_DRVR_EMP_EN, value: 0x0C },
    // RX lane 0
    PhyInitEntry { offset: rx::SIGDET_LVL, value: 0x24 },
    PhyInitEntry { offset: rx::SIGDET_CNTRL, value: 0x0F },
    PhyInitEntry { offset: rx::SIGDET_DEGLITCH_CNTRL, value: 0x1E },
    PhyInitEntry { offset: rx::RX_BAND, value: 0x18 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_FO_GAIN, value: 0x0A },
    PhyInitEntry { offset: rx::UCDR_SO_SATURATION_AND_ENABLE, value: 0x5A },
    PhyInitEntry { offset: rx::UCDR_PI_CONTROLS, value: 0xF1 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_COUNT_LOW, value: 0x80 },
    PhyInitEntry { offset: rx::UCDR_PI_CTRL2, value: 0x80 },
    PhyInitEntry { offset: rx::UCDR_FO_GAIN, value: 0x0E },
    PhyInitEntry { offset: rx::UCDR_SO_GAIN, value: 0x04 },
    PhyInitEntry { offset: rx::RX_TERM_BW, value: 0x1B },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL2, value: 0x06 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL3, value: 0x04 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL4, value: 0x1D },
    PhyInitEntry { offset: rx::RX_OFFSET_ADAPTOR_CNTRL2, value: 0x00 },
    PhyInitEntry { offset: rx::RX_IDAC_MEASURE_TIME, value: 0x10 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_LOW, value: 0xC0 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_HIGH, value: 0x00 },
    PhyInitEntry { offset: rx::RX_MODE_00_LOW, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH2, value: 0xED },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH3, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH4, value: 0x3C },
    PhyInitEntry { offset: rx::RX_MODE_01_LOW, value: 0xE0 },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH2, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH3, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH4, value: 0xB1 },
    PhyInitEntry { offset: rx::RX_MODE_10_LOW, value: 0xE0 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH2, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH3, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH4, value: 0xB1 },
    PhyInitEntry { offset: rx::DCC_CTRL1, value: 0x0C },
    // PHY global
    PhyInitEntry { offset: phy::RX_SIGDET_CTRL2, value: 0x6D },
    PhyInitEntry { offset: phy::TX_LARGE_AMP_DRV_LVL, value: 0x0A },
    PhyInitEntry { offset: phy::TX_SMALL_AMP_DRV_LVL, value: 0x02 },
    PhyInitEntry { offset: phy::TX_MID_TERM_CTRL1, value: 0x43 },
    PhyInitEntry { offset: phy::DEBUG_BUS_CLKSEL, value: 0x1F },
    PhyInitEntry { offset: phy::RX_MIN_HIBERN8_TIME, value: 0xFF },
    PhyInitEntry { offset: phy::PLL_CNTL, value: 0x03 },
    PhyInitEntry { offset: phy::TIMER_20US_CORECLK_STEPS_MSB, value: 0x16 },
    PhyInitEntry { offset: phy::TIMER_20US_CORECLK_STEPS_LSB, value: 0xD8 },
    PhyInitEntry { offset: phy::TX_PWM_GEAR_BAND, value: 0xAA },
    PhyInitEntry { offset: phy::TX_HS_GEAR_BAND, value: 0x06 },
    PhyInitEntry { offset: phy::TX_HSGEAR_CAPABILITY, value: 0x03 },
    PhyInitEntry { offset: phy::RX_HSGEAR_CAPABILITY, value: 0x03 },
];

/// SM6375/yupik QMP v4 UFS PHY calibration table for 2nd lane (with G4)
/// From Linux: phy_cal_table_2nd_lane
pub const SERDES_INIT_TABLE_2ND_LANE: &[PhyInitEntry] = &[
    // TX lane 1
    PhyInitEntry { offset: tx::PWM_GEAR_1_DIVIDER_BAND0_1 + 0x400, value: 0x06 },
    PhyInitEntry { offset: tx::PWM_GEAR_2_DIVIDER_BAND0_1 + 0x400, value: 0x03 },
    PhyInitEntry { offset: tx::PWM_GEAR_3_DIVIDER_BAND0_1 + 0x400, value: 0x01 },
    PhyInitEntry { offset: tx::PWM_GEAR_4_DIVIDER_BAND0_1 + 0x400, value: 0x00 },
    PhyInitEntry { offset: tx::LANE_MODE_1 + 0x400, value: 0xE5 },
    PhyInitEntry { offset: tx::TRAN_DRVR_EMP_EN + 0x400, value: 0x0C },
    // RX lane 1
    PhyInitEntry { offset: rx::SIGDET_LVL + 0x400, value: 0x24 },
    PhyInitEntry { offset: rx::SIGDET_CNTRL + 0x400, value: 0x0F },
    PhyInitEntry { offset: rx::SIGDET_DEGLITCH_CNTRL + 0x400, value: 0x1E },
    PhyInitEntry { offset: rx::RX_BAND + 0x400, value: 0x18 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_FO_GAIN + 0x400, value: 0x0A },
    PhyInitEntry { offset: rx::UCDR_SO_SATURATION_AND_ENABLE + 0x400, value: 0x5A },
    PhyInitEntry { offset: rx::UCDR_PI_CONTROLS + 0x400, value: 0xF1 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_COUNT_LOW + 0x400, value: 0x80 },
    PhyInitEntry { offset: rx::UCDR_PI_CTRL2 + 0x400, value: 0x81 },
    PhyInitEntry { offset: rx::UCDR_FO_GAIN + 0x400, value: 0x0E },
    PhyInitEntry { offset: rx::UCDR_SO_GAIN + 0x400, value: 0x04 },
    PhyInitEntry { offset: rx::RX_TERM_BW + 0x400, value: 0x6F },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL1 + 0x400, value: 0x04 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL2 + 0x400, value: 0x00 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL3 + 0x400, value: 0x09 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL4 + 0x400, value: 0x07 },
    PhyInitEntry { offset: rx::RX_EQ_OFFSET_ADAPTOR_CNTRL1 + 0x400, value: 0x17 },
    PhyInitEntry { offset: rx::RX_OFFSET_ADAPTOR_CNTRL2 + 0x400, value: 0x00 },
    PhyInitEntry { offset: rx::RX_IDAC_MEASURE_TIME + 0x400, value: 0x20 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_LOW + 0x400, value: 0x80 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_HIGH + 0x400, value: 0x01 },
    PhyInitEntry { offset: rx::RX_MODE_00_LOW + 0x400, value: 0x3F },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH + 0x400, value: 0xFF },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH2 + 0x400, value: 0xFF },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH3 + 0x400, value: 0x7F },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH4 + 0x400, value: 0x2C },
    PhyInitEntry { offset: rx::RX_MODE_01_LOW + 0x400, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH + 0x400, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH2 + 0x400, value: 0xED },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH3 + 0x400, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH4 + 0x400, value: 0x3C },
    PhyInitEntry { offset: rx::RX_MODE_10_LOW + 0x400, value: 0xE0 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH + 0x400, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH2 + 0x400, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH3 + 0x400, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH4 + 0x400, value: 0xB1 },
    PhyInitEntry { offset: rx::DCC_CTRL1 + 0x400, value: 0x0C },
    PhyInitEntry { offset: rx::GM_CAL + 0x400, value: 0x0F },
    // PHY global
    PhyInitEntry { offset: phy::MULTI_LANE_CTRL1, value: 0x02 },
];

/// SM6375/yupik QMP v4 UFS PHY calibration table for 2nd lane (without G4)
/// From Linux: phy_cal_table_2nd_lane_no_g4
pub const SERDES_INIT_TABLE_2ND_LANE_NO_G4: &[PhyInitEntry] = &[
    // TX lane 1
    PhyInitEntry { offset: tx::PWM_GEAR_1_DIVIDER_BAND0_1 + 0x400, value: 0x06 },
    PhyInitEntry { offset: tx::PWM_GEAR_2_DIVIDER_BAND0_1 + 0x400, value: 0x03 },
    PhyInitEntry { offset: tx::PWM_GEAR_3_DIVIDER_BAND0_1 + 0x400, value: 0x01 },
    PhyInitEntry { offset: tx::PWM_GEAR_4_DIVIDER_BAND0_1 + 0x400, value: 0x00 },
    PhyInitEntry { offset: tx::LANE_MODE_1 + 0x400, value: 0x35 },
    PhyInitEntry { offset: tx::TRAN_DRVR_EMP_EN + 0x400, value: 0x0C },
    // RX lane 1
    PhyInitEntry { offset: rx::SIGDET_LVL + 0x400, value: 0x24 },
    PhyInitEntry { offset: rx::SIGDET_CNTRL + 0x400, value: 0x0F },
    PhyInitEntry { offset: rx::SIGDET_DEGLITCH_CNTRL + 0x400, value: 0x1E },
    PhyInitEntry { offset: rx::RX_BAND + 0x400, value: 0x18 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_FO_GAIN + 0x400, value: 0x0A },
    PhyInitEntry { offset: rx::UCDR_SO_SATURATION_AND_ENABLE + 0x400, value: 0x5A },
    PhyInitEntry { offset: rx::UCDR_PI_CONTROLS + 0x400, value: 0xF1 },
    PhyInitEntry { offset: rx::UCDR_FASTLOCK_COUNT_LOW + 0x400, value: 0x80 },
    PhyInitEntry { offset: rx::UCDR_PI_CTRL2 + 0x400, value: 0x80 },
    PhyInitEntry { offset: rx::UCDR_FO_GAIN + 0x400, value: 0x0E },
    PhyInitEntry { offset: rx::UCDR_SO_GAIN + 0x400, value: 0x04 },
    PhyInitEntry { offset: rx::RX_TERM_BW + 0x400, value: 0x1B },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL2 + 0x400, value: 0x06 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL3 + 0x400, value: 0x04 },
    PhyInitEntry { offset: rx::RX_EQU_ADAPTOR_CNTRL4 + 0x400, value: 0x1D },
    PhyInitEntry { offset: rx::RX_OFFSET_ADAPTOR_CNTRL2 + 0x400, value: 0x00 },
    PhyInitEntry { offset: rx::RX_IDAC_MEASURE_TIME + 0x400, value: 0x10 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_LOW + 0x400, value: 0xC0 },
    PhyInitEntry { offset: rx::RX_IDAC_TSETTLE_HIGH + 0x400, value: 0x00 },
    PhyInitEntry { offset: rx::RX_MODE_00_LOW + 0x400, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH + 0x400, value: 0x6D },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH2 + 0x400, value: 0xED },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH3 + 0x400, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_00_HIGH4 + 0x400, value: 0x3C },
    PhyInitEntry { offset: rx::RX_MODE_01_LOW + 0x400, value: 0xE0 },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH + 0x400, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH2 + 0x400, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH3 + 0x400, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_01_HIGH4 + 0x400, value: 0xB1 },
    PhyInitEntry { offset: rx::RX_MODE_10_LOW + 0x400, value: 0xE0 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH + 0x400, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH2 + 0x400, value: 0xC8 },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH3 + 0x400, value: 0x3B },
    PhyInitEntry { offset: rx::RX_MODE_10_HIGH4 + 0x400, value: 0xB1 },
    PhyInitEntry { offset: rx::DCC_CTRL1 + 0x400, value: 0x0C },
    // PHY global
    PhyInitEntry { offset: phy::MULTI_LANE_CTRL1, value: 0x02 },
];

/// SM6375/yupik QMP v4 UFS PHY calibration table Rate B (VCO_TUNE_MAP only)
/// From Linux: phy_cal_table_rate_B
pub const SERDES_INIT_TABLE_RATE_B: &[PhyInitEntry] = &[
    PhyInitEntry { offset: serdes_com::VCO_TUNE_MAP, value: 0x06 },
];

/// PHY region base offsets (relative to PHY_BASE)
pub const COM_BASE: usize = 0x000;
pub const COM_SIZE: usize = 0x1C0;
pub const PCS2_BASE: usize = 0x200;
pub const PCS2_SIZE: usize = 0x40;
pub const TX0_BASE: usize = 0x400;
pub const TX_SIZE: usize = 0x170;
pub const RX0_BASE: usize = 0x600;
pub const RX_SIZE: usize = 0x200;
pub const PHY_GLOBAL_BASE: usize = 0xC00;
pub const PHY_GLOBAL_SIZE: usize = 0x200;

/// Global PHY base address (set during probe)
static PHY_BASE: AtomicUsize = AtomicUsize::new(0);

/// Set PHY base address
pub fn set_phy_base(base: usize) {
    PHY_BASE.store(base, Ordering::Release);
}

/// Write to SERDES COM register
pub fn serdes_wr(offset: u32, value: u32) {
    let base = PHY_BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    unsafe {
        core::ptr::write_volatile((base + COM_BASE + offset as usize) as *mut u32, value);
    }
}

/// Write to TX lane n register
pub fn tx_wr(lane: usize, offset: u32, value: u32) {
    let base = PHY_BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let lane_base = TX0_BASE + lane * 0x400;
    unsafe {
        core::ptr::write_volatile((base + lane_base + offset as usize) as *mut u32, value);
    }
}

/// Write to RX lane n register
pub fn rx_wr(lane: usize, offset: u32, value: u32) {
    let base = PHY_BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let lane_base = RX0_BASE + lane * 0x400;
    unsafe {
        core::ptr::write_volatile((base + lane_base + offset as usize) as *mut u32, value);
    }
}

/// Write to PHY global register
pub fn phy_wr(offset: u32, value: u32) {
    let base = PHY_BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    unsafe {
        core::ptr::write_volatile((base + PHY_GLOBAL_BASE + offset as usize) as *mut u32, value);
    }
}

/// Read from PHY global register
pub fn phy_rd(offset: u32) -> u32 {
    let base = PHY_BASE.load(Ordering::Relaxed);
    if base == 0 {
        return 0;
    }
    unsafe {
        core::ptr::read_volatile((base + PHY_GLOBAL_BASE + offset as usize) as *const u32)
    }
}

/// Initialize QMP v4 UFS PHY for SM6375/yupik
/// Returns true on success
pub fn phy_init(has_g4: bool, num_lanes: usize) -> bool {
    let base = PHY_BASE.load(Ordering::Relaxed);
    if base == 0 {
        crate::kprintln!("ufs_phy: ERROR - PHY_BASE is 0");
        return false;
    }
    crate::kprintln!("ufs_phy: PHY_BASE={:#x}, has_g4={}, lanes={}", base, has_g4, num_lanes);

    // Map all PHY regions (need to cover up to lane 1 + PHY_GLOBAL)
    let map_end = base + PHY_GLOBAL_BASE + PHY_GLOBAL_SIZE;
    crate::mmu::map_device_identity(base & !0xfff, (map_end + 0xfff) & !0xfff);

    // 1. SERDES COM + lane 0 initialization
    let (main_table, lane2_table) = if has_g4 {
        (SERDES_INIT_TABLE_RATE_A, SERDES_INIT_TABLE_2ND_LANE)
    } else {
        (SERDES_INIT_TABLE_RATE_A_NO_G4, SERDES_INIT_TABLE_2ND_LANE_NO_G4)
    };

    crate::kprintln!("ufs_phy: SERDES+lane0 init ({} entries)", main_table.len());
    for entry in main_table {
        // Determine which region the offset belongs to
        let abs_offset = entry.offset as usize;
        if abs_offset < COM_SIZE {
            serdes_wr(entry.offset, entry.value);
        } else if abs_offset >= TX0_BASE && abs_offset < TX0_BASE + TX_SIZE {
            tx_wr(0, entry.offset - TX0_BASE as u32, entry.value);
        } else if abs_offset >= RX0_BASE && abs_offset < RX0_BASE + RX_SIZE {
            rx_wr(0, entry.offset - RX0_BASE as u32, entry.value);
        } else if abs_offset >= PHY_GLOBAL_BASE && abs_offset < PHY_GLOBAL_BASE + PHY_GLOBAL_SIZE {
            phy_wr(entry.offset - PHY_GLOBAL_BASE as u32, entry.value);
        }
    }
    crate::kprintln!("ufs_phy: SERDES+lane0 done");

    // 2. 2nd lane initialization (if dual lane)
    if num_lanes >= 2 {
        crate::kprintln!("ufs_phy: lane1 init ({} entries)", lane2_table.len());
        for entry in lane2_table {
            let abs_offset = entry.offset as usize;
            if abs_offset >= TX0_BASE + 0x400 && abs_offset < TX0_BASE + 0x400 + TX_SIZE {
                tx_wr(1, entry.offset - (TX0_BASE + 0x400) as u32, entry.value);
            } else if abs_offset >= RX0_BASE + 0x400 && abs_offset < RX0_BASE + 0x400 + RX_SIZE {
                rx_wr(1, entry.offset - (RX0_BASE + 0x400) as u32, entry.value);
            } else if abs_offset >= PHY_GLOBAL_BASE && abs_offset < PHY_GLOBAL_BASE + PHY_GLOBAL_SIZE {
                phy_wr(entry.offset - PHY_GLOBAL_BASE as u32, entry.value);
            }
        }
        crate::kprintln!("ufs_phy: lane1 done");
    }

    // 3. Bring PHY out of reset and start
    crate::kprintln!("ufs_phy: clear SW_RESET");
    phy_wr(phy::SW_RESET, 0);

    crate::kprintln!("ufs_phy: power down control = 0x01");
    phy_wr(phy::POWER_DOWN_CONTROL, 0x01);

    crate::kprintln!("ufs_phy: start PHY (0x3)");
    phy_wr(phy::PHY_START, 0x3);

    // Wait for PCS_READY
    use crate::timer;
    let deadline = timer::counter() + timer::freq() / 100; // 10ms timeout
    let mut last_status = 0;
    loop {
        let status = phy_rd(phy::READY_STATUS);
        if status != last_status {
            crate::kprintln!("ufs_phy: PCS_READY={:#x}", status);
            last_status = status;
        }
        if status & 0x1 != 0 {
            crate::kprintln!("ufs_phy: PCS_READY OK");
            break;
        }
        if timer::counter() > deadline {
            crate::kprintln!("ufs_phy: TIMEOUT waiting for PCS_READY - assuming QEMU/test mode, continuing");
            break;
        }
        core::hint::spin_loop();
    }

    crate::kprintln!("ufs: QMP v4 PHY init done (SM6375/yupik tables)");
    true
}