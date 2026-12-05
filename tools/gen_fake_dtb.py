#!/usr/bin/env python3
"""Generate fake_sm6375.dtb: a device tree shaped like the Poco X4 Pro (SM6375)
one, but runnable under QEMU `virt`.  Used by `make run-dtb` to rehearse the
phone boot path (GENI console, watchdog, GCC / SPMI / UFS with runtime MMIO
mapping, no-map reserved memory) without hardware.

Pure Python 3, no dependencies (no `dtc` needed).

    python3 gen_fake_dtb.py                      # writes fake_sm6375.dtb
    python3 gen_fake_dtb.py --dts                # also prints the tree as DTS
    python3 gen_fake_dtb.py --enable tlmm,pmic   # add optional SM6375 nodes
    python3 gen_fake_dtb.py --list               # list switchable components

Two groups of nodes
-------------------
* QEMU `virt` hardware (must stay at QEMU's addresses or the machine will not
  work): memory, cpus, psci, timer, GICv3, PL011, fw_cfg, virtio-mmio.
* SM6375-shaped SoC nodes under /soc, at the real Blair addresses the kernel
  expects (pinmux.rs, gcc_sm6375.rs, ufs.rs, geni_uart.rs, smmu.rs ...).
  QEMU does not emulate these blocks; accesses land in whatever QEMU maps
  there, which is the point of the rehearsal: the probe and error paths run,
  the hardware does not answer.

What the kernel parser (src/fdt.rs) needs, and this script provides
-------------------------------------------------------------------
* #address-cells / #size-cells defaults are (2, 1) per node and are inherited
  from the parent only through explicit properties, so every bus node here
  states them.
* `timer`: four <type num flags> triples; the kernel uses the second one.
* `gic`: two reg entries (distributor, redistributor).
* `cpu@N`: reg = MPIDR (QEMU virt: linear, Aff0 = N), enable-method = "psci".
* /reserved-memory children are reserved whole; `no-map` ones are unmapped.
* Platform devices are created only for enabled nodes whose `compatible`
  matches a registered driver (see DRIVER_COMPATS below).

Known limitation of the kernel, reproduced on purpose: fdt.rs reads the
`clocks` property as a flat list of phandles, while a real DTB stores
<&gcc CLK_ID> pairs.  This script therefore emits no `clocks` properties, so
the clock-enable path is skipped instead of being fed wrong IDs.
"""

import argparse
import struct
import sys

FDT_MAGIC = 0xD00DFEED
FDT_BEGIN_NODE, FDT_END_NODE, FDT_PROP, FDT_NOP, FDT_END = 1, 2, 3, 4, 9

# Phandles
PH_GIC, PH_GCC, PH_SMMU = 1, 2, 3

# Components that can be switched with --enable / --disable.
# name: (enabled by default, description)
COMPONENTS = {
    "geni": (True, "GENI SE UART console, /soc/qcom,qup_uart@4c8c000"),
    "wdt": (True, "APSS watchdog (qcom,msm-watchdog)"),
    "gcc": (True, "Global clock controller @0x1400000"),
    "spmi": (True, "SPMI PMIC arbiter @0x1c40000"),
    "ufs": (True, "UFS host controller @0x4804000 and PHY @0x4807000"),
    "tlmm": (False, "TLMM pin controller @0x400000"),
    "pmic": (False, "PMIC on SPMI (needs spmi)"),
    "smmu": (False, "Apps SMMU (qsmmu-v500) @0xc600000"),
    "adreno": (False, "Adreno 619 GPU @0x5000000"),
}

# Compatible strings of every registered platform driver (src/drivers/*.rs).
DRIVER_COMPATS = {
    "qcom,blair-gccsyscon": "gcc-blair",
    "qcom,gcc-sm6375": "gcc-blair",
    "qcom,spmi-pmic-arb": "spmi-pmic-arb",
    "qcom,spmi-geni": "spmi-pmic-arb",
    "qcom,qsmmu-v500": "smmu-qcom-v500",
    "qcom,pmi8998": "pmic-sm6375",
    "qcom,pmi8999": "pmic-sm6375",
    "qcom,pmic-sm6375": "pmic-sm6375",
    "qcom,msm-geni-serial-hs": "msm_uart",
    "qcom,msm-uart": "msm_uart",
    "qcom,msm-serial": "msm_uart",
    "qcom,ufshc": "ufs",
    "qcom,ufs-qcom": "ufs",
    "qcom,adreno-619.0": "adreno-619",
    "qcom,adreno-619": "adreno-619",
    "qcom,adreno": "adreno-619",
    "arm,pl011": "pl011",
    "arm,gic-v3": "gic-v3",
    "arm,armv8-timer": "armv8-timer",
    "virtio,mmio": "virtio-mmio",
}


