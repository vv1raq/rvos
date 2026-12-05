use crate::sys::{self, FsEntry};
use core::sync::atomic::{AtomicBool, Ordering};

const MAX_LINE: usize = 256;
const MAX_PATH: usize = 128;
const MAX_ENTRIES: usize = 64;
const MAX_HISTORY: usize = 16;
/// Частота системного таймера ядра (main.rs: 100 Hz).
const TICK_HZ: u64 = 100;

/// Вывод шелла без префикса `[pid N]` (он остаётся только у логов ядра/сервисов).
macro_rules! shout {
    ($($arg:tt)*) => {{
        let mut b = [0u8; 512];
        let s = sys::fmt_into(&mut b, format_args!("{}\n", format_args!($($arg)*)));
        sys::write_console(s.as_bytes());
    }};
}

/// Команды для Tab-дополнения (по алфавиту).
const COMMANDS: &[&str] = &[
    "append", "cat", "cd", "clear", "cp", "df", "echo", "exit", "fastfetch", "free", "gpt",
    "help", "history", "kill", "kstats", "ll", "ls", "mkdir", "mv", "neofetch", "ps", "pwd",
    "rm", "rmdir", "run", "sleep", "spawn", "stat", "touch", "tree", "uname", "uptime", "write",
];

/// Кольцевая история команд.
struct History {
    entries: [[u8; MAX_LINE]; MAX_HISTORY],
    lens: [usize; MAX_HISTORY],
    next: usize,
    count: usize,
}

impl History {
    const fn new() -> Self {
        Self {
            entries: [[0; MAX_LINE]; MAX_HISTORY],
            lens: [0; MAX_HISTORY],
            next: 0,
            count: 0,
        }
    }

    fn len(&self) -> usize {
        self.count
    }

    fn push(&mut self, line: &[u8]) {
        if line.is_empty() {
            return;
        }
        // Не дублируем предыдущую команду.
        if self.count > 0 {
            let last = (self.next + MAX_HISTORY - 1) % MAX_HISTORY;
            if self.lens[last] == line.len() && self.entries[last][..line.len()] == line[..] {
                return;
            }
        }
        let n = core::cmp::min(line.len(), MAX_LINE - 1);
        self.entries[self.next][..n].copy_from_slice(&line[..n]);
        self.lens[self.next] = n;
        self.next = (self.next + 1) % MAX_HISTORY;
        if self.count < MAX_HISTORY {
            self.count += 1;
        }
    }

    /// `i` — индекс от самой старой записи.
    fn get(&self, i: usize) -> &[u8] {
        let idx = if self.count < MAX_HISTORY {
            i
        } else {
            (self.next + i) % MAX_HISTORY
        };
        &self.entries[idx][..self.lens[idx]]
    }
}

struct Shell {
    cwd: [u8; MAX_PATH],
    cwd_len: usize,
    hist: History,
}

impl Shell {
    fn new() -> Self {
        let mut s = Self { cwd: [0; MAX_PATH], cwd_len: 1, hist: History::new() };
        s.cwd[0] = b'/';
        s
    }

    fn cwd_str(&self) -> &str {
        core::str::from_utf8(&self.cwd[..self.cwd_len]).unwrap_or("/")
    }

    fn set_cwd(&mut self, path: &str) {
        let n = core::cmp::min(path.len(), MAX_PATH - 1);
        self.cwd[..n].copy_from_slice(&path.as_bytes()[..n]);
        self.cwd_len = n;
        if self.cwd_len == 0 {
            self.cwd[0] = b'/';
            self.cwd_len = 1;
        }
    }

    fn resolve(&self, arg: &str, out: &mut [u8; MAX_PATH]) -> usize {
        let mut tmp = [0u8; MAX_PATH];
        let mut len: usize;
        if arg.starts_with('/') {
            tmp[0] = b'/';
            len = 1;
        } else {
            let c = self.cwd_str().as_bytes();
            let n = core::cmp::min(c.len(), MAX_PATH - 1);
            tmp[..n].copy_from_slice(&c[..n]);
            len = n;
            if len == 0 {
                tmp[0] = b'/';
                len = 1;
            }
        }
        let start = if arg.starts_with('/') { 1 } else { 0 };
        for part in arg[start..].split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                // go up
                if len > 1 {
                    if tmp[len - 1] == b'/' {
                        len -= 1;
                    }
                    while len > 1 && tmp[len - 1] != b'/' {
                        len -= 1;
                    }
                    if len > 1 && tmp[len - 1] == b'/' {
                        len -= 1;
                    }
                    if len == 0 {
                        tmp[0] = b'/';
                        len = 1;
                    }
                }
                continue;
            }
            if len > 1 && tmp[len - 1] != b'/' {
                if len < MAX_PATH - 1 {
                    tmp[len] = b'/';
                    len += 1;
                }
            }
            let bytes = part.as_bytes();
            let copy = core::cmp::min(bytes.len(), MAX_PATH - 1 - len);
            tmp[len..len + copy].copy_from_slice(&bytes[..copy]);
            len += copy;
        }
        if len == 0 {
            tmp[0] = b'/';
            len = 1;
        }
        // trim trailing slash except root
        if len > 1 && tmp[len - 1] == b'/' {
            len -= 1;
        }
        out[..len].copy_from_slice(&tmp[..len]);
        out[len] = 0;
        len
    }
}

