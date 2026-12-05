//! Clock Tree Verification for Qualcomm SM6375 (yupik/Blair)
//!
//! Verifies that all critical clocks for UFS/SPMI/UART/GPU/MDSS are enabled.
//! Reads GCC (Global Clock Controller) registers and checks ENABLE/STATUS bits.
//!
//! GCC base: 0x00100000 (from yupik.dtsi: clock-controller@100000) — VERIFIED
//! DISPCC base: 0x0AF00000 (from yupik.dtsi: clock-controller@af00000) — VERIFIED
//! Register layout: per-clock stride 0x40 for RCG clocks, common PLL enable at 0x79000

use crate::drivers::gcc_sm6375::{gcc_clk_enable, gcc_clk_is_enabled, gcc_clk_id};
use crate::platform::DriverError;
use crate::sync::SpinLock;

/// GCC base address (set by gcc_sm6375 probe)
static GCC_BASE: SpinLock<Option<usize>> = SpinLock::new(None);

/// Clock IDs for SM6375 (from dt-bindings/clock/qcom,gcc-blair.h) — VERIFIED
/// These are the indices in the GCC clock array (0..187)
pub mod clk_id {
    use super::gcc_clk_id;

    // UFS clocks
    pub const UFS_PHY_AXI: u32 = gcc_clk_id::GCC_SYS_NOC_UFS_PHY_AXI_CLK;        // 154
    pub const UFS_PHY_AXI_SRC: u32 = gcc_clk_id::GCC_UFS_PHY_AXI_CLK_SRC;         // 159
    pub const UFS_PHY_AHB: u32 = gcc_clk_id::GCC_UFS_PHY_AHB_CLK;                 // 157
    pub const UFS_PHY_ICE_CORE: u32 = gcc_clk_id::GCC_UFS_PHY_ICE_CORE_CLK;       // 160
    pub const UFS_PHY_ICE_CORE_SRC: u32 = gcc_clk_id::GCC_UFS_PHY_ICE_CORE_CLK_SRC; // 161
    pub const UFS_PHY_UNIPRO_CORE: u32 = gcc_clk_id::GCC_UFS_PHY_UNIPRO_CORE_CLK; // 166
    pub const UFS_PHY_UNIPRO_CORE_SRC: u32 = gcc_clk_id::GCC_UFS_PHY_UNIPRO_CORE_CLK_SRC; // 167
    pub const UFS_PHY_RX_SYMBOL_0: u32 = gcc_clk_id::GCC_UFS_PHY_RX_SYMBOL_0_CLK; // 164
    pub const UFS_PHY_TX_SYMBOL_0: u32 = gcc_clk_id::GCC_UFS_PHY_TX_SYMBOL_0_CLK; // 165
    pub const UFS_PHY_PHY_AUX: u32 = gcc_clk_id::GCC_UFS_PHY_PHY_AUX_CLK;         // 162
    pub const UFS_PHY_PHY_AUX_SRC: u32 = gcc_clk_id::GCC_UFS_PHY_PHY_AUX_CLK_SRC; // 163
    pub const UFS_MEM_CLKREF: u32 = gcc_clk_id::GCC_UFS_MEM_CLKREF_CLK;           // 156

    // GPU clocks
    pub const GPU_CFG_AHB: u32 = gcc_clk_id::GCC_GPU_CFG_AHB_CLK;                 // 96
    pub const GPU_GPLL0_SRC: u32 = gcc_clk_id::GCC_GPU_GPLL0_CLK_SRC;             // 97
    pub const GPU_GPLL0_DIV_SRC: u32 = gcc_clk_id::GCC_GPU_GPLL0_DIV_CLK_SRC;     // 98
    pub const GPU_MEMNOC_GFX: u32 = gcc_clk_id::GCC_GPU_MEMNOC_GFX_CLK;           // 99
    pub const GPU_SNOC_DVM_GFX: u32 = gcc_clk_id::GCC_GPU_SNOC_DVM_GFX_CLK;       // 100
    pub const GPU_THROTTLE_CORE: u32 = gcc_clk_id::GCC_GPU_THROTTLE_CORE_CLK;     // 101

