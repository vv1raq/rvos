//! Системные вызовы ядра (svc #0): номер в x8, аргументы x0..x4, результат x0 (0 = успех), данные x1..x5.
use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const USER_BASE: usize = 0x40_0000_0000;
/// Окно разделяемой памяти (должно совпадать с syscall.rs ядра).
pub const SHM_BASE: usize = USER_BASE + 0x10_0000;
/// Окно анонимной памяти (куча, стеки потоков).
pub const HEAP_BASE: usize = USER_BASE + 0x20_0000;

pub const INF: u64 = u64::MAX; // таймаут: ждать бесконечно (0 — не ждать)
pub const NO_CAP: u64 = u64::MAX;

// Коды ошибок ядра (статус в x0)
pub const ERR_INVAL: u64 = u64::MAX;
pub const ERR_DEAD: u64 = u64::MAX - 1;
pub const ERR_NOREPLY: u64 = u64::MAX - 2;
pub const ERR_BUSY: u64 = u64::MAX - 3;
pub const ERR_TIMEOUT: u64 = u64::MAX - 4;
pub const ERR_CANCELED: u64 = u64::MAX - 5;
pub const ERR_AGAIN: u64 = u64::MAX - 6;
pub const ERR_NOMEM: u64 = u64::MAX - 7;

const SYS_YIELD: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_EXIT: u64 = 2;
const SYS_GETPID: u64 = 3;
const SYS_SLEEP: u64 = 4;
const SYS_TICKS: u64 = 5;
const SYS_CALL: u64 = 6;
const SYS_RECV: u64 = 7;
const SYS_REPLY: u64 = 8;
const SYS_SHM_MAP: u64 = 9;
const SYS_SHM_CREATE: u64 = 12;
const SYS_EP_CREATE: u64 = 13;
const SYS_MAP_ANON: u64 = 14;
const SYS_UNMAP: u64 = 15;
const SYS_THREAD_CREATE: u64 = 16;
const SYS_THREAD_EXIT: u64 = 17;
const SYS_GETTID: u64 = 18;
const SYS_FUTEX_WAIT: u64 = 19;
const SYS_FUTEX_WAKE: u64 = 20;
const SYS_CANCEL: u64 = 21;
const SYS_SET_PRIO: u64 = 22;
const SYS_CAP_DROP: u64 = 23;
const SYS_READ: u64 = 28;
// Legacy FS-номера оставлены для shell (ядро их больше не реализует — initramfs read-only).
const SYS_FS_LIST: u64 = 29;
const SYS_FS_READ: u64 = 30;
const SYS_FS_WRITE: u64 = 31;
const SYS_FS_MKDIR: u64 = 32;
const SYS_FS_UNLINK: u64 = 33;
const SYS_FS_STAT: u64 = 34;
const SYS_FS_RENAME: u64 = 36;
const SYS_FS_STATS: u64 = 42;
const SYS_GPT_LIST: u64 = 43;
const SYS_GPT_FIND_BY_TYPE: u64 = 44;
const SYS_GPT_FIND_BY_NAME: u64 = 45;
const SYS_CPU_STATS: u64 = 46;
const SYS_PROC_LIST: u64 = 47;
const SYS_KILL: u64 = 48;
const SYS_SPAWN: u64 = 37;
const SYS_WAIT: u64 = 38;
const SYS_MEM_STATS: u64 = 39;
const SYS_KSTATS: u64 = 40;
const SYS_WRITE_RAW: u64 = 41;

#[inline(always)]
fn svc(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> [u64; 6] {
    let mut x0 = a0;
    let mut x1 = a1;
    let mut x2 = a2;
    let mut x3 = a3;
    let mut x4 = a4;
    let x5: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") nr,
            inout("x0") x0,
            inout("x1") x1,
            inout("x2") x2,
            inout("x3") x3,
            inout("x4") x4,
            out("x5") x5,
            options(nostack),
        );
    }
    [x0, x1, x2, x3, x4, x5]
}

pub fn write_raw(b: &[u8]) {
    let mut off = 0;
    while off < b.len() {
        let n = core::cmp::min(b.len() - off, 200);
        svc(SYS_WRITE, b.as_ptr() as u64 + off as u64, n as u64, 0, 0, 0);
        off += n;
    }
}

/// Вывод без префикса `[pid N]` — для промпта, эха ввода и `cat`.
pub fn write_console(b: &[u8]) {
    let mut off = 0;
    while off < b.len() {
        let n = core::cmp::min(b.len() - off, 200);
        svc(SYS_WRITE_RAW, b.as_ptr() as u64 + off as u64, n as u64, 0, 0, 0);
        off += n;
    }
}