fn path_str<'a>(buf: &'a [u8; MAX_PATH], len: usize) -> &'a str {
    core::str::from_utf8(&buf[..len]).unwrap_or("/")
}

fn entry_name(e: &FsEntry) -> &str {
    let n = e.name.iter().position(|&c| c == 0).unwrap_or(32);
    core::str::from_utf8(&e.name[..n]).unwrap_or("?")
}

// ---- Ввод строки: история, стрелки, Tab ----

/// true — предыдущий Enter пришёл как CR, и следующий LF нужно проглотить.
static SKIP_LF: AtomicBool = AtomicBool::new(false);

fn write_prompt(sh: &Shell) {
    sys::write_console(b"\x1b[1;32mrvsh\x1b[0m:\x1b[1;34m");
    sys::write_console(sh.cwd_str().as_bytes());
    sys::write_console(b"\x1b[0m$ ");
}

fn redraw(sh: &Shell, buf: &[u8], len: usize, cur: usize) {
    sys::write_console(b"\r");
    write_prompt(sh);
    sys::write_console(&buf[..len]);
    sys::write_console(b"\x1b[K");
    let back = len.saturating_sub(cur);
    if back > 0 {
        let mut nb = [0u8; 24];
        let s = sys::fmt_into(&mut nb, format_args!("\x1b[{}D", back));
        sys::write_console(s.as_bytes());
    }
}

fn read_byte() -> u8 {
    loop {
        let mut c = [0u8; 1];
        if sys::read(&mut c) > 0 {
            return c[0];
        }
        sys::sleep(1);
    }
}

fn insert_bytes(buf: &mut [u8], len: &mut usize, cur: &mut usize, s: &[u8]) {
    let room = MAX_LINE - 1 - *len;
    let n = core::cmp::min(s.len(), room);
    if n == 0 {
        return;
    }
    let mut i = *len;
    while i > *cur {
        buf[i + n - 1] = buf[i - 1];
        i -= 1;
    }
    buf[*cur..*cur + n].copy_from_slice(&s[..n]);
    *len += n;
    *cur += n;
}

fn complete_commands(buf: &mut [u8; MAX_LINE], len: &mut usize, cur: &mut usize) {
    let tok_len = *cur;
    let mut count = 0usize;
    let mut first_idx = 0usize;
    let mut common = [0u8; 32];
    let mut common_len = 0usize;

    for (idx, &cmd) in COMMANDS.iter().enumerate() {
        let cb = cmd.as_bytes();
        if cb.starts_with(&buf[..tok_len]) {
            if count == 0 {
                common_len = core::cmp::min(cb.len(), common.len());
                common[..common_len].copy_from_slice(&cb[..common_len]);
                first_idx = idx;
            } else {
                let mut k = 0;
                while k < common_len && k < cb.len() && common[k] == cb[k] {
                    k += 1;
                }
                common_len = k;
            }
            count += 1;
        }
    }

    if count == 0 {
        return;
    }
    if count == 1 {
        let cb = COMMANDS[first_idx].as_bytes();
        if cb.len() > tok_len {
            insert_bytes(buf, len, cur, &cb[tok_len..]);
        }
        if *cur == *len {
            insert_bytes(buf, len, cur, b" ");
        }
    } else if common_len > tok_len {
        insert_bytes(buf, len, cur, &common[tok_len..common_len]);
    } else {
        sys::write_console(b"\n");
        let mut n = 0;
        for &cmd in COMMANDS {
            let cb = cmd.as_bytes();
            if cb.starts_with(&buf[..tok_len]) {
                if n > 0 {
                    sys::write_console(b"  ");
                }
                sys::write_console(cb);
                n += 1;
            }
        }
        sys::write_console(b"\n");
    }
}