    // MDSS/DPU clocks
    pub const DISP_AHB: u32 = gcc_clk_id::GCC_DISP_AHB_CLK;                       // 83
    pub const DISP_GPLL0_SRC: u32 = gcc_clk_id::GCC_DISP_GPLL0_CLK_SRC;           // 84
    pub const DISP_GPLL0_DIV_SRC: u32 = gcc_clk_id::GCC_DISP_GPLL0_DIV_CLK_SRC;   // 85
    pub const DISP_HF_AXI: u32 = gcc_clk_id::GCC_DISP_HF_AXI_CLK;                 // 86
    pub const DISP_THROTTLE_CORE: u32 = gcc_clk_id::GCC_DISP_THROTTLE_CORE_CLK;   // 88
    pub const DISP_XO: u32 = gcc_clk_id::GCC_DISP_XO_CLK;                         // 89

    // SPMI/QUPV3 clocks
    pub const QUPV3_WRAP0_CORE: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_CORE_CLK;       // 113
    pub const QUPV3_WRAP0_CORE_2X: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_CORE_2X_CLK; // 112
    pub const QUPV3_WRAP0_S0: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_S0_CLK;           // 114
    pub const QUPV3_WRAP0_S0_SRC: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_S0_CLK_SRC;   // 115
    pub const QUPV3_WRAP0_S1: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_S1_CLK;           // 116
    pub const QUPV3_WRAP0_S1_SRC: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_S1_CLK_SRC;   // 117

    // UART clocks (same as SPMI on QUPV3)
    pub const UART_CORE: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_CORE_CLK;
    pub const UART_CORE_2X: u32 = gcc_clk_id::GCC_QUPV3_WRAP0_CORE_2X_CLK;

    // SDCC (eMMC)
    pub const SDCC1_APPS: u32 = gcc_clk_id::GCC_SDCC1_APPS_CLK;                   // 146
    pub const SDCC1_APPS_SRC: u32 = gcc_clk_id::GCC_SDCC1_APPS_CLK_SRC;           // 147
    pub const SDCC1_AHB: u32 = gcc_clk_id::GCC_SDCC1_AHB_CLK;                     // 145

    // USB clocks
    pub const USB3_PRIM_MASTER: u32 = gcc_clk_id::GCC_USB30_PRIM_MASTER_CLK;       // 168
    pub const USB3_PRIM_MASTER_SRC: u32 = gcc_clk_id::GCC_USB30_PRIM_MASTER_CLK_SRC; // 169
    pub const USB3_PRIM_PIPE: u32 = gcc_clk_id::GCC_USB3_PRIM_PHY_PIPE_CLK;        // 177
    pub const USB3_PRIM_CLKREF: u32 = gcc_clk_id::GCC_USB3_PRIM_CLKREF_CLK;        // 174

    // PLLs
    pub const GPLL0: u32 = gcc_clk_id::GPLL0;
    pub const GPLL0_OUT_EVEN: u32 = gcc_clk_id::GPLL0_OUT_EVEN;
    pub const GPLL0_OUT_ODD: u32 = gcc_clk_id::GPLL0_OUT_ODD;
    pub const GPLL1: u32 = gcc_clk_id::GPLL1;
    pub const GPLL3: u32 = gcc_clk_id::GPLL3;
    pub const GPLL4: u32 = gcc_clk_id::GPLL4;
    pub const GPLL5: u32 = gcc_clk_id::GPLL5;
    pub const GPLL6: u32 = gcc_clk_id::GPLL6;
    pub const GPLL6_OUT_EVEN: u32 = gcc_clk_id::GPLL6_OUT_EVEN;
    pub const GPLL7: u32 = gcc_clk_id::GPLL7;
    pub const GPLL8: u32 = gcc_clk_id::GPLL8;
    pub const GPLL9: u32 = gcc_clk_id::GPLL9;
    pub const GPLL10: u32 = gcc_clk_id::GPLL10;
    pub const GPLL11: u32 = gcc_clk_id::GPLL11;
}

/// Set GCC base address (called from gcc_sm6375 probe)
pub fn clock_set_gcc_base(base: usize) {
    *GCC_BASE.lock() = Some(base);
}

/// Check if a GCC clock is enabled
fn is_gcc_clk_enabled(clk_id: u32) -> bool {
    gcc_clk_is_enabled(clk_id)
}

