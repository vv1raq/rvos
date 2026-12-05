# Contributing to rvos

Thank you for your interest in contributing to rvos! This document outlines the contribution process, coding standards, and development workflow.

## Code of Conduct

- Be respectful and constructive in all interactions.
- Focus on technical merit; personal attacks are not tolerated.
- Help newcomers understand the codebase; documentation patches are as valuable as code.

## Getting Started

### Prerequisites

- **Rust (stable)** with the bare-metal target and `llvm-tools`:
  ```sh
  rustup target add aarch64-unknown-none-softfloat
  rustup component add llvm-tools
  ```
- `make`
- `qemu-system-aarch64` (for `run`, `run-gui`, `run-dtb`)
- `mkfs.ext2` from `e2fsprogs` (creates the test disk)
- `mkbootimg` (only for `bootimg` / `bootimg-qemu`)
- A display for `make run-gui` (on WSL, WSLg)

The `rust-toolchain.toml` pins the `stable` channel with the target and component above. The Makefile puts `~/.cargo/bin` first in `PATH` so rustup's `cargo` is used instead of a system one that lacks the bare-metal target (this matters on WSL).

### Build and Test

```sh
make build      # Creates ext2.img, builds user/, builds kernel → kernel.bin
make initramfs  # Builds initramfs.cpio (runs make_initramfs.rs on host)
make run        # QEMU virt, serial console on stdio
make run-gui    # QEMU with ramfb + virtio keyboard
make run-dtb    # QEMU with fake_sm6375.dtb (4 CPUs, requires python3 gen_fake_dtb.py)
make bootimg    # Creates boot.img for Poco X4 Pro (requires LOAD_BASE=0x80080000)
```

Run `make` to see all available targets.

### Quick Sanity Checks

Before submitting a PR, ensure:

```sh
cargo check --release        # Compiles without linking
cargo clippy --release       # Lints (no new warnings)
cargo fmt --check            # Formatting
make build                    # Full build + initramfs + bootimg
make run                      # Boots QEMU to rvsh prompt
```

## Project Layout

```
src/
  boot.S              # Entry, EL2→EL1 drop, vector table, secondary core entry
  main.rs             # kernel_main, stages 0–8, exception/panic handlers
  linker.ld           # Linker script, __load_base for device/hardware override
  fdt.rs              # Device tree parser (no-std, minimal)
  mmu.rs              # Page tables, 4 KiB granule, 48-bit VA, identity map
  pmm.rs              # Physical memory manager (bump + free list)
  sched.rs            # Priority scheduler, SMP, preemption on EL0 return
  proc.rs             # Processes, address spaces, ELF loader, demand paging
  syscall.rs          # svc #0 dispatcher, IPC, futex, capabilities
  ipc.rs              # Endpoints, ports, futexes, capability transfer
  console.rs          # PL011 (QEMU) + GENI UART (phone) dual console
  geni_uart.rs        # GENI SE UART driver with hardware self-test
  drivers/
    gcc_sm6375.rs     # SM6375 clock controller (PLL, RCG, GDSC, CBCR)
    adreno.rs         # Adreno 619 GPU driver (GMU firmware, HFI, OOB)
    ufs.rs            # UFSHCI 3.x driver (dry-run, watchdogs, hex dumps)
    clock_verify.rs   # Critical clock tree verification
    geni_uart.rs      # GENI SE UART driver (early console)
    ...               # Other SM6375 drivers (SPMI, PMIC, SMMU, etc.)
  fs.rs               # ext2 over virtio-blk
  sync.rs             # SpinLock, IrqGuard, Atomic, Once
  ...
```

The kernel crate is named `mk` (target `aarch64-unknown-none-softfloat`), compiled with `opt-level = "s"`, LTO, `codegen-units = 1`, `panic = "abort"`.

## Development Workflow

### Branching

- `main` is the only long-lived branch.
- Feature work happens in short-lived branches (`feat/...`, `fix/...`, `refactor/...`).
- Rebase onto `main` before opening a PR; avoid merge commits.

### Commits