fn complete_path(sh: &Shell, buf: &mut [u8; MAX_LINE], len: &mut usize, cur: &mut usize, ws: usize) {
    let tok_len = *cur - ws;
    let mut tokbuf = [0u8; MAX_LINE];
    tokbuf[..tok_len].copy_from_slice(&buf[ws..*cur]);
    let tok = &tokbuf[..tok_len];
    let mut slash = None;
    for (i, &b) in tok.iter().enumerate() {
        if b == b'/' {
            slash = Some(i);
        }
    }
    let (dir_part, prefix): (&[u8], &[u8]) = match slash {
        Some(i) => (&tok[..=i], &tok[i + 1..]),
        None => (&b"."[..], tok),
    };
    let Ok(dir_str) = core::str::from_utf8(dir_part) else { return };
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(if dir_str.is_empty() { "." } else { dir_str }, &mut pbuf);
    let path = path_str(&pbuf, plen);

    let mut entries = [FsEntry { name: [0; 32], size: 0, is_dir: 0 }; MAX_ENTRIES];
    let Some(n) = sys::fs_list(path, &mut entries) else { return };

    let mut count = 0usize;
    let mut first_idx = 0usize;
    let mut common = [0u8; 32];
    let mut common_len = 0usize;

    for i in 0..n {
        let name = entry_name(&entries[i]);
        let nb = name.as_bytes();
        if nb.starts_with(prefix) {
            if count == 0 {
                common_len = core::cmp::min(nb.len(), common.len());
                common[..common_len].copy_from_slice(&nb[..common_len]);
                first_idx = i;
            } else {
                let mut k = 0;
                while k < common_len && k < nb.len() && common[k] == nb[k] {
                    k += 1;
                }
                common_len = k;
            }
            count += 1;
        }
    }

    if count == 0 {
        return;
    }
    if count == 1 {
        let e = &entries[first_idx];
        let name = entry_name(e);
        let nb = name.as_bytes();
        if nb.len() > prefix.len() {
            insert_bytes(buf, len, cur, &nb[prefix.len()..]);
        }
        if e.is_dir != 0 {
            insert_bytes(buf, len, cur, b"/");
        }
    } else if common_len > prefix.len() {
        insert_bytes(buf, len, cur, &common[prefix.len()..common_len]);
    } else {
        sys::write_console(b"\n");
        let mut m = 0;
        for i in 0..n {
            let e = &entries[i];
            let nb = entry_name(e).as_bytes();
            if nb.starts_with(prefix) {
                if m > 0 {
                    sys::write_console(b"  ");
                }
                if e.is_dir != 0 {
                    sys::write_console(b"\x1b[1;34m");
                }
                sys::write_console(nb);
                if e.is_dir != 0 {
                    sys::write_console(b"/");
                }
                sys::write_console(b"\x1b[0m");
                m += 1;
            }
        }
        sys::write_console(b"\n");
    }
}

fn complete(sh: &Shell, buf: &mut [u8; MAX_LINE], len: &mut usize, cur: &mut usize) {
    let mut ws = *cur;
    while ws > 0 && buf[ws - 1] != b' ' && buf[ws - 1] != b'\t' {
        ws -= 1;
    }
    if ws == 0 {
        complete_commands(buf, len, cur);
    } else {
        complete_path(sh, buf, len, cur, ws);
    }
}

fn read_command(sh: &mut Shell, buf: &mut [u8; MAX_LINE]) -> usize {
    let mut len = 0usize;
    let mut cur = 0usize;
    let mut hist_pos = sh.hist.len();
    let mut draft = [0u8; MAX_LINE];
    let mut draft_len = 0usize;

    write_prompt(sh);
    loop {
        let b = read_byte();
        // CRLF: LF сразу после CR уже завершил строку — пропускаем его.
        if b == b'\n' && SKIP_LF.swap(false, Ordering::Relaxed) {
            continue;
        }
        SKIP_LF.store(false, Ordering::Relaxed);

        match b {
            b'\r' | b'\n' => {
                SKIP_LF.store(b == b'\r', Ordering::Relaxed);
                sys::write_console(b"\n");
                let mut t = 0;
                let mut e = len;
                while t < e && (buf[t] == b' ' || buf[t] == b'\t') {
                    t += 1;
                }
                while e > t && (buf[e - 1] == b' ' || buf[e - 1] == b'\t') {
                    e -= 1;
                }
                if e > t {
                    sh.hist.push(&buf[t..e]);
                }
                return len;
            }
            8 | 127 => {
                if cur > 0 {
                    let mut i = cur;
                    while i < len {
                        buf[i - 1] = buf[i];
                        i += 1;
                    }
                    len -= 1;
                    cur -= 1;
                    redraw(sh, buf, len, cur);
                }
            }
            b'\t' => {
                complete(sh, buf, &mut len, &mut cur);
                redraw(sh, buf, len, cur);
            }
            0x1b => {
                if read_byte() == b'[' {
                    match read_byte() {
                        b'A' => {
                            if hist_pos > 0 {
                                if hist_pos == sh.hist.len() {
                                    draft[..len].copy_from_slice(&buf[..len]);
                                    draft_len = len;
                                }
                                hist_pos -= 1;
                                let e = sh.hist.get(hist_pos);
                                len = e.len();
                                buf[..len].copy_from_slice(e);
                                cur = len;
                                redraw(sh, buf, len, cur);
                            }
                        }
                        b'B' => {
                            if hist_pos < sh.hist.len() {
                                hist_pos += 1;
                                if hist_pos == sh.hist.len() {
                                    len = draft_len;
                                    buf[..len].copy_from_slice(&draft[..len]);
                                } else {
                                    let e = sh.hist.get(hist_pos);
                                    len = e.len();
                                    buf[..len].copy_from_slice(e);
                                }
                                cur = len;
                                redraw(sh, buf, len, cur);
                            }
                        }
                        b'C' => {
                            if cur < len {
                                cur += 1;
                                redraw(sh, buf, len, cur);
                            }
                        }
                        b'D' => {
                            if cur > 0 {
                                cur -= 1;
                                redraw(sh, buf, len, cur);
                            }
                        }
                        b'H' => {
                            cur = 0;
                            redraw(sh, buf, len, cur);
                        }
                        b'F' => {
                            cur = len;
                            redraw(sh, buf, len, cur);
                        }
                        b'1' => {
                            let _ = read_byte(); // '~' (Home)
                            cur = 0;
                            redraw(sh, buf, len, cur);
                        }
                        b'4' => {
                            let _ = read_byte(); // '~' (End)
                            cur = len;
                            redraw(sh, buf, len, cur);
                        }
                        b'3' => {
                            let _ = read_byte(); // '~'
                            if cur < len {
                                let mut i = cur;
                                while i + 1 < len {
                                    buf[i] = buf[i + 1];
                                    i += 1;
                                }
                                len -= 1;
                                redraw(sh, buf, len, cur);
                            }
                        }
                        _ => {}
                    }
                }
            }
            0x01 => {
                cur = 0;
                redraw(sh, buf, len, cur);
            }
            0x05 => {
                cur = len;
                redraw(sh, buf, len, cur);
            }
            0x0b => {
                len = cur;
                redraw(sh, buf, len, cur);
            }
            0x15 => {
                len = 0;
                cur = 0;
                redraw(sh, buf, len, cur);
            }
            0x0c => {
                sys::write_console(b"\x1b[2J\x1b[H");
                redraw(sh, buf, len, cur);
            }
            0x03 => {
                sys::write_console(b"^C\n");
                return 0;
            }
            c if c >= 0x20 && c < 0x7f => {
                if len + 1 < MAX_LINE {
                    let mut i = len;
                    while i > cur {
                        buf[i] = buf[i - 1];
                        i -= 1;
                    }
                    buf[cur] = c;
                    len += 1;
                    cur += 1;
                    redraw(sh, buf, len, cur);
                }
            }
            _ => {}
        }
    }
}

