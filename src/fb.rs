//! Framebuffer console on QEMU `ramfb`.
//!
//! QEMU's standalone `ramfb` device is configured through fw_cfg with the
//! guest-physical address of a linear XRGB8888 surface. We keep that surface
//! in `.bss` (identity-mapped both before and after the MMU is enabled) and
//! render an 8x16 bitmap font on top of it.
//!
//! The module is intentionally tiny: no acceleration, no fonts beyond ASCII.
//! Kernel output is mirrored here by `console::Console::write_str`. A small
//! subset of ANSI CSI is understood: `2J`, `H`/`f`, `K`, and SGR (`m`) with
//! 16-colour foreground/background, bold and inverse video, so the shell's
//! coloured prompt and `ls` work in the window too.

use crate::font8x16::{FONT, FONT_FIRST, FONT_H, FONT_LAST, FONT_W};
use crate::fwcfg::FwCfg;
use crate::sync::SpinLock;

pub const WIDTH: usize = 1024;
pub const HEIGHT: usize = 768;
const BPP: usize = 4;
const STRIDE: usize = WIDTH * BPP;
const COLS: usize = WIDTH / FONT_W;
const ROWS: usize = HEIGHT / FONT_H;

const BG: u32 = 0x0012_1822;
const FG: u32 = 0x00e2_e6_ea;
const CURSOR: u32 = 0x007a_9c_c4;

/// ANSI palette (16 colours, XRGB8888), tuned to match the shell's colours.
const PALETTE: [u32; 16] = [
    0x0012_1822, // 0  black
    0x00e0_6c_75, // 1  red
    0x0098_c3_79, // 2  green
    0x00e5_c0_7b, // 3  yellow
    0x0061_af_ef, // 4  blue
    0x00c6_78_dd, // 5  magenta
    0x0056_b6_c2, // 6  cyan
    0x00ab_b2_bf, // 7  white
    0x005c_63_70, // 8  bright black
    0x00ff_8a_9e, // 9  bright red
    0x00b8_e0_8c, // 10 bright green
    0x00ff_d5_8a, // 11 bright yellow
    0x008a_c7_ff, // 12 bright blue
    0x00da_9b_ff, // 13 bright magenta
    0x0072_d6_e3, // 14 bright cyan
    0x00e2_e6_ea, // 15 bright white
];

/// Sentinel palette indices meaning "terminal default" (`39`/`49`).
const FG_DEFAULT: u8 = 16;
const BG_DEFAULT: u8 = 17;

/// Linear XRGB8888 surface handed to `ramfb`. Lives in `.bss`; the MMU maps the
/// whole kernel image, so the address is valid before and after it is enabled.
static mut PIXELS: [u32; WIDTH * HEIGHT] = [0; WIDTH * HEIGHT];

struct State {
    on: bool,
    col: usize,
    row: usize,
    esc: u8,
    param: u32,
    has_param: bool,
    params: [u32; 8],
    nparams: usize,
    fg: u8,
    bg: u8,
    bold: bool,
    inverse: bool,
    cursor: Option<(usize, usize)>,
}

impl State {
    const fn new() -> Self {
        Self {
            on: false,
            col: 0,
            row: 0,
            esc: 0,
            param: 0,
            has_param: false,
            params: [0; 8],
            nparams: 0,
            fg: FG_DEFAULT,
            bg: BG_DEFAULT,
            bold: false,
            inverse: false,
            cursor: None,
        }
    }
}

static STATE: SpinLock<State> = SpinLock::new(State::new());

#[inline]
fn pixel_ptr() -> *mut u32 {
    // Do not create a reference to the static mut (denied by newer lints).
    core::ptr::addr_of_mut!(PIXELS) as *mut u32
}

/// Resolves the current SGR state into concrete text/background pixels.
fn colors(st: &State) -> (u32, u32) {
    let fg = if st.fg == FG_DEFAULT {
        if st.bold { PALETTE[15] } else { FG }
    } else if st.bold && st.fg < 8 {
        // Bold promotes the base eight colours to their bright variants.
        PALETTE[st.fg as usize + 8]
    } else {
        PALETTE[st.fg as usize]
    };
    let bg = if st.bg == BG_DEFAULT { BG } else { PALETTE[st.bg as usize] };
    if st.inverse { (bg, fg) } else { (fg, bg) }
}

