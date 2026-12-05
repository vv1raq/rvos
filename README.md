# rvos

**English** | [Русский](README.ru.md)

A standalone bare-metal microkernel for AArch64, written in Rust.

- `#![no_std]`, `#![no_main]`, **no external crates**, stable Rust.
- Does not depend on Android or Linux.
- Runs under QEMU (`virt` machine). Bring-up on a real phone, the Poco X4 Pro (Qualcomm SM6375, Snapdragon 695), is **in progress and not verified end to end**.

> **Warning:** booting on real hardware is experimental. Know how to recover your device before you try. The image is started with `fastboot boot`, so nothing is written to flash.

## Contents

- [Status](#status)
- [Quick start](#quick-start)
- [Make targets](#make-targets)
- [Real device (Poco X4 Pro)](#real-device-poco-x4-pro)
- [Architecture](#architecture)
- [System calls](#system-calls)
- [Drivers](#drivers)
- [UFS driver and storage boot](#ufs-driver-and-storage-boot)
- [Userspace and shell](#userspace-and-shell)
- [Limits](#limits)
- [Known gaps](#known-gaps)
- [Repository layout](#repository-layout)

## Status

| Area | Status |
| --- | --- |
| QEMU `virt` (EL1 and EL2) | Working |
| Userspace, IPC, scheduler, SMP, ext2 on virtio-blk | Working under QEMU |
| Graphical console (`ramfb` + virtio keyboard) | Working under QEMU |
| Real hardware (Poco X4 Pro, SM6375) | Bring-up in progress, **not verified** |
| UFS driver | Written, **untested on hardware**; ships in read-only dry-run mode |
| Adreno 619 GPU driver | Safe probe only (see [Drivers](#drivers)), **untested on hardware** |

Everything marked "untested on hardware" has only been exercised by self-tests under QEMU or by reading code against Linux sources and specifications.

## Quick start

Requirements:

- Rust (stable) with the bare-metal target and `llvm-tools`:

  ```sh
  rustup target add aarch64-unknown-none-softfloat
  rustup component add llvm-tools
  ```
- `make`
- `qemu-system-aarch64`
- `mkfs.ext2` from `e2fsprogs` (creates the test disk)
- `mkbootimg` (only for `bootimg` / `bootimg-qemu`)
- A display for `make run-gui` (on WSL, WSLg)

Build and run:

```sh
make run        # serial console in your terminal
make run-gui    # QEMU window: framebuffer console + keyboard
```

`rust-toolchain.toml` pins the `stable` channel with the target and component above. The Makefile puts `~/.cargo/bin` first in `PATH` so rustup's `cargo` is used instead of a system one that lacks the bare-metal target (this matters on WSL).

On boot the kernel runs its self-tests, starts `init` (PID 1), which runs a userspace acceptance test (`stage 8 OK` on success) and then starts the shell `rvsh`.

## Make targets

| Target | What it does |
| --- | --- |
| `make build` | Creates `ext2.img` if missing, builds `user/`, builds the kernel, converts the ELF to the raw image `kernel.bin` |
| `make initramfs` | Builds `initramfs.cpio` (compiles and runs `make_initramfs.rs` on the host) |
| `make run` | QEMU `virt`, GICv3, 8 CPUs, 512 MiB, EL1, serial on stdio |
| `make run-gui` | Same, plus `ramfb` and `virtio-keyboard-device` |
| `make run-el2` | Same as `run`, with `virtualization=on`, to test the EL2 → EL1 drop |
| `make run-dtb` | QEMU with `fake_sm6375.dtb` (4 CPUs). Generate the DTB first with `python3 gen_fake_dtb.py` (the Makefile does not do it for you) |
| `make bootimg` | Builds `boot.img` (header v4, base `0x80000000`, kernel offset `0x80000`) for the Poco X4 Pro |
| `make bootimg-qemu` | Builds `boot-qemu.img` (header v4, base `0x40000000`) |
| `make clean-disk` | Deletes `ext2.img` (and a legacy `fat32.img`); the next `make build` formats a fresh one |

Notes:

- `ext2.img` is a 64 MiB image made with `mkfs.ext2 -b 1024 -I 256 -L VV1RAOS`. It is **not** recreated while the file exists, so data written by the kernel survives between runs.
- The kernel crate is named `mk`; the ELF is `target/aarch64-unknown-none-softfloat/release/mk`.
- Release profile: `opt-level = "s"`, LTO, `codegen-units = 1`, `panic = "abort"`. Frame pointers are forced on (used by the backtrace).

## Real device (Poco X4 Pro)

- DDR starts at `0x80000000`. The kernel loads at `0x80080000`: the arm64 image header sets `text_offset = 0x80000`.
- The linker script defaults to `0x40080000` (QEMU `virt`). Override it with `LOAD_BASE`, which must be a multiple of 2 MiB plus `0x80000`:

  ```sh
  LOAD_BASE=0x80080000 make bootimg
  fastboot boot boot.img
  ```
- The device tree comes from the device's `vendor_boot`, patched so that the console GENI UART node has `status = "okay"`.
- The UFS and UFS PHY nodes are `disabled` in the stock DTB; the bootloader or a patched DTB must enable them (see [UFS](#ufs-driver-and-storage-boot)).
- The console is the GENI serial engine at `0x4c8c000` (`/soc/qcom,qup_uart@4c8c000`). Boot stages can also be signalled with the PMIC vibration motor when no console is available.

## Obtaining Firmware Blobs

The Adreno 619 GPU driver and some other drivers require proprietary firmware blobs (`a619_gmu.bin`, `a619_zap.mdt`, etc.). **These blobs are proprietary Qualcomm binaries and cannot be distributed in this repository.** You must obtain them from your device's stock firmware.

### From Stock Firmware (Recommended)

1. Download the stock firmware for your device (Poco X4 Pro / SM6375) from [xiaomifirmwareupdater.com](https://xiaomifirmwareupdater.com) or the official Xiaomi source.

2. Extract the `super.img` and unpack the logical partitions:
   ```sh
   simg2img super.img super.raw.img
   python3 lpunpack.py super.raw.img output/
   ```

3. Extract the required blobs from `vendor_a.img`:
   ```sh
   # Create target directory
   mkdir -p initramfs/lib/firmware/qcom/

   # Extract GPU firmware
   debugfs -R 'dump /firmware/a619_gmu.bin /tmp/a619_gmu.bin' output/vendor_a.img
   debugfs -R 'dump /firmware/a619_zap.mdt /tmp/a619_zap.mdt' output/vendor_a.img
   debugfs -R 'dump /firmware/a619_zap.b00 /tmp/a619_zap.b00' output/vendor_a.img
   debugfs -R 'dump /firmware/a619_zap.b01 /tmp/a619_zap.b01' output/vendor_a.img
   debugfs -R 'dump /firmware/a619_zap.b02 /tmp/a619_zap.b02' output/vendor_a.img
   debugfs -R 'dump /firmware/a619_zap.elf /tmp/a619_zap.elf' output/vendor_a.img

   # Copy to initramfs tree
   cp /tmp/a619_gmu.bin /tmp/a619_zap.* initramfs/lib/firmware/qcom/
   ```

4. Build the initramfs with the firmware included:
   ```sh
   make initramfs
   make build
   ```

### From Linux Firmware Repository (Alternative)

Sometimes Qualcomm firmware appears in the upstream linux-firmware repository:
```sh
git clone https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git
# Look for: qcom/a619_gmu.bin, qcom/a619_zap.mdt, etc.
cp linux-firmware/qcom/a619_gmu.bin initramfs/lib/firmware/qcom/
cp linux-firmware/qcom/a619_zap.* initramfs/lib/firmware/qcom/
```

### What Happens Without Firmware

If the firmware blobs are not present in `initramfs.cpio`:
- The Adreno GPU driver will complete probe with clocks/power enabled
- GMU firmware will not be loaded; the GPU will not be fully operational
- The system will still boot to the shell (`rvsh`) and all other subsystems (UFS, IPC, scheduler, etc.) will work

The kernel logs will show:
```
adreno: GMU firmware load skipped: NotSupported
adreno: probe ok (clocks+power on; CP/GMU firmware not started)
```

> **Note:** The firmware blobs are **not** tracked in git (see `.gitignore`). Each developer must extract them from their own device's stock firmware.

## Architecture

### Boot

`src/boot.S`:

1. Masks all exceptions and checks the exception level. EL2 is dropped to EL1 (`HCR_EL2.RW = 1`, counter access enabled, GICv3 system registers enabled); EL1 is used directly. The MPIDR check is skipped on purpose: SM6375's CPU0 has `Aff1 = 1`.
2. At EL1: MMU and caches off, stack set, `VBAR_EL1` installed, FP/SIMD enabled, BSS cleared, then `kernel_main(dtb)`.
3. Secondary cores enter at `secondary_entry` via PSCI `CPU_ON`, repeat the EL2 → EL1 drop, take a 32 KiB stack from `__secondary_stacks` (8 slots) and call `secondary_main`.

`kernel_main` (`src/main.rs`) runs these steps in order:

1. Boot-CPU init, DTB parse, APSS watchdog off (if the DTB has a watchdog node).
2. Platform driver registration (`register_all_drivers`), consoles up (PL011 and/or GENI), `ramfb` init when running on QEMU.
3. Physical memory manager, MMU on, PMM self-test.
4. Shared memory, ports, IPC.
5. Platform device population and driver probing.
6. virtio-blk, ext2 mount, virtio keyboard.
7. initramfs: UFS ESP first, then the DTB `/chosen` ramdisk.
8. TLMM pinmux, clock status dump.
9. GICv3 and SGI self-test, Generic Timer at 100 Hz, scheduler.
10. SMP bring-up and self-test.
11. Spawn `init` (PID 1) and start the scheduler.

Fatal setup errors (invalid DTB, no RAM, no GICv3 node, `CNTFRQ_EL0 == 0`) are logged and the CPU halts.

### Memory

- 4 KiB granule, 48-bit VA, `TTBR0` only, identity-mapped kernel (VA == PA), 2 MiB blocks where possible.
- The kernel image is mapped W^X: text is read-execute, rodata read-only, data and BSS read-write and non-executable. All RAM is Normal write-back and non-executable.
- Everything below the first RAM bank is mapped as Device-nGnRnE. Regions the DTB marks `no-map` are unmapped, unless they overlap the kernel image. Device regions found later by the platform layer are mapped with `map_device_identity`.
- PMM: a bump pointer over the main RAM range plus a free list. It skips up to 256 reserved ranges. Pages are zeroed on allocation; `alloc_contiguous` serves large buffers such as the initramfs.
- Each process has its own L0 table, a copy of the kernel L1 table and an 8-bit ASID (1 to 255; 0 is the kernel). ASIDs are reused after 255 address spaces.

### Processes

A process gets a 1 GiB user window starting at `USER_BASE = 0x40_0000_0000`:

| Range (offset from `USER_BASE`) | Use |
| --- | --- |
| `0x1000` and up | ELF image (`ET_EXEC`, AArch64; the user crate links at `0x4000001000`) |
| below `0x80000` | Main-thread stack, 16 pages, top at `USER_BASE + 0x80000` |
| `0x10_0000` to `0x20_0000` | Shared-memory window (`SYS_SHM_MAP`) |
| `0x20_0000` to `0x1000_0000` | Anonymous memory: heap and thread stacks |

- A fault from EL0 inside the anonymous window is resolved by demand paging. Any other fault kills the process with exit code 255.
- `copy_from_user` / `copy_to_user` walk the process page tables instead of dereferencing user addresses.
- Pages owned by a process carry software bit 55 and are freed when the address space is destroyed.
- A finished child stays a zombie until its parent calls `wait`; orphans are reaped automatically.

### Scheduler and SMP

- Priorities 0 to 7, default 3. A process cannot raise a thread above its `max_prio`. A server handling a request inherits the client's priority.
- Time slice: 5 ticks (50 ms at 100 Hz). Each kernel thread has a 128 KiB kernel stack.
- Up to 8 CPUs (`MAX_CPUS = 8`, from the `cpu@` DTB nodes), started with PSCI `CPU_ON`. Per-CPU state, IPIs on SGI 2, one global scheduler lock.
- A context switch is two-step: the outgoing thread becomes `Switching` and only becomes `Ready` after its stack pointer is saved, so another core cannot pick it up early.

### Capabilities and IPC

- Kernel objects (endpoints, shared memory, MMIO, ports) live in one table of 256 entries with a type, an owner PID and a reference count.
- A process reaches an object only through a capability in its own table: an object ID plus rights (`SEND`, `RECV`, `MAP`, `GRANT`). Rights are checked on every syscall. A capability can be sent in a message only with `GRANT`; the receiver gets it without `GRANT`. When a process dies, capabilities to its objects are revoked and the objects destroyed.
- **Synchronous IPC** (endpoints, L4/seL4 style): `call` / `recv` / `reply`. A message is 4 words, up to 1024 bytes of data and at most one capability. The kernel fills in the sender PID. Waits end by timeout, `cancel` or peer death.
- **Asynchronous ports:** `port_send` (queue of 8, a full queue returns `ERR_AGAIN`), `port_notify` (signal with no payload), `port_recv`.
- **Futexes** key on the physical address of a 32-bit word, so they work across processes through shared memory.

### Exceptions

On a fault the kernel prints the vector, `ESR`, `ELR`, `FAR`, registers, a frame-pointer backtrace, stack words and the page-table walk of the faulting process, then halts. `emergency_write` bypasses the console lock for the exception and panic handlers.

## System calls

`svc #0` from EL0. The number is in `x8`, arguments in `x0` to `x4`; status comes back in `x0` (0 is success, otherwise an error code from `ipc.rs`), extra results in `x1` and up. IPC messages are passed as a 64-byte `UMsg` in process memory.

| Group | Calls (number) |
| --- | --- |
| Basic | `YIELD` (0), `WRITE` (1), `EXIT` (2), `GETPID` (3), `SLEEP` (4), `TICKS` (5), `GETTID` (18), `READ` (28), `WRITE_RAW` (41) |
| IPC | `CALL` (6), `RECV` (7), `REPLY` (8), `EP_CREATE` (13), `CANCEL` (21) |
| Memory | `SHM_MAP` (9), `SHM_CREATE` (12), `MAP_ANON` (14), `UNMAP` (15) |
| Threads | `THREAD_CREATE` (16), `THREAD_EXIT` (17), `FUTEX_WAIT` (19), `FUTEX_WAKE` (20), `SET_PRIO` (22) |
| Capabilities | `CAP_DROP` (23) |
| Ports | `PORT_CREATE` (24), `PORT_SEND` (25), `PORT_RECV` (26), `PORT_NOTIFY` (27) |
| Filesystem | `FS_LIST` (29), `FS_READ` (30), `FS_WRITE` (31), `FS_MKDIR` (32), `FS_UNLINK` (33), `FS_STAT` (34), `FS_RENAME` (36), `FS_STATS` (42) |
| Processes | `SPAWN` (37), `WAIT` (38), `PROC_LIST` (47), `KILL` (48) |
| Statistics | `MEM_STATS` (39), `KSTATS` (40), `CPU_STATS` (46) |
| GPT | `GPT_LIST` (43), `GPT_FIND_BY_TYPE` (44), `GPT_FIND_BY_NAME` (45) |

`EXIT` ends the whole process, `THREAD_EXIT` only the calling thread. `WRITE` prefixes output with the PID; `WRITE_RAW` does not (used by the shell). Numbers 10, 11, 35 are unused.

## Drivers

Drivers describe themselves with a `Driver` (name, up to 8 `compatible` strings, `probe`). `register_all_drivers()` in `src/drivers/mod.rs` registers them explicitly before the DTB is populated.

- **Population:** only DTB nodes whose `compatible` matches a registered driver become platform devices (registry limits: 32 drivers, 64 devices).
- **MMIO:** before `probe`, every memory resource of the device is identity-mapped as device memory.
- **Probe order:** the order of nodes in the DTB. A probe may return `DriverError::Defer`; `platform_probe_all` then repeats passes while they make progress and marks whatever is still deferred as failed. `dependency_state(compat)` reports a dependency as `Ready`, `Pending` or `Absent`. Today only the UFS driver uses this (it waits for GCC and the Apps SMMU); the other drivers rely on DTB node order. A failed probe is logged and the device is marked failed.

| Driver | Platform | Purpose |
| --- | --- | --- |
| `pl011_drv`, `gic_v3_drv`, `timer_drv`, `virtio_mmio_drv` | QEMU `virt` | UART, GICv3, Generic Timer, virtio-mmio |
| `geni_uart`, `msm_uart` | SM6375 | GENI SE UART console (TX + RX, 8N1); `msm_uart` is the legacy UARTDM driver, not used on this SoC. RX implemented via `getc()` polling RX FIFO; hardware self-test in `early_init()` disables the driver on QEMU (no real GENI hardware) |
| `gcc_sm6375`, `clock_verify` | SM6375 | Global clock controller; clock-tree status dump |
| `spmi`, `pmic_sm6375`, `vibro` | SM6375 | SPMI bus, PMIC, vibration-motor boot indicator |
| `pinmux` | SM6375 | TLMM pin configuration for the console UART |
| `smmu` | SM6375 | Apps SMMU stream-ID bypass |
| `ufs`, `ufs_phy_qmp_v4`, `gpt` | SM6375 | UFS host controller, QMP v4 PHY tables, GPT parser |
| `adreno` | SM6375 | Adreno 619 GPU, safe-probe MVP: GDSC/clock bring-up only; the CP ring buffer and GMU firmware are not started |

Other kernel-side devices: virtio-blk (polled, virtio v1/v2) with ext2, `ramfb` through fw_cfg DMA (1024x768 XRGB8888, 8x16 font, ANSI `2J`/`H`/`K` and SGR colours), and a virtio keyboard (US layout, Shift, CapsLock).

## UFS driver and storage boot

> **Status: not verified on hardware.** UFSHCI structures (UTRD, UPIU, PRDT) were written against UFSHCI 3.0 and Linux `ufshci.h` / `ufs.h` and have not been checked on a device.

**Default mode is a dry run.** `UFS_DRY_RUN = true` in `src/drivers/ufs.rs`: the driver reads `HCE`, `HCS.DP`, `HCS.UCRDY` and `IS`, prints them, writes nothing to the controller and leaves `READY = false`. Because of that, the initramfs is loaded from the DTB `/chosen` ramdisk, not from UFS.

With `UFS_DRY_RUN = false`:

- **Takeover (preferred):** if the bootloader already brought UFS up (`HCE = 1`, `HCS.DP = 1`), the kernel does not touch the PHY, `HCE` or the link. It stops the bootloader's request lists and installs its own.
- **Full init** (`FORCE_FULL_INIT = true`, or the controller is not up): PHY init from QMP v4 tables (`ufs_phy_qmp_v4.rs`), `HCE` cycle, `DME_LINKSTARTUP` (3 attempts). Untested.
- Then: `NOP OUT`, `fDeviceInit`, `TEST UNIT READY`, `READ CAPACITY(10)`, `gpt_init()`.

Safety nets:

- Every UFSHCI operation has a 100 ms watchdog (`HC_OP_TIMEOUT_US`) and returns `DriverError::Timeout` instead of hanging.
- On `OCS != 0`, a fatal error or a timeout the driver hex-dumps the UTRD, Command UPIU and Response UPIU.
- `UFS_SIMULATE_HANG = true` emulates an unresponsive controller. Synthetic self-tests (`ufs: dry-run selftest OK`, `ufs: timeout selftest OK`) run without hardware.

Design limits: LUN 0 only; one request slot polled on the doorbell; a static 16 KiB DMA buffer (reads are chunked); identity-mapped cacheable buffers with `dc civac` around DMA; 32-bit LBAs for `READ(10)` and `READ CAPACITY(10)`.

Block API: `ufs_read_sectors(lba, count, buf)`, `ufs_write_sectors(...)` (SCSI `WRITE(10)`, implemented, untested), `ufs_get_capacity()`, `ufs_block_size()`. `ufs_read_sectors` returns `NotReady` before a successful probe and `InvalidArg` for `count == 0`, a too-small buffer or a range past the end.

**GPT** (`src/drivers/gpt.rs`): reads the header at LBA 1 (a header CRC mismatch is only logged), requires 128-byte entries, and can look up partitions by type GUID or by name and find the EFI System Partition.

**initramfs source order** (`src/initramfs.rs`): (1) UFS ESP, checked by the `070701` cpio magic, only when UFS is ready; (2) DTB `/chosen` (`linux,initrd-start` / `linux,initrd-end`), copied into contiguous PMM memory. The archive is cpio `newc`; gzip is accepted only when the deflate stream uses stored (uncompressed) blocks. Up to 32 files, names up to 63 bytes, 64 MiB uncompressed limit. `spawn` looks for `bin/<name>`, then `<name>`, then `sbin/<name>`.

Device tree nodes the bootloader must enable (both are `disabled` in the stock DTB):

```
ufshc@4804000 {
    compatible = "qcom,ufshc";
    reg = <0x4804000 0x3000>;
    status = "okay";
};
ufsphy_mem@4807000 {
    compatible = "qcom,ufs-phy-qmp-v4";
    reg = <0x4807000 0xddc>;
    status = "okay";
};
```

The driver matches `qcom,ufshc` and `qcom,ufs-qcom`, enables the `core`, `bus` and `phy` clocks through GCC (failures are non-fatal) and requests SMMU bypass for the controller's stream ID before any DMA. If the DTB lacks a PHY resource, it defaults to `0x4807000`.

## Userspace and shell

`user/` is an independent crate (`vv1raos-user`) that produces the programs packed into the initramfs: `init`, `shell`, `selftest`, `leaker`.

- **`init`** (PID 1): runs `selftest` (threads, anonymous memory, big IPC with capability transfer, timeouts, cancel, priorities), then three rounds of `leaker` to check that memory is fully reclaimed, prints `stage 8 OK` or `stage 8 FAIL`, then starts the shell.
- **`rvsh` shell:** line editor (arrows, Home/End, Delete, Ctrl-A/E/U/K/L), 16-entry history, Tab completion, coloured prompt.
  - Files: `ls` (`-l`, sorted, coloured), `ll`, `cd`, `pwd`, `cat`, `write`, `append`, `touch`, `mkdir`, `rmdir`, `rm`, `cp`, `mv`, `stat`, `tree`, `df`
  - System: `ps`, `run <name> [a0] [a1]` (foreground), `spawn` (background), `kill <pid>`, `free`, `uptime`, `uname`, `sleep`, `kstats`, `gpt`, `fastfetch` (alias `neofetch`)
  - Misc: `help`, `echo`, `clear`, `history`, `exit`

### Filesystem (ext2)

`src/fs.rs` is a small ext2 (rev 1) implementation over polled virtio-blk. It mounts the first block device at boot.

- Supported: 1 to 4 KiB blocks, classic group descriptors, direct and single-indirect blocks, `filetype` directory entries; path lookup, read, create/truncate, `mkdir`, `unlink` of files and empty directories, `rename` (a moved directory gets its `..` updated).
- Not supported: double/triple indirect blocks, `dir_index` (htree) lookup, extents, xattrs, journaling. Features such as `dir_index`, `sparse_super` and `resize_inode` created by `mkfs.ext2` are safe to leave enabled.
- Limits: names up to 31 bytes, paths up to 128 bytes, files up to 64 KiB.

## Limits

These are the values actually enforced by the code.

| Limit | Value | Where |
| --- | --- | --- |
| Processes | 8 | `proc.rs` |
| Threads per process | 8 | `proc.rs` |
| Capabilities per process | 16 | `proc.rs` |
| Mappings per process | 32 | `proc.rs` |
| Kernel threads (scheduler slots) | 32 | `sched.rs` |
| Kernel objects | 256 | `obj.rs` |
| Endpoints / send-queue depth | 16 / 8 | `ipc.rs` |
| Ports / queue depth | 16 / 8 | `port.rs` |
| Shared-memory objects / pages each | 64 / 64 | `shm.rs` |
| CPUs | 8 | `smp.rs` |
| Platform drivers / devices | 32 / 64 | `platform.rs` |
| PMM reserved ranges | 256 | `pmm.rs` |

`src/config.rs` also defines a `limits` module with larger numbers (for example `MAX_PROCS = 64`), but only `KERNEL_STACK_PAGES` (32 pages = 128 KiB) is used from it. Changing the other values there has no effect.

## Known gaps

- Real-hardware boot is unverified; UFS, GENI RX and Adreno are untested on a device.
- Deferred probe exists, but only UFS uses it; SPMI, PMIC and the rest do not declare their dependencies.
- No keyboard on the phone: input there is UART RX only.
- No compressed (deflate) initramfs; the whole initramfs is loaded into RAM.
- GPT lookup exists, but the initramfs path uses only the ESP.
- `make run-dtb` needs `fake_sm6375.dtb`, which is generated by `gen_fake_dtb.py` but not by the Makefile.
- `src/config.rs` limits are mostly unused (see [Limits](#limits)).

## Repository layout

| Path | Description |
| --- | --- |
| `Cargo.toml`, `rust-toolchain.toml`, `.cargo/config.toml` | Kernel crate `mk`, toolchain pin, target and frame-pointer flags |
| `src/main.rs` | `kernel_main`, exception and panic handlers |
| `src/boot.S` | Entry, arm64 image header, EL2 → EL1, vectors, secondary entry |
| `linker.ld`, `build.rs` | Linker script (`.init_array` collected explicitly), `LOAD_BASE` handling |
| `src/fdt.rs`, `src/platform.rs` | DTB parser; platform device model and probing |
| `src/mmu.rs`, `src/pmm.rs`, `src/mem.rs`, `src/aspace.rs` | Page tables, physical allocator, address spaces |
| `src/sched.rs`, `src/smp.rs`, `src/proc.rs`, `src/sync.rs` | Scheduler, SMP, processes, locks |
| `src/syscall.rs`, `src/ipc.rs`, `src/port.rs`, `src/shm.rs`, `src/obj.rs`, `src/elf.rs` | Syscalls, IPC, ports, shared memory, capabilities and objects, ELF loader |
| `src/gic.rs`, `src/irq.rs`, `src/timer.rs`, `src/wdt.rs` | Interrupts, timer, watchdog |
| `src/console.rs`, `src/uart.rs`, `src/fb.rs`, `src/fwcfg.rs`, `src/font8x16.rs`, `src/virtio_input.rs` | Consoles, `ramfb`, virtio keyboard |
| `src/fs.rs`, `src/virtio_blk.rs`, `src/initramfs.rs` | ext2, virtio-blk, cpio initramfs |
| `src/config.rs` | Limits module (mostly unused) |
| `src/drivers/` | Platform drivers (see [Drivers](#drivers)) |
| `user/` | Userspace crate: `init`, `shell`, `selftest`, syscall wrappers |
| `make_initramfs.rs` | Host tool that builds the cpio initramfs |
| `gen_fake_dtb.py` | Generates `fake_sm6375.dtb` (SM6375-shaped device tree for QEMU `virt`) for `make run-dtb` |
| `Makefile` | Build, run and boot-image targets |

## References

- [JEDEC UFS v3.1 (JESD220D)](https://www.jedec.org/standards-documents/docs/jesd220d)
- Linux `drivers/ufs/host/ufs-qcom.c` and `drivers/phy/qualcomm/phy-qcom-qmp-ufs.c`
- Linux `drivers/tty/serial/qcom_geni_serial.c`

## License

MIT. See [LICENSE](LICENSE).