// ---- Команды ----

fn print_help() {
    shout!("Commands:");
    shout!("  help                  - show this help");
    shout!("  ls [-l] [path]        - list directory (color, sorted, -l long)");
    shout!("  ll [path]             - same as ls -l");
    shout!("  cd <path>             - change directory");
    shout!("  pwd                   - print current directory");
    shout!("  cat <file>            - print file contents");
    shout!("  write <file> <text>   - create/overwrite file with text");
    shout!("  append <file> <text>  - append text to file");
    shout!("  mkdir <path>          - create directory");
    shout!("  rmdir <path>          - remove empty directory");
    shout!("  touch <file>          - create empty file");
    shout!("  rm <path>             - remove file or empty directory");
    shout!("  cp <src> <dst>        - copy file");
    shout!("  mv <src> <dst>        - move/rename file");
    shout!("  stat <path>           - show file info");
    shout!("  tree [path]           - list directories recursively");
    shout!("  df                    - ext2 volume usage");
    shout!("  echo <text>           - print text");
    shout!("  clear                 - clear screen (ANSI)");
    shout!("  history               - show command history");
    shout!("  uname                 - system identity");
    shout!("  uptime                - time since boot");
    shout!("  free                  - memory usage");
    shout!("  sleep <seconds>       - pause the shell");
    shout!("  ps                    - list processes");
    shout!("  run <name> [a0] [a1]  - run program in foreground and wait");
    shout!("  spawn <name> [a0] [a1]- run program in background");
    shout!("  kill <pid>            - terminate a process (SIGKILL)");
    shout!("  exit                  - exit shell");
    shout!("  fastfetch             - show system info");
    shout!("  gpt                   - list GPT partitions");
    shout!("  kstats                - per-CPU statistics");
    shout!("");
    shout!("Editing: arrows, Home/End, Ctrl-A/E/U/K/L, Tab completion.");
}

fn cmd_ls(sh: &Shell, arg: &str) {
    let mut long = false;
    let mut path_arg = "";
    for tok in arg.split_whitespace() {
        if tok.starts_with('-') && tok.len() > 1 {
            for c in tok[1..].chars() {
                match c {
                    'l' => long = true,
                    'a' => {}
                    _ => {
                        shout!("ls: unknown option -{}", c);
                        return;
                    }
                }
            }
        } else {
            path_arg = tok;
        }
    }

    let mut pbuf = [0u8; MAX_PATH];
    let plen = if path_arg.is_empty() { sh.resolve(".", &mut pbuf) } else { sh.resolve(path_arg, &mut pbuf) };
    let path = path_str(&pbuf, plen);
    let mut entries = [FsEntry { name: [0; 32], size: 0, is_dir: 0 }; MAX_ENTRIES];
    let Some(n) = sys::fs_list(path, &mut entries) else {
        shout!("ls: cannot access '{}'", path);
        return;
    };

    // Сортировка по имени (вставками: записей мало).
    for i in 1..n {
        let mut j = i;
        while j > 0 && entry_name(&entries[j]).as_bytes() < entry_name(&entries[j - 1]).as_bytes() {
            entries.swap(j, j - 1);
            j -= 1;
        }
    }

    if long {
        shout!("total {}", n);
        for i in 0..n {
            let e = &entries[i];
            let name = entry_name(e);
            if e.is_dir != 0 {
                shout!("\x1b[1;34md           {}/\x1b[0m", name);
            } else {
                shout!("- {:>8}  {}", e.size, name);
            }
        }
        return;
    }

    let mut col = 0usize;
    for i in 0..n {
        let e = &entries[i];
        let name = entry_name(e);
        let dir = e.is_dir != 0;
        let w = name.len() + if dir { 1 } else { 0 };
        if col > 0 && col + 2 + w > 76 {
            sys::write_console(b"\n");
            col = 0;
        }
        if col > 0 {
            sys::write_console(b"  ");
            col += 2;
        }
        if dir {
            sys::write_console(b"\x1b[1;34m");
        } else {
            sys::write_console(b"\x1b[0m");
        }
        sys::write_console(name.as_bytes());
        if dir {
            sys::write_console(b"/");
        }
        sys::write_console(b"\x1b[0m");
        col += w;
    }
    if n == 0 {
        shout!("(empty)");
    } else {
        sys::write_console(b"\n");
    }
}