fn fill_rect(x0: usize, y0: usize, w: usize, h: usize, color: u32) {
    unsafe {
        let base = pixel_ptr();
        for y in y0..y0 + h {
            let row = base.add(y * WIDTH);
            for x in x0..x0 + w {
                *row.add(x) = color;
            }
        }
    }
}

fn clear_screen() {
    unsafe {
        let base = pixel_ptr();
        for i in 0..WIDTH * HEIGHT {
            *base.add(i) = BG;
        }
    }
}

fn scroll_up() {
    unsafe {
        let base = pixel_ptr();
        core::ptr::copy(base.add(FONT_H * WIDTH), base, (HEIGHT - FONT_H) * WIDTH);
    }
    fill_rect(0, HEIGHT - FONT_H, WIDTH, FONT_H, BG);
}

fn erase_cursor(st: &mut State) {
    if let Some((c, r)) = st.cursor.take() {
        let (_, bg) = colors(st);
        fill_rect(c * FONT_W, r * FONT_H, FONT_W, FONT_H, bg);
    }
}

fn draw_cursor(st: &mut State) {
    // Solid 2-pixel underline at the bottom of the current cell.
    fill_rect(st.col * FONT_W, st.row * FONT_H + FONT_H - 2, FONT_W, 2, CURSOR);
    st.cursor = Some((st.col, st.row));
}

fn draw_char(ch: u8, col: usize, row: usize, fg: u32, bg: u32) {
    let idx = if ch >= FONT_FIRST && ch <= FONT_LAST {
        (ch - FONT_FIRST) as usize
    } else {
        (b'?' - FONT_FIRST) as usize
    };
    let glyph = &FONT[idx];
    let x0 = col * FONT_W;
    let y0 = row * FONT_H;
    unsafe {
        for (gy, bits) in glyph.iter().enumerate() {
            let rowp = pixel_ptr().add((y0 + gy) * WIDTH + x0);
            for gx in 0..FONT_W {
                // Font bits are MSB-first.
                let on = bits & (0x80 >> gx) != 0;
                *rowp.add(gx) = if on { fg } else { bg };
            }
        }
    }
}

fn newline(st: &mut State) {
    erase_cursor(st);
    st.col = 0;
    if st.row + 1 >= ROWS {
        scroll_up();
        st.row = ROWS - 1;
    } else {
        st.row += 1;
    }
    draw_cursor(st);
}

fn put_char(st: &mut State, ch: u8) {
    let (fg, bg) = colors(st);
    erase_cursor(st);
    draw_char(ch, st.col, st.row, fg, bg);
    st.col += 1;
    if st.col >= COLS {
        newline(st);
    } else {
        draw_cursor(st);
    }
}

/// Erases part of the current line: 0/absent — to end of line, 1 — to the
/// start, 2 — the whole line (CSI `K`).
fn erase_line(st: &mut State, mode: u32) {
    let (_, bg) = colors(st);
    erase_cursor(st);
    let y = st.row * FONT_H;
    match mode {
        1 => fill_rect(0, y, (st.col + 1) * FONT_W, FONT_H, bg),
        2 => fill_rect(0, y, WIDTH, FONT_H, bg),
        _ => {
            if st.col < COLS {
                fill_rect(st.col * FONT_W, y, (COLS - st.col) * FONT_W, FONT_H, bg);
            }
        }
    }
    draw_cursor(st);
}