struct Out {
    buf: [u8; 160],
    len: usize,
}

impl Out {
    fn flush(&mut self) {
        if self.len > 0 {
            write_raw(&self.buf[..self.len]);
            self.len = 0;
        }
    }
}

impl Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &c in s.as_bytes() {
            if self.len == self.buf.len() {
                self.flush();
            }
            self.buf[self.len] = c;
            self.len += 1;
        }
        Ok(())
    }
}

pub fn print_args(args: fmt::Arguments) {
    let mut o = Out { buf: [0; 160], len: 0 };
    let _ = o.write_fmt(args);
    o.flush();
}

#[macro_export]
macro_rules! uprintln {
    ($($arg:tt)*) => { $crate::sys::print_args(format_args!("{}\n", format_args!($($arg)*))) };
}

/// Форматирует в буфер и возвращает строку (для отрисовки текста).
pub fn fmt_into<'a>(buf: &'a mut [u8], args: fmt::Arguments) -> &'a str {
    struct W<'b> {
        buf: &'b mut [u8],
        len: usize,
    }
    impl Write for W<'_> {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let b = s.as_bytes();
            let n = core::cmp::min(b.len(), self.buf.len() - self.len);
            self.buf[self.len..self.len + n].copy_from_slice(&b[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut w = W { buf: &mut *buf, len: 0 };
    let _ = w.write_fmt(args);
    let n = w.len;
    let b: &'a [u8] = buf;
    core::str::from_utf8(&b[..n]).unwrap_or("?")
}

pub fn exit(code: u64) -> ! {
    svc(SYS_EXIT, code, 0, 0, 0, 0);
    loop {}
}

pub fn sleep(ticks: u64) {
    svc(SYS_SLEEP, ticks, 0, 0, 0, 0);
}

/// Сообщение IPC (раскладка совпадает с UMsg ядра): 4 слова + буфер данных + capability.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Msg {
    pub w: [u64; 4],
    pub cap: u64, // отправка: handle передаваемой capability (нужен GRANT) или NO_CAP; приём: новый handle или NO_CAP
    pub buf: u64, // адрес буфера данных
    pub len: u64, // отправка: байт; приём: ёмкость буфера на входе, принято на выходе
    pub from: u64, // приём: pid отправителя
}

impl Msg {
    pub const fn new() -> Msg {
        Msg { w: [0; 4], cap: NO_CAP, buf: 0, len: 0, from: 0 }
    }
    /// Сообщение с данными из буфера.
    pub fn with_data(w: [u64; 4], data: &[u8]) -> Msg {
        Msg { w, cap: NO_CAP, buf: data.as_ptr() as u64, len: data.len() as u64, from: 0 }
    }
    /// Структура приёма с буфером заданной ёмкости.
    pub fn with_buf(buf: &mut [u8]) -> Msg {
        Msg { w: [0; 4], cap: NO_CAP, buf: buf.as_mut_ptr() as u64, len: buf.len() as u64, from: 0 }
    }
}

/// Синхронный вызов: отправить `send`, дождаться ответа в `recv`. Возвращает статус (0 — успех).
pub fn call(h: u64, send: &Msg, recv: &mut Msg, timeout: u64) -> u64 {
    svc(SYS_CALL, h, send as *const Msg as u64, recv as *mut Msg as u64, timeout, 0)[0]
}

/// Принять сообщение (timeout: 0 — не ждать, INF — бесконечно).
pub fn recv(h: u64, recv: &mut Msg, timeout: u64) -> u64 {
    svc(SYS_RECV, h, recv as *mut Msg as u64, timeout, 0, 0)[0]
}

/// Ответить на последний принятый запрос.
pub fn reply(send: &Msg) -> u64 {
    svc(SYS_REPLY, send as *const Msg as u64, 0, 0, 0, 0)[0]
}

pub fn yield_now() {
    svc(SYS_YIELD, 0, 0, 0, 0, 0);
}

pub fn ticks() -> u64 {
    svc(SYS_TICKS, 0, 0, 0, 0, 0)[0]
}

pub fn getpid() -> u64 {
    svc(SYS_GETPID, 0, 0, 0, 0, 0)[0]
}

pub fn gettid() -> u64 {
    svc(SYS_GETTID, 0, 0, 0, 0, 0)[0]
}

/// Создать объект разделяемой памяти; возвращает handle (права MAP и GRANT).
pub fn shm_create(pages: u64) -> Option<u64> {
    let r = svc(SYS_SHM_CREATE, pages, 0, 0, 0, 0);
    if r[0] == 0 {
        Some(r[1])
    } else {
        None
    }
}