fn cmd_cat(sh: &Shell, arg: &str) {
    if arg.is_empty() {
        shout!("usage: cat <file>");
        return;
    }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    let mut buf = [0u8; 4096];
    let Some(n) = sys::fs_read(path, &mut buf) else {
        shout!("cat: cannot read '{}'", path);
        return;
    };
    sys::write_console(&buf[..n]);
    if n == 0 || buf[n - 1] != b'\n' {
        sys::write_console(b"\n");
    }
}

fn cmd_write(sh: &Shell, arg: &str, append: bool) {
    // split first token (path) and rest (text)
    let mut it = arg.splitn(2, char::is_whitespace);
    let Some(file) = it.next() else {
        shout!("usage: write <file> <text>");
        return;
    };
    let text = it.next().unwrap_or("").trim();
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(file, &mut pbuf);
    let path = path_str(&pbuf, plen);
    let mut data = [0u8; 4096];
    let mut len = 0usize;
    if append {
        if let Some(n) = sys::fs_read(path, &mut data) {
            len = n;
        }
    }
    let tb = text.as_bytes();
    let copy = core::cmp::min(tb.len(), data.len().saturating_sub(len));
    data[len..len + copy].copy_from_slice(&tb[..copy]);
    len += copy;
    if len < data.len() {
        data[len] = b'\n';
        len += 1;
    }
    if sys::fs_write(path, &data[..len]) {
        shout!("ok");
    } else {
        shout!("write: failed '{}'", path);
    }
}

fn cmd_mkdir(sh: &Shell, arg: &str) {
    if arg.is_empty() {
        shout!("usage: mkdir <path>");
        return;
    }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    if sys::fs_mkdir(path) {
        shout!("ok");
    } else {
        shout!("mkdir: failed '{}'", path);
    }
}

fn cmd_touch(sh: &Shell, arg: &str) {
    if arg.is_empty() {
        shout!("usage: touch <file>");
        return;
    }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    if sys::fs_stat(path).is_some() {
        shout!("ok");
        return;
    }
    let empty = [0u8; 1];
    if sys::fs_write(path, &empty[..0]) {
        shout!("ok");
    } else {
        shout!("touch: failed '{}'", path);
    }
}

fn cmd_rm(sh: &Shell, arg: &str) {
    if arg.is_empty() {
        shout!("usage: rm <path>");
        return;
    }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    if sys::fs_unlink(path) {
        shout!("ok");
    } else {
        shout!("rm: failed '{}'", path);
    }
}

fn cmd_rmdir(sh: &Shell, arg: &str) {
    if arg.is_empty() {
        shout!("usage: rmdir <path>");
        return;
    }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    match sys::fs_stat(path) {
        None => shout!("rmdir: no such path '{}'", path),
        Some(e) if e.is_dir == 0 => shout!("rmdir: not a directory '{}'", path),
        Some(_) => {
            if sys::fs_unlink(path) {
                shout!("ok");
            } else {
                shout!("rmdir: failed (directory not empty?)");
            }
        }
    }
}

fn cmd_cp(sh: &Shell, arg: &str) {
    let mut it = arg.split_whitespace();
    let (Some(src), Some(dst)) = (it.next(), it.next()) else {
        shout!("usage: cp <src> <dst>");
        return;
    };
    let mut sbuf = [0u8; MAX_PATH];
    let slen = sh.resolve(src, &mut sbuf);
    let sp = path_str(&sbuf, slen);
    let mut dbuf = [0u8; MAX_PATH];
    let dlen = sh.resolve(dst, &mut dbuf);
    let dp = path_str(&dbuf, dlen);
    let mut data = [0u8; 4096];
    let Some(n) = sys::fs_read(sp, &mut data) else {
        shout!("cp: cannot read '{}'", sp);
        return;
    };
    if sys::fs_write(dp, &data[..n]) {
        shout!("ok");
    } else {
        shout!("cp: cannot write '{}'", dp);
    }
}

fn cmd_mv(sh: &Shell, arg: &str) {
    let mut it = arg.split_whitespace();
    let (Some(src), Some(dst)) = (it.next(), it.next()) else {
        shout!("usage: mv <src> <dst>");
        return;
    };
    let mut sbuf = [0u8; MAX_PATH];
    let slen = sh.resolve(src, &mut sbuf);
    let sp = path_str(&sbuf, slen);
    let mut dbuf = [0u8; MAX_PATH];
    let dlen = sh.resolve(dst, &mut dbuf);
    let dp = path_str(&dbuf, dlen);
    if sys::fs_rename(sp, dp) {
        shout!("ok");
    } else {
        shout!("mv: failed");
    }
}