# --------------------------------------------------------------------------
# Minimal FDT model, writer, reader
# --------------------------------------------------------------------------

class Node:
    def __init__(self, name):
        self.name = name
        self.props = []      # list of (name, bytes)
        self.children = []

    def prop(self, name, value=b""):
        self.props.append((name, value))
        return self

    def add(self, node):
        self.children.append(node)
        return node

    def get(self, name):
        for n, v in self.props:
            if n == name:
                return v
        return None


def cells(*values):
    """Big-endian 32-bit cells. A value >= 2**32 is split into two cells."""
    out = b""
    for v in values:
        if v >= 1 << 32:
            out += struct.pack(">II", v >> 32, v & 0xFFFFFFFF)
        else:
            out += struct.pack(">I", v)
    return out


def c64(v):
    """Always two cells (high, low)."""
    return struct.pack(">II", v >> 32, v & 0xFFFFFFFF)


def strs(*items):
    return b"".join(s.encode() + b"\0" for s in items)


def pad4(n):
    return (n + 3) & ~3


def build_blob(root):
    strings = bytearray()
    offsets = {}

    def stroff(name):
        if name not in offsets:
            offsets[name] = len(strings)
            strings.extend(name.encode() + b"\0")
        return offsets[name]

    struct_block = bytearray()

    def emit(node):
        name = node.name.encode() + b"\0"
        struct_block.extend(struct.pack(">I", FDT_BEGIN_NODE))
        struct_block.extend(name + b"\0" * (pad4(len(name)) - len(name)))
        for pname, value in node.props:
            struct_block.extend(struct.pack(">III", FDT_PROP, len(value), stroff(pname)))
            struct_block.extend(value + b"\0" * (pad4(len(value)) - len(value)))
        for child in node.children:
            emit(child)
        struct_block.extend(struct.pack(">I", FDT_END_NODE))

    emit(root)
    struct_block.extend(struct.pack(">I", FDT_END))

    header_size = 40
    rsvmap = b"\0" * 16                       # single terminating entry
    off_rsv = header_size                      # 40, 8-byte aligned
    off_struct = off_rsv + len(rsvmap)
    off_strings = off_struct + len(struct_block)
    total = pad4(off_strings + len(strings))

    header = struct.pack(
        ">10I",
        FDT_MAGIC, total, off_struct, off_strings, off_rsv,
        17, 16, 0, len(strings), len(struct_block),
    )
    blob = bytearray(header + rsvmap + bytes(struct_block) + bytes(strings))
    blob.extend(b"\0" * (total - len(blob)))
    return bytes(blob)


def parse_blob(blob):
    (magic, total, off_struct, off_strings, _rsv, _ver, _lc, _boot,
     sz_strings, sz_struct) = struct.unpack(">10I", blob[:40])
    if magic != FDT_MAGIC:
        raise ValueError("bad FDT magic")
    if total != len(blob):
        raise ValueError("totalsize %d != file size %d" % (total, len(blob)))
    strings = blob[off_strings:off_strings + sz_strings]
    p, end = off_struct, off_struct + sz_struct
    root, stack = None, []
    while p < end:
        (tok,) = struct.unpack(">I", blob[p:p + 4])
        p += 4
        if tok == FDT_BEGIN_NODE:
            e = blob.index(b"\0", p)
            node = Node(blob[p:e].decode())
            p = pad4(e + 1)
            if stack:
                stack[-1].children.append(node)
            else:
                root = node
            stack.append(node)
        elif tok == FDT_END_NODE:
            stack.pop()
        elif tok == FDT_PROP:
            ln, noff = struct.unpack(">II", blob[p:p + 8])
            p += 8
            data = blob[p:p + ln]
            p = pad4(p + ln)
            e = strings.index(b"\0", noff)
            stack[-1].props.append((strings[noff:e].decode(), data))
        elif tok == FDT_NOP:
            continue
        elif tok == FDT_END:
            break
        else:
            raise ValueError("bad token %#x at %#x" % (tok, p - 4))
    if stack:
        raise ValueError("unbalanced nodes")
    return root


# --------------------------------------------------------------------------
# Tree construction
# --------------------------------------------------------------------------

