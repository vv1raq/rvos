use crate::sys::{self, FsEntry};

const MAX_LINE: usize = 256;
const MAX_PATH: usize = 128;
const MAX_ENTRIES: usize = 64;

/// Вывод шелла без префикса `[pid N]` (он остаётся только у логов ядра/сервисов).
macro_rules! shout {
    ($($arg:tt)*) => {{
        let mut b = [0u8; 256];
        let s = sys::fmt_into(&mut b, format_args!("{}\n", format_args!($($arg)*)));
        sys::write_console(s.as_bytes());
    }};
}

struct Shell {
    cwd: [u8; MAX_PATH],
    cwd_len: usize,
}

impl Shell {
    fn new() -> Self {
        let mut s = Self { cwd: [0; MAX_PATH], cwd_len: 1 };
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
        if self.cwd_len == 0 { self.cwd[0] = b'/'; self.cwd_len = 1; }
    }

    fn resolve(&self, arg: &str, out: &mut [u8; MAX_PATH]) -> usize {
        let mut tmp = [0u8; MAX_PATH];
        let mut len = 0usize;
        if arg.starts_with('/') {
            tmp[0] = b'/'; len = 1;
        } else {
            let c = self.cwd_str().as_bytes();
            let n = core::cmp::min(c.len(), MAX_PATH - 1);
            tmp[..n].copy_from_slice(&c[..n]);
            len = n;
            if len == 0 { tmp[0]=b'/'; len=1; }
        }
        let start = if arg.starts_with('/') { 1 } else { 0 };
        for part in arg[start..].split('/') {
            if part.is_empty() || part == "." { continue; }
            if part == ".." {
                // go up
                if len > 1 {
                    if tmp[len-1] == b'/' { len -= 1; }
                    while len > 1 && tmp[len-1] != b'/' { len -= 1; }
                    if len > 1 && tmp[len-1] == b'/' { len -= 1; }
                    if len == 0 { tmp[0]=b'/'; len=1; }
                }
                continue;
            }
            if len > 1 && tmp[len-1] != b'/' { if len < MAX_PATH-1 { tmp[len]=b'/'; len+=1; } }
            let bytes = part.as_bytes();
            let copy = core::cmp::min(bytes.len(), MAX_PATH - 1 - len);
            tmp[len..len+copy].copy_from_slice(&bytes[..copy]);
            len += copy;
        }
        if len == 0 { tmp[0]=b'/'; len=1; }
        // trim trailing slash except root
        if len > 1 && tmp[len-1] == b'/' { len -= 1; }
        out[..len].copy_from_slice(&tmp[..len]);
        out[len] = 0;
        len
    }
}

fn path_str<'a>(buf: &'a [u8; MAX_PATH], len: usize) -> &'a str {
    core::str::from_utf8(&buf[..len]).unwrap_or("/")
}

fn print_help() {
    shout!("Commands:");
    shout!("  help                  - show this help");
    shout!("  ls [path]             - list directory");
    shout!("  cd <path>             - change directory");
    shout!("  pwd                   - print current directory");
    shout!("  cat <file>            - print file contents");
    shout!("  write <file> <text>   - create/overwrite file with text");
    shout!("  append <file> <text>  - append text to file");
    shout!("  mkdir <path>          - create directory");
    shout!("  touch <file>          - create empty file");
    shout!("  rm <path>             - remove file or empty directory");
    shout!("  cp <src> <dst>        - copy file");
    shout!("  mv <src> <dst>        - move/rename file");
    shout!("  stat <path>           - show file info");
    shout!("  echo <text>           - print text");
    shout!("  clear                 - clear screen (ANSI)");
    shout!("  exit                  - exit shell");
    shout!("  fastfetch             - show system info");
}