fn cmd_stat(sh: &Shell, arg: &str) {
    if arg.is_empty() {
        shout!("usage: stat <path>");
        return;
    }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    let Some(e) = sys::fs_stat(path) else {
        shout!("stat: not found '{}'", path);
        return;
    };
    let name = entry_name(&e);
    shout!("name: {}", name);
    shout!("type: {}", if e.is_dir != 0 { "dir" } else { "file" });
    shout!("size: {}", e.size);
}

const MAX_TREE_DEPTH: usize = 6;

fn cmd_df() {
    let Some(st) = sys::fs_stats() else {
        shout!("df: ext2 volume is not mounted");
        return;
    };
    let bsize = st.block_size as u64;
    let total_kb = st.blocks as u64 * bsize / 1024;
    let free_kb = st.free_blocks as u64 * bsize / 1024;
    let used_kb = total_kb.saturating_sub(free_kb);
    let pct = if st.blocks == 0 { 0 } else { (st.blocks - st.free_blocks) as u64 * 100 / st.blocks as u64 };
    shout!("Filesystem      1K-blocks      Used     Avail  Use%");
    shout!("ext2          {:>12} {:>9} {:>9} {:>3}%", total_kb, used_kb, free_kb, pct);
    shout!(
        "Inodes: {} used, {} free; block size: {} bytes",
        st.inodes - st.free_inodes,
        st.free_inodes,
        st.block_size
    );
}

fn tree_walk(path: &str, depth: usize) {
    if depth > MAX_TREE_DEPTH {
        for _ in 0..depth {
            sys::write_console(b"  ");
        }
        shout!("...");
        return;
    }
    let mut entries = [FsEntry { name: [0; 32], size: 0, is_dir: 0 }; MAX_ENTRIES];
    let Some(n) = sys::fs_list(path, &mut entries) else { return };
    for i in 0..n {
        let e = entries[i];
        for _ in 0..depth {
            sys::write_console(b"  ");
        }
        let name = entry_name(&e);
        if e.is_dir != 0 {
            shout!("{}/", name);
            if path.len() + 1 + name.len() < MAX_PATH {
                let mut cbuf = [0u8; MAX_PATH];
                let mut len = path.len();
                cbuf[..len].copy_from_slice(path.as_bytes());
                if len == 0 || cbuf[len - 1] != b'/' {
                    cbuf[len] = b'/';
                    len += 1;
                }
                cbuf[len..len + name.len()].copy_from_slice(name.as_bytes());
                len += name.len();
                cbuf[len] = 0;
                tree_walk(path_str(&cbuf, len), depth + 1);
            }
        } else {
            shout!("{}  {} bytes", name, e.size);
        }
    }
}

fn cmd_tree(sh: &Shell, arg: &str) {
    let target = if arg.is_empty() { "." } else { arg };
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(target, &mut pbuf);
    let path = path_str(&pbuf, plen);
    match sys::fs_stat(path) {
        None => {
            shout!("tree: no such path '{}'", path);
            return;
        }
        Some(e) if e.is_dir == 0 => {
            shout!("tree: not a directory '{}'", path);
            return;
        }
        Some(_) => {}
    }
    shout!("{}", path);
    tree_walk(path, 1);
}

fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(v)
}

fn role_for(name: &str) -> u64 {
    match name {
        "init" => 6,
        "selftest" => 3,
        "leaker" => 4,
        "shell" => 5,
        _ => 0,
    }
}

fn proc_args(arg: &str) -> Option<(&str, u64, u64)> {
    let mut it = arg.split_whitespace();
    let name = it.next()?;
    let a0 = match it.next() {
        Some(s) => parse_u64(s)?,
        None => role_for(name),
    };
    let a1 = match it.next() {
        Some(s) => parse_u64(s)?,
        None => 0,
    };
    Some((name, a0, a1))
}

fn cmd_run(arg: &str) {
    let Some((name, a0, a1)) = proc_args(arg) else {
        shout!("usage: run <name> [arg0] [arg1]");
        return;
    };
    match sys::spawn(name, a0, a1, 0) {
        Some(pid) => {
            shout!("run: '{}' -> pid {}", name, pid);
            match sys::wait(pid, sys::INF) {
                Some(code) => shout!("run: pid {} exited with {}", pid, code),
                None => shout!("run: wait failed for pid {}", pid),
            }
        }
        None => shout!("run: cannot load '{}'", name),
    }
}

fn cmd_spawn(arg: &str) {
    let Some((name, a0, a1)) = proc_args(arg) else {
        shout!("usage: spawn <name> [arg0] [arg1]");
        return;
    };
    match sys::spawn(name, a0, a1, 0) {
        Some(pid) => shout!("spawn: '{}' -> pid {}", name, pid),
        None => shout!("spawn: cannot load '{}'", name),
    }
}

fn cmd_kill(arg: &str) {
    let Some(s) = arg.split_whitespace().next() else {
        shout!("usage: kill <pid>");
        return;
    };
    let Some(pid) = parse_u64(s) else {
        shout!("kill: bad pid '{}'", s);
        return;
    };
    if sys::kill(pid) {
        shout!("killed pid {}", pid);
    } else {
        shout!("kill: cannot kill pid {}", pid);
    }
}