/// Создать endpoint; возвращает handle (SEND, RECV и GRANT).
pub fn ep_create() -> Option<u64> {
    let r = svc(SYS_EP_CREATE, 0, 0, 0, 0, 0);
    if r[0] == 0 {
        Some(r[1])
    } else {
        None
    }
}

/// Отобразить `pages` анонимных обнулённых страниц по адресу `va` (в окне HEAP).
pub fn map_anon(va: usize, pages: usize) -> bool {
    svc(SYS_MAP_ANON, va as u64, pages as u64, 0, 0, 0)[0] == 0
}

/// Снять отображение, которое начинается с `va` (anon/shm); память возвращается системе.
pub fn unmap(va: usize) -> bool {
    svc(SYS_UNMAP, va as u64, 0, 0, 0, 0)[0] == 0
}

/// Новый поток процесса: стартует в `entry(arg)` со стеком, вершина которого `sp`. Возвращает tid.
pub fn thread_create(entry: extern "C" fn(u64) -> !, sp: usize, arg: u64) -> Option<u64> {
    let r = svc(SYS_THREAD_CREATE, entry as usize as u64, sp as u64, arg, 0, 0);
    if r[0] == 0 {
        Some(r[1])
    } else {
        None
    }
}

/// Завершить только этот поток (последний поток завершает процесс).
pub fn thread_exit(code: u64) -> ! {
    svc(SYS_THREAD_EXIT, code, 0, 0, 0, 0);
    loop {}
}

/// Futex: если *addr == expected — уснуть до futex_wake/таймаута; иначе ERR_AGAIN.
pub fn futex_wait(addr: &AtomicU32, expected: u32, timeout: u64) -> u64 {
    svc(SYS_FUTEX_WAIT, addr as *const AtomicU32 as u64, expected as u64, timeout, 0, 0)[0]
}

/// Разбудить до `n` потоков, ждущих `addr`. Возвращает, сколько разбужено.
pub fn futex_wake(addr: &AtomicU32, n: u64) -> u64 {
    svc(SYS_FUTEX_WAKE, addr as *const AtomicU32 as u64, n, 0, 0, 0)[1]
}

/// Прервать ожидание IPC/futex у потока своего процесса (тот получит ERR_CANCELED).
pub fn cancel(tid: u64) -> u64 {
    svc(SYS_CANCEL, tid, 0, 0, 0, 0)[0]
}

/// Приоритет потока 0..=7 (tid = u64::MAX — текущий). Верхняя граница задаётся ядром для процесса.
pub fn set_prio(tid: u64, prio: u64) -> u64 {
    svc(SYS_SET_PRIO, tid, prio, 0, 0, 0)[0]
}

pub fn cap_drop(h: u64) -> bool {
    svc(SYS_CAP_DROP, h, 0, 0, 0, 0)[0] == 0
}

pub fn shm_map(h: u64, va: usize) -> bool {
    svc(SYS_SHM_MAP, h, va as u64, 0, 0, 0)[0] == 0
}

pub fn read(buf: &mut [u8]) -> usize {
    let r = svc(SYS_READ, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0);
    if r[0] == u64::MAX { 0 } else { r[0] as usize }
}

/// Создать процесс из ELF в initramfs (`name`, например "shell" -> "bin/shell").
/// `max_prio` — верхняя граница приоритета потоков (0 — по умолчанию).
pub fn spawn(name: &str, arg0: u64, arg1: u64, max_prio: u64) -> Option<u64> {
    let r = svc(
        SYS_SPAWN,
        name.as_ptr() as u64,
        name.len() as u64,
        arg0,
        arg1,
        max_prio,
    );
    if r[0] == 0 { Some(r[1]) } else { None }
}

/// Дождаться завершения ребёнка и забрать код выхода (None — ошибка или таймаут).
pub fn wait(pid: u64, timeout: u64) -> Option<u64> {
    let r = svc(SYS_WAIT, pid, timeout, 0, 0, 0);
    if r[0] == 0 { Some(r[1]) } else { None }
}

/// (занятые страницы, свободные страницы).
pub fn mem_stats() -> (u64, u64) {
    let r = svc(SYS_MEM_STATS, 0, 0, 0, 0, 0);
    (r[0], r[1])
}

/// (IPC-вызовы, ответы, переключения контекста).
pub fn kstats() -> (u64, u64, u64) {
    let r = svc(SYS_KSTATS, 0, 0, 0, 0, 0);
    (r[0], r[1], r[2])
}