/// Enable a GCC clock if not already enabled
pub fn ensure_gcc_clk_enabled(clk_id: u32) -> Result<(), DriverError> {
    if is_gcc_clk_enabled(clk_id) {
        return Ok(());
    }
    kprintln!("clock: enabling GCC clk {:#x}", clk_id);
    gcc_clk_enable(clk_id)
}

/// Verify and enable all critical GCC clocks
pub fn verify_clock_tree() -> Result<(), DriverError> {
    if GCC_BASE.lock().is_none() {
        return Err(DriverError::NotReady);
    }
    kprintln!("clock: verifying GCC clock tree...");

    // UFS clocks (critical for storage)
    for &id in &[
        clk_id::UFS_PHY_AXI, clk_id::UFS_PHY_AXI_SRC,
        clk_id::UFS_PHY_AHB, clk_id::UFS_PHY_ICE_CORE, clk_id::UFS_PHY_ICE_CORE_SRC,
        clk_id::UFS_PHY_UNIPRO_CORE, clk_id::UFS_PHY_UNIPRO_CORE_SRC,
        clk_id::UFS_PHY_RX_SYMBOL_0, clk_id::UFS_PHY_TX_SYMBOL_0,
        clk_id::UFS_PHY_PHY_AUX, clk_id::UFS_PHY_PHY_AUX_SRC,
        clk_id::UFS_MEM_CLKREF,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // GPU clocks (Adreno 619)
    for &id in &[
        clk_id::GPU_CFG_AHB, clk_id::GPU_GPLL0_SRC, clk_id::GPU_GPLL0_DIV_SRC,
        clk_id::GPU_MEMNOC_GFX, clk_id::GPU_SNOC_DVM_GFX, clk_id::GPU_THROTTLE_CORE,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // MDSS/DPU clocks (Display)
    for &id in &[
        clk_id::DISP_AHB, clk_id::DISP_GPLL0_SRC, clk_id::DISP_GPLL0_DIV_SRC,
        clk_id::DISP_HF_AXI, clk_id::DISP_THROTTLE_CORE, clk_id::DISP_XO,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // SPMI/QUPV3 clocks
    for &id in &[
        clk_id::QUPV3_WRAP0_CORE, clk_id::QUPV3_WRAP0_CORE_2X,
        clk_id::QUPV3_WRAP0_S0, clk_id::QUPV3_WRAP0_S0_SRC,
        clk_id::QUPV3_WRAP0_S1, clk_id::QUPV3_WRAP0_S1_SRC,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // UART clocks
    for &id in &[
        clk_id::UART_CORE, clk_id::UART_CORE_2X,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // SDCC (eMMC)
    for &id in &[
        clk_id::SDCC1_APPS, clk_id::SDCC1_APPS_SRC, clk_id::SDCC1_AHB,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // USB clocks
    for &id in &[
        clk_id::USB3_PRIM_MASTER, clk_id::USB3_PRIM_MASTER_SRC,
        clk_id::USB3_PRIM_PIPE, clk_id::USB3_PRIM_CLKREF,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    // Key PLLs
    for &id in &[
        clk_id::GPLL0, clk_id::GPLL0_OUT_EVEN, clk_id::GPLL0_OUT_ODD,
        clk_id::GPLL1, clk_id::GPLL3, clk_id::GPLL4, clk_id::GPLL5,
        clk_id::GPLL6, clk_id::GPLL6_OUT_EVEN, clk_id::GPLL7,
        clk_id::GPLL8, clk_id::GPLL9, clk_id::GPLL10, clk_id::GPLL11,
    ] {
        ensure_gcc_clk_enabled(id)?;
    }

    kprintln!("clock: GCC tree verified, all critical clocks enabled");
    Ok(())
}

/// Debug dump of GCC clock status
pub fn dump_clock_status() {
    let base = *GCC_BASE.lock();
    let Some(base) = base else { return; };

    kprintln!("clock: GCC status dump (base={:#x}):", base);
    // Dump first 16 enable/status registers (covers 512 clocks)
    for reg_idx in 0..16 {
        let ena = unsafe { core::ptr::read_volatile((base + gcc_clk_id::GCC_QUPV3_WRAP0_CORE_CLK as usize * 4 + reg_idx * 4) as *const u32) };
        // Note: actual register layout is complex, just dump a few known ones
        if reg_idx < 4 {
            kprintln!("  reg[{}] = {:#010x}", reg_idx, ena);
        }
    }
}