/// Забирает zombie-детей шелла, чтобы не занимать слоты процессов.
fn reap_children() {
    let me = sys::getpid() as u32;
    let mut ps = [sys::ProcInfo::EMPTY; 8];
    if let Some(n) = sys::proc_list(&mut ps) {
        for i in 0..n {
            let p = &ps[i];
            if p.parent == me && p.is_zombie() {
                let _ = sys::wait(p.pid as u64, 0);
            }
        }
    }
}

fn cmd_ps() {
    let mut ps = [sys::ProcInfo::EMPTY; 8];
    match sys::proc_list(&mut ps) {
        Some(n) => {
            shout!("PID  PPID  STATE   THR  NAME");
            for i in 0..n {
                let p = &ps[i];
                let state = if p.is_alive() {
                    "alive"
                } else if p.is_zombie() {
                    "zombie"
                } else {
                    "?"
                };
                shout!("{:>3}  {:>4}  {:<6}  {:>3}  {}", p.pid, p.parent, state, p.nthreads, p.name_str());
            }
        }
        None => shout!("ps: failed to read process table"),
    }
}

fn cmd_free() {
    let (used, free) = sys::mem_stats();
    let total = used + free;
    let kb = |p: u64| p * 4;
    shout!("        total        used        free");
    shout!("Mem: {:>10} KiB {:>10} KiB {:>10} KiB", kb(total), kb(used), kb(free));
    shout!("Pages: {} used, {} free", used, free);
}

fn cmd_uptime() {
    let ticks = sys::ticks();
    let t = ticks / TICK_HZ;
    shout!("up {}h {:02}m {:02}s ({} ticks @ {} Hz)", t / 3600, (t % 3600) / 60, t % 60, ticks, TICK_HZ);
}

fn cmd_history(sh: &Shell) {
    let n = sh.hist.len();
    if n == 0 {
        shout!("(history empty)");
        return;
    }
    for i in 0..n {
        let line = sh.hist.get(i);
        shout!("  {:>2}  {}", i + 1, core::str::from_utf8(line).unwrap_or("?"));
    }
}

fn cmd_sleep(arg: &str) {
    let Some(s) = arg.split_whitespace().next() else {
        shout!("usage: sleep <seconds>");
        return;
    };
    let Some(sec) = parse_u64(s) else {
        shout!("sleep: bad number '{}'", s);
        return;
    };
    // Ядро ограничивает один sleep 100_000 тиков (1000 с).
    sys::sleep(sec.saturating_mul(TICK_HZ).min(100_000));
}

fn cmd_gpt() {
    let mut parts = [sys::GptPartition::EMPTY; 32];
    match sys::gpt_list(&mut parts) {
        Some(n) => {
            shout!("GPT Partitions ({}):", n);
            shout!("  #  Type GUID                             First LBA    Last LBA    Size(MiB)  Name");
            for i in 0..n {
                let p = &parts[i];
                let tg = &p.type_guid;
                let mut nbuf = [0u8; 64];
                let nlen = p.write_name(&mut nbuf);
                let name = core::str::from_utf8(&nbuf[..nlen]).unwrap_or("?");
                // Оценка размера по 512-байтовым LBA (стандарт GPT).
                let size_mib = p.size_sectors() * 512 / (1024 * 1024);
                shout!(
                    "  {:<2} {:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x} {:>11} {:>11} {:>9}  {}",
                    i,
                    tg[3], tg[2], tg[1], tg[0],
                    tg[5], tg[4],
                    tg[7], tg[6],
                    tg[8], tg[9],
                    tg[10], tg[11], tg[12], tg[13], tg[14], tg[15],
                    p.first_lba, p.last_lba, size_mib, name
                );
            }
        }
        None => shout!("gpt: failed to read partitions"),
    }
}

fn cmd_kstats() {
    let mut stats = [sys::CpuStat::EMPTY; 8];
    match sys::cpu_stats(&mut stats) {
        Some(n) => {
            let (calls, replies, switches) = sys::kstats();
            shout!(
                "Kernel: ipc calls={} replies={} context switches={}",
                calls, replies, switches
            );
            shout!("CPU  Online  Ticks        IPIs       Switches");
            for i in 0..n {
                let s = &stats[i];
                shout!(
                    "  {:<2} {:<6} {:>12} {:>10} {:>12}",
                    s.cpu,
                    if s.is_online() { "yes" } else { "no" },
                    s.ticks,
                    s.ipis,
                    s.switches
                );
            }
        }
        None => shout!("kstats: failed to read CPU stats"),
    }
}