- Write clear, imperative commit messages:
  ```
  area: short summary (≤ 72 chars)

  Longer explanation if needed. Why this change? What problem does it solve?
  Reference: issue #N or link to spec.
  ```
- Keep commits focused; one logical change per commit.
- Squash fixup commits before merging.

### Pull Requests

1. Open PR against `main`.
2. CI runs: `cargo check`, `clippy`, `fmt`, `make build`, `make run` (QEMU boot).
3. At least one maintainer review required.
4. All checks must pass; no warnings introduced.
5. Merge with "Squash and merge" (or rebase + fast-forward).

### Coding Standards

- **Rust edition 2021**, `#![no_std]`, `#![no_main]`.
- No external crates (except `core`, `compiler_builtins`).
- Use `core::sync::atomic` for atomics; `SpinLock` / `IrqGuard` for locks.
- All `unsafe` blocks must have a comment explaining why they are safe.
- Prefer `Result<T, DriverError>` over panicking in driver code.
- Prefer `kprintln!` for logging; `emergency_write` for early boot.
- Keep lines ≤ 100 chars; run `cargo fmt` before committing.
- Public APIs must have doc comments (`///`).

### Unsafe Guidelines

- Isolate `unsafe` to small, well-documented blocks.
- For MMIO: use `rd(base, off)` / `wr(base, off, val)` helpers.
- For `core::ptr::read_volatile` / `write_volatile`: comment why the address is valid.
- For assembly: use `asm!` with explicit `options(nomem, nostack, preserves_flags)`.
- Document invariants (e.g., "base is identity-mapped, device powered").

### Testing

- **Unit-like tests**: Run on host via `cargo test` (limited; no-std).
- **Integration**: `make run` boots QEMU to shell; run selftest (`stage 8 OK`).
- **Hardware**: `LOAD_BASE=0x80080000 make bootimg && fastboot boot boot.img` on Poco X4 Pro.
- New drivers: add a `*_selftest()` function (like `adreno::simulate_hang_selftest()`) callable from QEMU.

### Adding a New Driver

1. Create `src/drivers/your_driver.rs`.
2. Implement `probe(dev: &PlatformDevice) -> Result<(), DriverError>`.
3. Register in `src/drivers/mod.rs`:
   ```rust
   pub mod your_driver;
   your_driver::register_driver()?;
   ```
3. Add compatible string to `Driver::compatible`.
4. Add DTB node to `gen_fake_dtb.py` for QEMU testing (if applicable).
5. Add self-test function (`fn your_driver_selftest()`) for QEMU verification.
6. Document in `README.md` under **Drivers** section.

### Working with Proprietary Firmware Blobs

Some drivers (Adreno GPU, UFS PHY, etc.) require proprietary firmware blobs that **cannot be committed to the repository**. When adding such a driver:

1. **Document the required blobs** in the driver's documentation and in `README.md` under "Obtaining Firmware Blobs".
2. **Design the driver to gracefully degrade** if firmware is missing (log a warning, continue with reduced functionality).
3. **Use `initramfs::find()`** to locate blobs in the initramfs at runtime.
4. **Add a `*_selftest()`** that works both with and without firmware (on QEMU it should skip hardware-dependent parts).

The `initramfs/` directory is in `.gitignore`. Contributors must obtain blobs from their device's stock firmware (see "Obtaining Firmware Blobs" in README).

### Documentation

- Update `README.md` (and `README.ru.md`) for user-facing changes.
- Update inline docs for modified public APIs.
- For new subsystems, add a section to `README.md` under **Architecture** or **Drivers**.

## Reporting Issues

- Use GitHub Issues.
- Include: `rustc --version`, `qemu-system-aarch64 --version`, host OS.
- For hardware: device model, bootloader version, DTB source.
- Minimal reproduction steps or log snippet.

## License

By contributing, you agree that your contributions will be licensed under the same terms as the project (see `LICENSE` or `COPYING`).

---

**Thank you for contributing to rvos!** Your work helps build a robust, educational bare-metal Rust kernel for ARM64.