fn cmd_ls(sh: &Shell, arg: &str) {
    let mut pbuf = [0u8; MAX_PATH];
    let plen = if arg.is_empty() { sh.resolve(".", &mut pbuf) } else { sh.resolve(arg, &mut pbuf) };
    let path = path_str(&pbuf, plen);
    let mut entries = [FsEntry { name: [0;32], size: 0, is_dir: 0 }; MAX_ENTRIES];
    let Some(n) = sys::fs_list(path, &mut entries) else {
        shout!("ls: cannot access '{}'", path);
        return;
    };
    for i in 0..n {
        let e = &entries[i];
        let name_len = e.name.iter().position(|&c| c==0).unwrap_or(32);
        let name = core::str::from_utf8(&e.name[..name_len]).unwrap_or("?");
        if e.is_dir != 0 {
            shout!("{:<12}  <DIR>", name);
        } else {
            shout!("{:<12}  {} bytes", name, e.size);
        }
    }
    if n == 0 { shout!("(empty)"); }
}

fn cmd_cat(sh: &Shell, arg: &str) {
    if arg.is_empty() { shout!("usage: cat <file>"); return; }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    let mut buf = [0u8; 4096];
    let Some(n) = sys::fs_read(path, &mut buf) else {
        shout!("cat: cannot read '{}'", path);
        return;
    };
    sys::write_console(&buf[..n]);
    if n == 0 || buf[n-1] != b'\n' { sys::write_console(b"\n"); }
}

fn cmd_write(sh: &Shell, arg: &str, append: bool) {
    // split first token (path) and rest (text)
    let mut it = arg.splitn(2, char::is_whitespace);
    let Some(file) = it.next() else { shout!("usage: write <file> <text>"); return; };
    let text = it.next().unwrap_or("").trim();
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(file, &mut pbuf);
    let path = path_str(&pbuf, plen);
    let mut data = [0u8; 4096];
    let mut len = 0usize;
    if append {
        if let Some(n) = sys::fs_read(path, &mut data) { len = n; }
    }
    let tb = text.as_bytes();
    let copy = core::cmp::min(tb.len(), data.len().saturating_sub(len));
    data[len..len+copy].copy_from_slice(&tb[..copy]);
    len += copy;
    if len < data.len() { data[len] = b'\n'; len += 1; }
    if sys::fs_write(path, &data[..len]) { shout!("ok"); } else { shout!("write: failed '{}'", path); }
}

fn cmd_mkdir(sh: &Shell, arg: &str) {
    if arg.is_empty() { shout!("usage: mkdir <path>"); return; }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    if sys::fs_mkdir(path) { shout!("ok"); } else { shout!("mkdir: failed '{}'", path); }
}

fn cmd_touch(sh: &Shell, arg: &str) {
    if arg.is_empty() { shout!("usage: touch <file>"); return; }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    if sys::fs_stat(path).is_some() { shout!("ok"); return; }
    let empty = [0u8; 1];
    if sys::fs_write(path, &empty[..0]) { shout!("ok"); } else { shout!("touch: failed '{}'", path); }
}

fn cmd_rm(sh: &Shell, arg: &str) {
    if arg.is_empty() { shout!("usage: rm <path>"); return; }
    let mut pbuf = [0u8; MAX_PATH];
    let plen = sh.resolve(arg, &mut pbuf);
    let path = path_str(&pbuf, plen);
    if sys::fs_unlink(path) { shout!("ok"); } else { shout!("rm: failed '{}'", path); }
}

fn cmd_cp(sh: &Shell, arg: &str) {
    let mut it = arg.split_whitespace();
    let (Some(src), Some(dst)) = (it.next(), it.next()) else { shout!("usage: cp <src> <dst>"); return; };
    let mut sbuf=[0u8;MAX_PATH]; let slen=sh.resolve(src,&mut sbuf); let sp=path_str(&sbuf,slen);
    let mut dbuf=[0u8;MAX_PATH]; let dlen=sh.resolve(dst,&mut dbuf); let dp=path_str(&dbuf,dlen);
    let mut data=[0u8;4096];
    let Some(n)=sys::fs_read(sp,&mut data) else { shout!("cp: cannot read '{}'", sp); return; };
    if sys::fs_write(dp,&data[..n]) { shout!("ok"); } else { shout!("cp: cannot write '{}'", dp); }
}