/// Per-CPU статистика (wire-формат ядра: 32 байта).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CpuStat {
    pub online: u32,
    pub cpu: u32,
    pub ticks: u64,
    pub ipis: u64,
    pub switches: u64,
}

impl CpuStat {
    pub const EMPTY: CpuStat = CpuStat {
        online: 0,
        cpu: 0,
        ticks: 0,
        ipis: 0,
        switches: 0,
    };

    pub fn is_online(&self) -> bool {
        self.online != 0
    }
}

/// Заполняет `out` статистикой по CPU. Возвращает число записей.
pub fn cpu_stats(out: &mut [CpuStat]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    let r = svc(SYS_CPU_STATS, out.as_mut_ptr() as u64, out.len() as u64, 0, 0, 0);
    if r[0] == u64::MAX {
        None
    } else {
        Some(r[0] as usize)
    }
}

/// Запись таблицы процессов (wire-формат ядра: 32 байта).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: u32,
    pub state: u32, // 1 — живой, 2 — zombie
    pub nthreads: u32,
    pub name: [u8; 16],
}

impl ProcInfo {
    pub const EMPTY: ProcInfo = ProcInfo {
        pid: 0,
        parent: 0,
        state: 0,
        nthreads: 0,
        name: [0; 16],
    };

    pub fn is_alive(&self) -> bool {
        self.state == 1
    }

    pub fn is_zombie(&self) -> bool {
        self.state == 2
    }