def parse_int(text):
    t = text.strip().lower()
    mult = 1
    if t and t[-1] in "kmg":
        mult = {"k": 1 << 10, "m": 1 << 20, "g": 1 << 30}[t[-1]]
        t = t[:-1]
    return int(t, 0) * mult


def hexname(base):
    return "%x" % base


def build_tree(a, on):
    root = Node("")
    root.prop("#address-cells", cells(2))
    root.prop("#size-cells", cells(2))
    root.prop("compatible", strs("xiaomi,sm6375-fake", "qcom,sm6375", "qcom,blair"))
    root.prop("model", strs("Fake SM6375 (QEMU virt rehearsal)"))
    root.prop("interrupt-parent", cells(PH_GIC))

    root.add(Node("chosen"))

    # ---- memory -----------------------------------------------------------
    mem = root.add(Node("memory@" + hexname(a.ram_base)))
    mem.prop("device_type", strs("memory"))
    mem.prop("reg", c64(a.ram_base) + c64(a.ram_size))

    # ---- reserved-memory: laid out downward from the top of RAM -----------
    resv = root.add(Node("reserved-memory"))
    resv.prop("#address-cells", cells(2))
    resv.prop("#size-cells", cells(2))
    resv.prop("ranges")
    regions = (
        ("cont_splash_region", 0x00C00000, False),
        ("adsp_region", 0x01000000, True),
        ("cdsp_region", 0x00800000, True),
        ("dma_pool", 0x00400000, False),
    )
    top = a.ram_base + a.ram_size
    floor = a.ram_base + (64 << 20)          # keep clear of DTB, kernel, early PMM
    need = (64 << 20) + sum(r[1] for r in regions)
    if a.ram_size < need:
        sys.exit("error: RAM too small: need at least %d MiB (64 MiB kept free "
                 "for the kernel, plus the reserved regions)" % (need >> 20))
    for name, size, no_map in regions:
        top = (top - size) & ~0xFFFFF
        n = resv.add(Node("%s@%s" % (name, hexname(top))))
        n.prop("reg", c64(top) + c64(size))
        if no_map:
            n.prop("no-map")

    # ---- cpus + psci + timer ---------------------------------------------
    cpus = root.add(Node("cpus"))
    cpus.prop("#address-cells", cells(1))
    cpus.prop("#size-cells", cells(0))
    for i in range(a.cpus):
        c = cpus.add(Node("cpu@%d" % i))
        c.prop("device_type", strs("cpu"))
        c.prop("compatible", strs("arm,armv8"))
        c.prop("reg", cells(i))
        c.prop("enable-method", strs("psci"))

    psci = root.add(Node("psci"))
    psci.prop("compatible", strs("arm,psci-1.0", "arm,psci-0.2", "arm,psci"))
    psci.prop("method", strs(a.psci_method))
    psci.prop("cpu_on", cells(0xC4000003))

    timer = root.add(Node("timer"))
    timer.prop("compatible", strs("arm,armv8-timer"))
    timer.prop("always-on")
    # secure phys, non-secure phys, virt, hyp -- PPI 13, 14, 11, 10
    timer.prop("interrupts", b"".join(cells(1, ppi, 0xF04) for ppi in (13, 14, 11, 10)))

    # ---- QEMU virt devices ------------------------------------------------
    gic = root.add(Node("intc@8000000"))
    gic.prop("compatible", strs("arm,gic-v3"))
    gic.prop("#interrupt-cells", cells(3))
    gic.prop("interrupt-controller")
    gic.prop("reg", c64(0x08000000) + c64(0x10000) + c64(0x080A0000) + c64(0xF60000))
    gic.prop("phandle", cells(PH_GIC))

    uart = root.add(Node("pl011@9000000"))
    uart.prop("compatible", strs("arm,pl011", "arm,primecell"))
    uart.prop("reg", c64(0x09000000) + c64(0x1000))
    uart.prop("interrupts", cells(0, 1, 4))

    fwcfg = root.add(Node("fw-cfg@9020000"))
    fwcfg.prop("compatible", strs("qemu,fw-cfg-mmio"))
    fwcfg.prop("reg", c64(0x09020000) + c64(0x18))
    fwcfg.prop("dma-coherent")

    for i in range(a.virtio_slots):
        base = 0x0A000000 + i * 0x200
        v = root.add(Node("virtio_mmio@" + hexname(base)))
        v.prop("compatible", strs("virtio,mmio"))
        v.prop("reg", c64(base) + c64(0x200))
        v.prop("interrupts", cells(0, 16 + i, 1))
        v.prop("dma-coherent")

    # ---- /soc: SM6375-shaped blocks --------------------------------------
    soc = root.add(Node("soc"))
    soc.prop("#address-cells", cells(1))
    soc.prop("#size-cells", cells(1))
    soc.prop("ranges")
    soc.prop("compatible", strs("simple-bus"))

    if on["tlmm"]:
        n = soc.add(Node("pinctrl@400000"))
        n.prop("compatible", strs("qcom,blair-pinctrl", "qcom,tlmm"))
        n.prop("reg", cells(0x400000, 0x800000))
        n.prop("gpio-controller")
        n.prop("#gpio-cells", cells(2))
        n.prop("status", strs("okay"))

    if on["gcc"]:
        n = soc.add(Node("clock-controller@1400000"))
        n.prop("compatible", strs("qcom,blair-gccsyscon", "qcom,gcc-sm6375"))
        n.prop("reg", cells(0x1400000, 0x1F0000))
        n.prop("#clock-cells", cells(1))
        n.prop("status", strs("okay"))
        n.prop("phandle", cells(PH_GCC))

    # The SMMU node always exists so the UFS `iommus` phandle stays valid;
    # it is "disabled" (ignored by the kernel) unless --enable smmu.
    n = soc.add(Node("iommu@c600000"))
    n.prop("compatible", strs("qcom,qsmmu-v500"))
    n.prop("reg", cells(0xC600000, 0x120000))
    n.prop("#iommu-cells", cells(2))
    n.prop("status", strs("okay" if on["smmu"] else "disabled"))
    n.prop("phandle", cells(PH_SMMU))

    if on["spmi"]:
        spmi = soc.add(Node("spmi@1c40000"))
        spmi.prop("compatible", strs("qcom,spmi-pmic-arb"))
        spmi.prop("reg", cells(0x1C40000, 0x1100))
        spmi.prop("#address-cells", cells(2))
        spmi.prop("#size-cells", cells(0))
        spmi.prop("status", strs("okay"))
        if on["pmic"]:
            p = spmi.add(Node("pmic@0"))
            p.prop("compatible", strs("qcom,pmic-sm6375"))
            p.prop("reg", cells(0, 0))

    if on["wdt"]:
        n = soc.add(Node("qcom,wdt@" + hexname(a.wdt_base)))
        n.prop("compatible", strs("qcom,msm-watchdog"))
        n.prop("reg", cells(a.wdt_base, 0x1000))
        n.prop("status", strs("okay"))

    if on["geni"]:
        n = soc.add(Node("qcom,qup_uart@4c8c000"))
        n.prop("compatible", strs("qcom,msm-geni-console"))
        n.prop("reg", cells(0x4C8C000, 0x4000))
        n.prop("status", strs("okay"))

    if on["ufs"]:
        n = soc.add(Node("ufshc@4804000"))
        n.prop("compatible", strs("qcom,ufshc"))
        n.prop("reg", cells(0x4804000, 0x3000))
        n.prop("interrupts", cells(0, 356, 4))
        # <&apps_smmu SID mask>: same layout the kernel's `iommus` parser expects
        n.prop("iommus", cells(PH_SMMU, 0x60, 0x0))
        n.prop("status", strs("okay"))
        n = soc.add(Node("ufsphy_mem@4807000"))
        n.prop("compatible", strs("qcom,ufs-phy-qmp-v4"))
        n.prop("reg", cells(0x4807000, 0xDDC))
        n.prop("status", strs("okay"))

    if on["adreno"]:
        n = soc.add(Node("gpu@5000000"))
        n.prop("compatible", strs("qcom,adreno-619.0", "qcom,adreno"))
        n.prop("reg", cells(0x5000000, 0x40000))
        n.prop("status", strs("okay"))

    return root