fn apply_sgr(st: &mut State, p: u32) {
    match p {
        0 => {
            st.fg = FG_DEFAULT;
            st.bg = BG_DEFAULT;
            st.bold = false;
            st.inverse = false;
        }
        1 => st.bold = true,
        22 => st.bold = false,
        7 => st.inverse = true,
        27 => st.inverse = false,
        30..=37 => st.fg = (p - 30) as u8,
        39 => st.fg = FG_DEFAULT,
        40..=47 => st.bg = (p - 40) as u8,
        49 => st.bg = BG_DEFAULT,
        90..=97 => st.fg = (p - 90 + 8) as u8,
        100..=107 => st.bg = (p - 100 + 8) as u8,
        _ => {}
    }
}

fn apply_csi(st: &mut State, final_byte: u8) {
    let p0 = if st.nparams > 0 { st.params[0] } else { 0 };
    match final_byte {
        b'J' if p0 == 2 => {
            st.cursor = None;
            clear_screen();
            st.col = 0;
            st.row = 0;
            draw_cursor(st);
        }
        b'K' => erase_line(st, p0),
        b'H' | b'f' => {
            erase_cursor(st);
            st.col = 0;
            st.row = 0;
            draw_cursor(st);
        }
        b'm' => {
            if st.nparams == 0 {
                apply_sgr(st, 0);
            } else {
                let n = st.nparams;
                for i in 0..n {
                    let p = st.params[i];
                    apply_sgr(st, p);
                }
            }
        }
        _ => {}
    }
}

/// Configures `ramfb` and takes over the surface. No-op when fw_cfg/ramfb are
/// absent (real hardware, or QEMU started without `-device ramfb`).
pub fn init() -> bool {
    let Some(fw) = (unsafe { FwCfg::probe() }) else { return false };
    let addr = core::ptr::addr_of!(PIXELS) as u64;
    if !fw.set_ramfb(addr, WIDTH as u32, HEIGHT as u32, STRIDE as u32) {
        return false;
    }
    crate::kprintln!("FB   ramfb {}x{} @ {:#x}", WIDTH, HEIGHT, addr);
    let mut st = STATE.lock();
    *st = State::new();
    st.on = true;
    clear_screen();
    draw_cursor(&mut st);
    true
}

/// Renders one byte of console output. Fast no-op until `init` succeeds.
pub fn write_byte(b: u8) {
    let mut st = STATE.lock();
    if !st.on {
        return;
    }
    if st.esc == 1 {
        if b == b'[' {
            st.esc = 2;
            st.param = 0;
            st.has_param = false;
            st.nparams = 0;
        } else {
            st.esc = 0;
        }
        return;
    }
    if st.esc == 2 {
        if b.is_ascii_digit() {
            st.param = st.param.saturating_mul(10).saturating_add((b - b'0') as u32);
            st.has_param = true;
        } else if b == b';' {
            let i = st.nparams;
            if i < st.params.len() {
                st.params[i] = st.param;
                st.nparams = i + 1;
            }
            st.param = 0;
            st.has_param = false;
        } else if (0x40..=0x7e).contains(&b) {
            // An omitted final parameter still counts as one (`CSI m` == reset).
            let i = st.nparams;
            if st.has_param && i < st.params.len() {
                st.params[i] = st.param;
                st.nparams = i + 1;
            }
            apply_csi(&mut st, b);
            st.esc = 0;
            st.param = 0;
            st.has_param = false;
            st.nparams = 0;
        }
        return;
    }
    match b {
        b'\n' => newline(&mut st),
        b'\r' => {
            erase_cursor(&mut st);
            st.col = 0;
            draw_cursor(&mut st);
        }
        b'\t' => {
            erase_cursor(&mut st);
            st.col = (st.col + 8) & !7;
            if st.col >= COLS {
                newline(&mut st);
            } else {
                draw_cursor(&mut st);
            }
        }
        8 => {
            erase_cursor(&mut st);
            let (_, bg) = colors(&st);
            if st.col > 0 {
                st.col -= 1;
                fill_rect(st.col * FONT_W, st.row * FONT_H, FONT_W, FONT_H, bg);
            }
            draw_cursor(&mut st);
        }
        0x1b => {
            st.esc = 1;
            st.param = 0;
            st.has_param = false;
            st.nparams = 0;
        }
        0x20..=0x7e => put_char(&mut st, b),
        _ => {}
    }
}