fn cmd_fastfetch(sh: &Shell) {

        shout!("                       $$\\                      ");
    shout!("                     $$$$ |                  ");
    shout!("$$\\    $$\\ $$\\    $$\\\\_$$ |   $$$$$$\\  $$$$$$\\  ");
    shout!("\\$$\\  $$  |\\$$\\  $$  | $$ |  $$  __$$\\ \\____$$\\ ");
    shout!(" \\$$\\$$  /  \\$$\\$$  /  $$ |  $$ |  \\__|$$$$$$$ |");
    shout!("  \\$$$  /    \\$$$  /   $$ |  $$ |     $$  __$$ |");
    shout!("   \\$  /      \\$  /  $$$$$$\\ $$ |     \\$$$$$$$ |");
    shout!("    \\_/        \\_/   \\______|\\__|      \\_______|");
    shout!("");


    let ticks = sys::ticks();
    let t = ticks / TICK_HZ;
    let (used_pages, free_pages) = sys::mem_stats();

    let mut cpus = [sys::CpuStat::EMPTY; 8];
    let mut cpu_total = 0usize;
    let mut cpu_online = 0usize;
    if let Some(n) = sys::cpu_stats(&mut cpus) {
        cpu_total = n;
        for i in 0..n {
            if cpus[i].is_online() {
                cpu_online += 1;
            }
        }
    }

    let mut procs = [sys::ProcInfo::EMPTY; 8];
    let mut proc_total = 0usize;
    let mut proc_alive = 0usize;
    if let Some(n) = sys::proc_list(&mut procs) {
        proc_total = n;
        for i in 0..n {
            if procs[i].is_alive() {
                proc_alive += 1;
            }
        }
    }

    shout!("  OS:      rvos (no_std)");
    shout!("  Kernel:  aarch64 monolithic, SMP");
    shout!("  Shell:   rvsh");
    shout!("  Host:    QEMU virt / Qualcomm SM6375");
    shout!("  CPUs:    {} online / {} max", cpu_online, cpu_total);
    shout!("  Uptime:  {}h {:02}m {:02}s", t / 3600, (t % 3600) / 60, t % 60);
    shout!(
        "  Memory:  {} / {} MiB used",
        used_pages * 4 / 1024,
        (used_pages + free_pages) * 4 / 1024
    );
    shout!("  Procs:   {} alive / {} slots", proc_alive, proc_total);
    shout!("  CWD:     {}", sh.cwd_str());

    let mut entries = [FsEntry { name: [0; 32], size: 0, is_dir: 0 }; MAX_ENTRIES];
    if let Some(n) = sys::fs_list("/", &mut entries) {
        shout!("  Root:    {} entries", n);
    }
    if let Some(st) = sys::fs_stats() {
        let free_kb = st.free_blocks as u64 * st.block_size as u64 / 1024;
        let total_kb = st.blocks as u64 * st.block_size as u64 / 1024;
        shout!("  Disk:    {} of {} KiB free", free_kb, total_kb);
    }

    shout!("  Colors:  \x1b[41m  \x1b[42m  \x1b[43m  \x1b[44m  \x1b[45m  \x1b[46m  \x1b[47m  \x1b[0m");
}

pub fn run() -> ! {
    shout!("rvsh: simple shell (type 'help')");
    let mut sh = Shell::new();
    let mut line = [0u8; MAX_LINE];
    loop {
        reap_children();
        let n = read_command(&mut sh, &mut line);
        if n == 0 {
            continue;
        }
        let s = core::str::from_utf8(&line[..n]).unwrap_or("");
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        let mut parts = s.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        match cmd {
            "help" => print_help(),
            "ls" => cmd_ls(&sh, arg),
            "ll" => {
                let mut b = [0u8; MAX_LINE];
                let a = if arg.is_empty() {
                    "-l"
                } else {
                    sys::fmt_into(&mut b, format_args!("-l {}", arg))
                };
                cmd_ls(&sh, a);
            }
            "cd" => {
                let target = if arg.is_empty() { "/" } else { arg };
                let mut pbuf = [0u8; MAX_PATH];
                let plen = sh.resolve(target, &mut pbuf);
                let p = path_str(&pbuf, plen);
                // Корень всегда существует как директория: проверяем через ФС только остальные пути.
                if p == "/" {
                    sh.set_cwd(p);
                } else {
                    match sys::fs_stat(p) {
                        Some(e) if e.is_dir != 0 => sh.set_cwd(p),
                        Some(_) => shout!("cd: not a directory: {}", p),
                        None => shout!("cd: no such path: {}", p),
                    }
                }
            }
            "fastfetch" | "neofetch" => cmd_fastfetch(&sh),
            "pwd" => shout!("{}", sh.cwd_str()),
            "cat" => cmd_cat(&sh, arg),
            "write" => cmd_write(&sh, arg, false),
            "append" => cmd_write(&sh, arg, true),
            "mkdir" => cmd_mkdir(&sh, arg),
            "rmdir" => cmd_rmdir(&sh, arg),
            "touch" => cmd_touch(&sh, arg),
            "rm" => cmd_rm(&sh, arg),
            "cp" => cmd_cp(&sh, arg),
            "mv" => cmd_mv(&sh, arg),
            "stat" => cmd_stat(&sh, arg),
            "tree" => cmd_tree(&sh, arg),
            "df" => cmd_df(),
            "echo" => shout!("{}", arg),
            "clear" => sys::write_console(b"\x1b[2J\x1b[H"),
            "history" => cmd_history(&sh),
            "uname" => shout!("rvos aarch64 rvsh (no_std)"),
            "uptime" => cmd_uptime(),
            "free" => cmd_free(),
            "sleep" => cmd_sleep(arg),
            "ps" => cmd_ps(),
            "run" => cmd_run(arg),
            "spawn" => cmd_spawn(arg),
            "kill" => cmd_kill(arg),
            "exit" => sys::exit(0),
            "gpt" => cmd_gpt(),
            "kstats" => cmd_kstats(),
            _ => shout!("unknown command: {} (type 'help')", cmd),
        }
    }
}
