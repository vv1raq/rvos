//! Framebuffer console on QEMU `ramfb`.
//!
//! QEMU's standalone `ramfb` device is configured through fw_cfg with the
//! guest-physical address of a linear XRGB8888 surface. We keep that surface
//! in `.bss` (identity-mapped both before and after the MMU is enabled) and
//! render an 8x16 bitmap font on top of it.
//!
//! The module is intentionally tiny: no acceleration, no fonts beyond ASCII.
//! Kernel output is mirrored here by `console::Console::write_str`, and a
//! couple of ANSI CSI sequences (`2J`, `H`) are understood so that the shell's
//! `clear` command works in the window too.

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

/// Linear XRGB8888 surface handed to `ramfb`. Lives in `.bss`; the MMU maps the
/// whole kernel image, so the address is valid before and after it is enabled.
static mut PIXELS: [u32; WIDTH * HEIGHT] = [0; WIDTH * HEIGHT];

struct State {
    on: bool,
    col: usize,
    row: usize,
    esc: u8,
    param: u32,
    cursor: Option<(usize, usize)>,
}

impl State {
    const fn new() -> Self {
        Self { on: false, col: 0, row: 0, esc: 0, param: 0, cursor: None }
    }
}

static STATE: SpinLock<State> = SpinLock::new(State::new());

#[inline]
fn pixel_ptr() -> *mut u32 {
    // Do not create a reference to the static mut (denied by newer lints).
    core::ptr::addr_of_mut!(PIXELS) as *mut u32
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
        fill_rect(c * FONT_W, r * FONT_H, FONT_W, FONT_H, BG);
    }
}

fn draw_cursor(st: &mut State) {
    // Solid 2-pixel underline at the bottom of the current cell.
    fill_rect(st.col * FONT_W, st.row * FONT_H + FONT_H - 2, FONT_W, 2, CURSOR);
    st.cursor = Some((st.col, st.row));
}

fn draw_char(ch: u8, col: usize, row: usize) {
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
                *rowp.add(gx) = if on { FG } else { BG };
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
    erase_cursor(st);
    draw_char(ch, st.col, st.row);
    st.col += 1;
    if st.col >= COLS {
        newline(st);
    } else {
        draw_cursor(st);
    }
}

fn apply_csi(st: &mut State, param: u32, final_byte: u8) {
    match final_byte {
        b'J' if param == 2 => {
            st.cursor = None;
            clear_screen();
            st.col = 0;
            st.row = 0;
            draw_cursor(st);
        }
        b'H' | b'f' => {
            erase_cursor(st);
            st.col = 0;
            st.row = 0;
            draw_cursor(st);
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
    st.on = true;
    st.col = 0;
    st.row = 0;
    st.esc = 0;
    st.param = 0;
    st.cursor = None;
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
        st.esc = if b == b'[' { 2 } else { 0 };
        st.param = 0;
        return;
    }
    if st.esc == 2 {
        if b.is_ascii_digit() {
            st.param = st.param.saturating_mul(10).saturating_add((b - b'0') as u32);
        } else if b == b';' {
            st.param = 0;
        } else if (0x40..=0x7e).contains(&b) {
            let param = st.param;
            apply_csi(&mut st, param, b);
            st.esc = 0;
            st.param = 0;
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
            if st.col > 0 {
                st.col -= 1;
                fill_rect(st.col * FONT_W, st.row * FONT_H, FONT_W, FONT_H, BG);
            }
            draw_cursor(&mut st);
        }
        0x1b => {
            st.esc = 1;
            st.param = 0;
        }
        0x20..=0x7e => put_char(&mut st, b),
        _ => {}
    }
}