fn cmd_mv(sh: &Shell, arg: &str) {
    let mut it = arg.split_whitespace();
    let (Some(src), Some(dst)) = (it.next(), it.next()) else { shout!("usage: mv <src> <dst>"); return; };
    let mut sbuf=[0u8;MAX_PATH]; let slen=sh.resolve(src,&mut sbuf); let sp=path_str(&sbuf,slen);
    let mut dbuf=[0u8;MAX_PATH]; let dlen=sh.resolve(dst,&mut dbuf); let dp=path_str(&dbuf,dlen);
    if sys::fs_rename(sp,dp) { shout!("ok"); } else { shout!("mv: failed"); }
}

fn cmd_stat(sh: &Shell, arg: &str) {
    if arg.is_empty() { shout!("usage: stat <path>"); return; }
    let mut pbuf=[0u8;MAX_PATH]; let plen=sh.resolve(arg,&mut pbuf); let path=path_str(&pbuf,plen);
    let Some(e)=sys::fs_stat(path) else { shout!("stat: not found '{}'", path); return; };
    let n=e.name.iter().position(|&c|c==0).unwrap_or(12);
    let name=core::str::from_utf8(&e.name[..n]).unwrap_or("?");
    shout!("name: {}", name);
    shout!("type: {}", if e.is_dir!=0 { "dir" } else { "file" });
    shout!("size: {}", e.size);
}
fn cmd_fastfetch(sh: &Shell) {
    // Логотип v1ra
    shout!("               _           ");
    shout!(" __   ____   _/ |_ __ __ _ ");
    shout!(" \\ \\ / /\\ \\ / / | '__/ _` |");
    shout!("  \\ V /  \\ V /| | | | (_| |");
    shout!("   \\_/    \\_/ |_|_|  \\__,_|");
    shout!("");

    // Информация о системе
    shout!("  OS:      rvos (no_std)");
    shout!("  Arch:    aarch64");
    shout!("  Shell:   rvsh");
    shout!("  CWD:     {}", sh.cwd_str());

    let mut entries = [FsEntry { name: [0;32], size: 0, is_dir: 0 }; MAX_ENTRIES];
    if let Some(n) = sys::fs_list("/", &mut entries) {
        shout!("  Root:    {} entries", n);
    }

    shout!("  Colors:  \x1b[41m  \x1b[42m  \x1b[43m  \x1b[44m  \x1b[45m  \x1b[46m  \x1b[47m  \x1b[0m");
}
pub fn run() -> ! {
    shout!("rvsh: simple shell (type 'help')");
    let mut sh = Shell::new();
    let mut line = [0u8; MAX_LINE];
    loop {
        // prompt
        sys::write_console(b"rvsh:");
        sys::write_console(sh.cwd_str().as_bytes());
        sys::write_console(b"$ ");
        let n = sys::read_line(&mut line);
        if n == 0 { continue; }
        let s = core::str::from_utf8(&line[..n]).unwrap_or("");
        let s = s.trim();
        if s.is_empty() { continue; }
        let mut parts = s.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        match cmd {
            "help" => print_help(),
            "ls" => cmd_ls(&sh, arg),
            "cd" => {
                let target = if arg.is_empty() { "/" } else { arg };
                let mut pbuf=[0u8;MAX_PATH]; let plen=sh.resolve(target,&mut pbuf); let p=path_str(&pbuf,plen);
                // Корень всегда существует как директория: проверяем через ФС только остальные пути.
                if p == "/" {
                    sh.set_cwd(p);
                } else {
                    match sys::fs_stat(p) {
                        Some(e) if e.is_dir!=0 => sh.set_cwd(p),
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
            "touch" => cmd_touch(&sh, arg),
            "rm" => cmd_rm(&sh, arg),
            "cp" => cmd_cp(&sh, arg),
            "mv" => cmd_mv(&sh, arg),
            "stat" => cmd_stat(&sh, arg),
            "echo" => shout!("{}", arg),
            "clear" => sys::write_console(b"\x1b[2J\x1b[H"),
            "exit" => sys::exit(0),
            _ => shout!("unknown command: {} (type 'help')", cmd),
        }
    }
}