# --------------------------------------------------------------------------
# Inspection: DTS-like dump and a view that mimics src/fdt.rs
# --------------------------------------------------------------------------

def fmt_value(v):
    if not v:
        return None
    if v[-1] == 0 and all(32 <= c < 127 or c == 0 for c in v) and b"\0\0" not in v:
        return ", ".join('"%s"' % s.decode() for s in v[:-1].split(b"\0"))
    if len(v) % 4 == 0:
        return "<%s>" % " ".join("0x%x" % x for x in struct.unpack(">%dI" % (len(v) // 4), v))
    return "[%s]" % " ".join("%02x" % b for b in v)


def to_dts(node, depth=0):
    ind = "\t" * depth
    out = ["%s%s {" % (ind, node.name or "/")]
    for n, v in node.props:
        f = fmt_value(v)
        out.append("%s\t%s;" % (ind, n) if f is None else "%s\t%s = %s;" % (ind, n, f))
    for c in node.children:
        out.append(to_dts(c, depth + 1))
    out.append("%s};" % ind)
    return "\n".join(out)


def rd(data, first, count):
    v = 0
    for i in range(count):
        v = (v << 32) | struct.unpack(">I", data[(first + i) * 4:(first + i) * 4 + 4])[0]
    return v


def kernel_view(root):
    """Re-derive what fdt.rs / platform_populate would see."""
    info = {"ram": [], "reserved": [], "no_map": [], "cpus": [], "virtio": 0,
            "gic": None, "timer": None, "psci": None, "pl011": None,
            "geni": None, "wdt": None, "tlmm": None, "devices": [], "skipped": []}

    def has(node, c):
        v = node.get("compatible")
        return v is not None and c.encode() in v.split(b"\0")

    def walk(node, parent_cells, in_reserved, in_soc=False):
        own = list(parent_cells)
        own_cells = (2, 1)
        v = node.get("#address-cells")
        if v:
            own_cells = (rd(v, 0, 1), own_cells[1])
        v = node.get("#size-cells")
        if v:
            own_cells = (own_cells[0], rd(v, 0, 1))
        ac, sc = parent_cells
        reg = node.get("reg")
        disabled = (node.get("status") or b"").startswith(b"disabled")
        is_mem = node.name.startswith("memory")
        entries = []
        if reg and ac and ac <= 2 and sc <= 2 and len(reg) >= (ac + sc) * 4:
            w = ac + sc
            for i in range(len(reg) // (w * 4)):
                b, s = rd(reg, i * w, ac), rd(reg, i * w + ac, sc)
                if s:
                    entries.append((b, s))
        for b, s in entries:
            if is_mem:
                info["ram"].append((b, s))
            if in_reserved:
                info["reserved"].append((b, s))
            if node.get("no-map") is not None:
                info["no_map"].append((b, s))
        if node.name.startswith("cpu@") and reg and ac >= 1:
            info["cpus"].append((rd(reg, 0, ac), (node.get("enable-method") or b"").startswith(b"psci")))
        if node.name == "psci" or has(node, "arm,psci-1.0"):
            m = (node.get("method") or b"smc").decode().rstrip("\0")
            info["psci"] = "hvc" if m.startswith("hvc") else "smc"
        if has(node, "arm,armv8-timer") and info["timer"] is None:
            i = node.get("interrupts")
            if i and len(i) >= 24:
                ty, num = rd(i, 3, 1), rd(i, 4, 1)
                info["timer"] = num + 16 if ty == 1 else num + 32
        if has(node, "arm,gic-v3") and info["gic"] is None and len(entries) >= 2:
            info["gic"] = (entries[0][0], entries[1][0])
        if has(node, "arm,pl011") and info["pl011"] is None and entries:
            info["pl011"] = entries[0][0]
        if has(node, "qcom,msm-geni-console") and not disabled and entries:
            info["geni"] = entries[0][0]
        if has(node, "qcom,msm-watchdog") and not disabled and entries:
            info["wdt"] = entries[0][0]
        if has(node, "qcom,tlmm") and not disabled and entries:
            info["tlmm"] = entries[0][0]
        if has(node, "virtio,mmio") and entries:
            info["virtio"] += 1
        compat = node.get("compatible")
        if compat and not disabled:
            names = [c.decode() for c in compat.split(b"\0") if c]
            drv = next((DRIVER_COMPATS[c] for c in names if c in DRIVER_COMPATS), None)
            if drv:
                info["devices"].append((node.name, drv))
            elif in_soc:
                info["skipped"].append((node.name, names[0]))
        reserved_here = node.name == "reserved-memory"
        for c in node.children:
            walk(c, own_cells, reserved_here, node.name == "soc")

    walk(root, (2, 1), False)
    return info


def print_summary(blob, root, out=sys.stdout):
    k = kernel_view(root)
    hx = lambda x: "0x%x" % x
    p = lambda s: print(s, file=out)
    p("DTB: %d bytes" % len(blob))
    p("  RAM        : %s" % ", ".join("%s+%s" % (hx(b), hx(s)) for b, s in k["ram"]))
    p("  reserved   : %d ranges, %d no-map" % (len(k["reserved"]), len(k["no_map"])))
    for b, s in k["no_map"]:
        p("    no-map   : %s+%s" % (hx(b), hx(s)))
    p("  cpus       : %d (MPIDR %s), psci=%s" % (
        len(k["cpus"]), ",".join(hx(m) for m, _ in k["cpus"]), k["psci"]))
    if k["gic"]:
        p("  GICv3      : GICD=%s GICR=%s" % (hx(k["gic"][0]), hx(k["gic"][1])))
    p("  timer INTID: %s" % k["timer"])
    p("  PL011      : %s   virtio-mmio: %d" % (hx(k["pl011"]) if k["pl011"] else None, k["virtio"]))
    p("  GENI UART  : %s" % (hx(k["geni"]) if k["geni"] else "-"))
    p("  watchdog   : %s" % (hx(k["wdt"]) if k["wdt"] else "-"))
    p("  TLMM       : %s" % (hx(k["tlmm"]) if k["tlmm"] else "-"))
    p("  platform devices: %d, drivers: %s" % (
        len(k["devices"]), ", ".join(sorted({d for _, d in k["devices"]}))))
    if k["skipped"]:
        p("  /soc nodes without a platform driver (logged as 'skip node'): %s"
          % ", ".join(n for n, _ in k["skipped"]))


# --------------------------------------------------------------------------

def main():
    ap = argparse.ArgumentParser(
        description="Generate fake_sm6375.dtb for `make run-dtb` (QEMU virt, SM6375-shaped).")
    ap.add_argument("-o", "--out", default="fake_sm6375.dtb", help="output file (default: %(default)s)")
    ap.add_argument("--cpus", type=int, default=4, help="number of CPUs, 1..8 (default: %(default)s, matches run-dtb -smp 4)")
    ap.add_argument("--ram-base", type=parse_int, default=0x40000000, help="RAM base (default: 0x40000000, QEMU virt)")
    ap.add_argument("--ram-size", type=parse_int, default=512 << 20, help="RAM size, e.g. 512M (default: 512M, matches -m 512M)")
    ap.add_argument("--psci-method", choices=("hvc", "smc"), default="hvc",
                    help="PSCI conduit (default: hvc, what QEMU virt uses without virtualization=on or secure=on)")
    ap.add_argument("--virtio-slots", type=int, default=32, help="virtio-mmio nodes, 0..32 (default: %(default)s)")
    ap.add_argument("--wdt-base", type=parse_int, default=0x4C10000,
                    help="watchdog base (default: 0x4c10000, a spot QEMU virt backs; the real SM6375 "
                         "address 0xf410000 is unmapped on QEMU and may fault)")
    ap.add_argument("--enable", default="", metavar="LIST", help="comma-separated optional components to add")
    ap.add_argument("--disable", default="", metavar="LIST", help="comma-separated default components to drop")
    ap.add_argument("--list", action="store_true", help="list components and exit")
    ap.add_argument("--dts", action="store_true", help="print the tree as DTS")
    ap.add_argument("-q", "--quiet", action="store_true", help="no summary")
    a = ap.parse_args()

    if a.list:
        for name, (default, desc) in COMPONENTS.items():
            print("%-7s %-4s %s" % (name, "on" if default else "off", desc))
        return

    on = {k: v[0] for k, v in COMPONENTS.items()}
    for opt, value in (("--enable", True), ("--disable", False)):
        for name in filter(None, (s.strip() for s in getattr(a, opt[2:]).split(","))):
            if name not in on:
                ap.error("%s: unknown component '%s' (see --list)" % (opt, name))
            on[name] = value
    if on["pmic"] and not on["spmi"]:
        ap.error("pmic needs spmi")
    if not 1 <= a.cpus <= 8:
        ap.error("--cpus must be 1..8")
    if not 0 <= a.virtio_slots <= 32:
        ap.error("--virtio-slots must be 0..32")
    if a.ram_base & 0xFFFFF or a.ram_size & 0xFFFFF:
        ap.error("--ram-base and --ram-size must be multiples of 1 MiB")

    root = build_tree(a, on)
    blob = build_blob(root)

    # Self-check: parse our own output back before writing it.
    back = parse_blob(blob)
    if to_dts(back) != to_dts(root):
        sys.exit("internal error: DTB does not round-trip")

    with open(a.out, "wb") as f:
        f.write(blob)

    if a.dts:
        print(to_dts(back))
    if not a.quiet:
        print("wrote %s" % a.out)
        print_summary(blob, back)


if __name__ == "__main__":
    main()