    pub fn name_str(&self) -> &str {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

/// Снимок таблицы процессов. Возвращает число записей.
pub fn proc_list(out: &mut [ProcInfo]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    let r = svc(SYS_PROC_LIST, out.as_mut_ptr() as u64, out.len() as u64, 0, 0, 0);
    if r[0] == u64::MAX {
        None
    } else {
        Some(r[0] as usize)
    }
}

/// Принудительно завершить процесс `pid` (SIGKILL).
pub fn kill(pid: u64) -> bool {
    svc(SYS_KILL, pid, 0, 0, 0, 0)[0] == 0
}

/// true — предыдущий Enter пришёл как CR, и следующий LF нужно проглотить.
static SKIP_LF: AtomicBool = AtomicBool::new(false);

pub fn read_line(buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    while n + 1 < buf.len() {
        let mut c = [0u8; 1];
        let got = read(&mut c);
        if got == 0 {
            sleep(1);
            continue;
        }
        let b = c[0];
        // CRLF: LF сразу после CR уже завершил строку — пропускаем его,
        // иначе следующий промпт выглядел бы как пустая команда.
        if b == b'\n' && SKIP_LF.swap(false, Ordering::Relaxed) {
            continue;
        }
        SKIP_LF.store(false, Ordering::Relaxed);
        // Enter на последовательном терминале приходит как CR, в pipe/файле — как LF.
        if b == b'\r' || b == b'\n' {
            SKIP_LF.store(b == b'\r', Ordering::Relaxed);
            write_console(b"\n");
            break;
        }
        if b == 8 || b == 127 {
            if n > 0 {
                n -= 1;
                write_console(b"\x08 \x08");
            }
            continue;
        }
        if b >= 0x20 && b < 0x7f {
            buf[n] = b;
            n += 1;
            write_console(&c);
        }
    }
    buf[n] = 0;
    n
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FsEntry {
    pub name: [u8; 32],
    pub size: u32,
    pub is_dir: u32,
}

pub fn fs_list(path: &str, out: &mut [FsEntry]) -> Option<usize> {
    let r = svc(SYS_FS_LIST, path.as_ptr() as u64, path.len() as u64, out.as_mut_ptr() as u64, out.len() as u64, 0);
    if r[0] == u64::MAX { None } else { Some(r[0] as usize) }
}

pub fn fs_read(path: &str, out: &mut [u8]) -> Option<usize> {
    let r = svc(SYS_FS_READ, path.as_ptr() as u64, path.len() as u64, out.as_mut_ptr() as u64, out.len() as u64, 0);
    if r[0] == u64::MAX { None } else { Some(r[0] as usize) }
}

pub fn fs_write(path: &str, data: &[u8]) -> bool {
    svc(SYS_FS_WRITE, path.as_ptr() as u64, path.len() as u64, data.as_ptr() as u64, data.len() as u64, 0)[0] == 0
}

pub fn fs_mkdir(path: &str) -> bool {
    svc(SYS_FS_MKDIR, path.as_ptr() as u64, path.len() as u64, 0, 0, 0)[0] == 0
}

pub fn fs_unlink(path: &str) -> bool {
    svc(SYS_FS_UNLINK, path.as_ptr() as u64, path.len() as u64, 0, 0, 0)[0] == 0
}

pub fn fs_stat(path: &str) -> Option<FsEntry> {
    let mut e = FsEntry { name: [0;32], size: 0, is_dir: 0 };
    let r = svc(SYS_FS_STAT, path.as_ptr() as u64, path.len() as u64, &mut e as *mut _ as u64, 0, 0);
    if r[0] == u64::MAX { None } else { Some(e) }
}

pub fn fs_rename(old: &str, new: &str) -> bool {
    svc(SYS_FS_RENAME, old.as_ptr() as u64, old.len() as u64, new.as_ptr() as u64, new.len() as u64, 0)[0] == 0
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FsStats {
    pub block_size: u32,
    pub blocks: u32,
    pub free_blocks: u32,
    pub inodes: u32,
    pub free_inodes: u32,
}

pub fn fs_stats() -> Option<FsStats> {
    let mut st = FsStats { block_size: 0, blocks: 0, free_blocks: 0, inodes: 0, free_inodes: 0 };
    let r = svc(SYS_FS_STATS, &mut st as *mut _ as u64, 0, 0, 0, 0);
    if r[0] == u64::MAX { None } else { Some(st) }
}

pub fn putc(b: u8) {
    let buf = [b];
    write_raw(&buf);
}

/// Отладочный вывод через SYS_WRITE (проходит через консоль), только для отладки.
pub fn dbg_print(s: &str) {
    let _ = print_args(format_args!("{}\n", s));
}

/// GPT Partition entry (wire format: 80 байт).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GptPartition {
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
    pub name: [u16; 16], // UTF-16LE, максимум 16 символов
}

impl GptPartition {
    pub const EMPTY: GptPartition = GptPartition {
        type_guid: [0; 16],
        unique_guid: [0; 16],
        first_lba: 0,
        last_lba: 0,
        attributes: 0,
        name: [0; 16],
    };

    /// Декодирует имя раздела (UTF-16LE -> UTF-8) в `buf`, возвращает длину в байтах.
    pub fn write_name(&self, buf: &mut [u8]) -> usize {
        let len = self.name.iter().position(|&c| c == 0).unwrap_or(self.name.len());
        let mut n = 0usize;
        for &u in &self.name[..len] {
            let cp = u as u32;
            if (0xD800..=0xDFFF).contains(&cp) {
                continue; // одиночные суррогаты пропускаем
            }
            let mut tmp = [0u8; 3];
            let need = if cp < 0x80 {
                tmp[0] = cp as u8;
                1
            } else if cp < 0x800 {
                tmp[0] = 0xC0 | (cp >> 6) as u8;
                tmp[1] = 0x80 | (cp & 0x3F) as u8;
                2
            } else {
                tmp[0] = 0xE0 | (cp >> 12) as u8;
                tmp[1] = 0x80 | ((cp >> 6) & 0x3F) as u8;
                tmp[2] = 0x80 | (cp & 0x3F) as u8;
                3
            };
            if n + need > buf.len() {
                break;
            }
            buf[n..n + need].copy_from_slice(&tmp[..need]);
            n += need;
        }
        n
    }

    pub fn size_sectors(&self) -> u64 {
        self.last_lba.saturating_sub(self.first_lba) + 1
    }

    pub fn is_esp(&self) -> bool {
        const ESP_GUID: [u8; 16] = [
            0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11,
            0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
        ];
        self.type_guid == ESP_GUID
    }
}

/// Список GPT разделов. Возвращает количество найденных разделов.
pub fn gpt_list(out: &mut [GptPartition]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    let r = svc(SYS_GPT_LIST, out.as_mut_ptr() as u64, out.len() as u64, 0, 0, 0);
    if r[0] == u64::MAX {
        None
    } else {
        Some(r[0] as usize)
    }
}

/// Найти раздел по Type GUID.
pub fn gpt_find_by_type(guid: &[u8; 16]) -> Option<GptPartition> {
    let mut part = GptPartition::EMPTY;
    let r = svc(SYS_GPT_FIND_BY_TYPE, guid.as_ptr() as u64, &mut part as *mut _ as u64, 0, 0, 0);
    if r[0] == u64::MAX {
        None
    } else {
        Some(part)
    }
}

/// Найти раздел по имени.
pub fn gpt_find_by_name(name: &str) -> Option<GptPartition> {
    let mut part = GptPartition::EMPTY;
    let r = svc(SYS_GPT_FIND_BY_NAME, name.as_ptr() as u64, name.len() as u64, &mut part as *mut _ as u64, 0, 0);
    if r[0] == u64::MAX {
        None
    } else {
        Some(part)
    }
}
