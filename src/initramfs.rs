//! Initramfs (cpio newc + gzip) parser.
//! Загружается:
//! 1. С UFS (GPT ESP partition) — основной путь для телефона
//! 2. Fallback: от загрузчика через DTB (chosen/linux,initrd-start/end) — QEMU, fastboot boot
//! 3. Fallback: RAM (если загрузчик загрузил initrd напрямую в память)

use crate::drivers::gpt;
use crate::drivers::ufs;
use crate::pmm;
use core::{slice, str};

/// Заголовок cpio newc (ASCII hex).
#[repr(C, packed)]
struct CpioHeader {
    magic: [u8; 6],      // "070701"
    ino: [u8; 8],
    mode: [u8; 8],
    uid: [u8; 8],
    gid: [u8; 8],
    nlink: [u8; 8],
    mtime: [u8; 8],
    filesize: [u8; 8],
    devmajor: [u8; 8],
    devminor: [u8; 8],
    rdevmajor: [u8; 8],
    rdevminor: [u8; 8],
    namesize: [u8; 8],
    check: [u8; 8],
}

const CPIO_MAGIC: &[u8; 6] = b"070701";
const TRAILER_NAME: &str = "TRAILER!!!";

/// Имя файла initramfs на ESP разделе (без ведущего '/')
const INITRAMFS_FILENAME: &str = "initramfs.cpio";

/// Парсит 8-байтное hex-число (big-endian ASCII).
fn parse_hex8(b: &[u8]) -> usize {
    let s = str::from_utf8(b).unwrap_or("");
    usize::from_str_radix(s, 16).unwrap_or(0)
}

/// Запись файла в initramfs.
#[derive(Clone, Copy)]
pub struct InitramfsFile {
    /// Имя файла (макс. 63 байта + нуль-терминатор).
    pub name: [u8; 64],
    /// Длина имени (без нуль-терминатора).
    pub name_len: usize,
    /// Указатель на данные (внутри GUNZIP_BUF или исходного буфера).
    pub data: &'static [u8],
}

static mut FILES: [Option<InitramfsFile>; 32] = [const { None }; 32];
static mut FILES_COUNT: usize = 0;

/// Пробует найти initramfs на UFS ESP: читает первые 4 KiB с ESP и ищет
/// cpio magic "070701". Возвращает (lba, sectors, offset) если найдено.
/// Использует ufs_read_sectors напрямую (не требует GPT).
fn probe_from_ufs() -> Option<(u64, u64, usize)> {
    // UFS должен быть готов (READY=true)
    if !ufs::ufs_get_capacity().is_ok() {
        crate::kprintln!("initramfs: UFS not ready, skipping ESP probe");
        return None;
    }

    // Находим ESP раздел через GPT (нужен для LBA/size)
    let esp_info = match gpt::gpt_esp_info() {
        Some(info) => info,
        None => {
            crate::kprintln!("initramfs: ESP partition not found in GPT");
            return None;
        }
    };
    let (esp_lba, esp_sectors) = esp_info;

    // Читаем первые 4 KiB (или 1 сектор, если он больше 4 KiB)
    let block_size = ufs::ufs_block_size();
    let read_bytes = core::cmp::max(4096, block_size);
    let sectors_to_read = ((read_bytes + block_size - 1) / block_size) as u16;

    // Используем стек-массив максимального размера (блок UFS <= 4096, 4 KiB = 4096)
    let mut buf = [0u8; 4096];
    let read_len = core::cmp::min(read_bytes, buf.len());
    if let Err(_) = ufs::ufs_read_sectors(esp_lba, sectors_to_read, &mut buf[..read_len]) {
        crate::kprintln!("initramfs: failed to read ESP sector 0");
        return None;
    }

    // Ищем cpio magic "070701" в буфере
    const CPIO_MAGIC: &[u8; 6] = b"070701";
    let mut cpio_offset = None;
    for i in 0..buf.len().saturating_sub(6) {
        if &buf[i..i+6] == CPIO_MAGIC {
            cpio_offset = Some(i);
            break;
        }
    }
    let cpio_offset = match cpio_offset {
        Some(o) => o,
        None => {
            crate::kprintln!("initramfs: cpio magic not found in first 4 KiB of ESP");
            return None;
        }
    };
    crate::kprintln!("initramfs: probe OK, cpio at ESP LBA {} offset {}", esp_lba, cpio_offset);
    Some((esp_lba, esp_sectors, cpio_offset))
}

/// Загружает initramfs с UFS (GPT ESP partition).
/// Возвращает true если успешно загрузил и распаковал.
fn try_load_from_ufs() -> bool {
    let (esp_lba, esp_sectors, cpio_offset) = match probe_from_ufs() {
        Some(info) => info,
        None => return false,
    };
    crate::kprintln!("initramfs: loading from UFS ESP (LBA {}..{}, {} sectors)",
                     esp_lba, esp_lba + esp_sectors - 1, esp_sectors);

    // Оцениваем размер: читаем весь ESP (ограничен MAX_UNCOMPRESSED)
    let block_size = ufs::ufs_block_size();
    let esp_total_bytes = esp_sectors * block_size as u64;
    if esp_total_bytes > MAX_UNCOMPRESSED as u64 {
        crate::kprintln!("initramfs: ESP too large ({} > {} bytes)", esp_total_bytes, MAX_UNCOMPRESSED);
        return false;
    }

    // Выделяем буфер для всего ESP
    let size = esp_total_bytes as usize;
    let dst = match pmm::alloc_contiguous(size) {
        Some(p) => p,
        None => {
            crate::kprintln!("initramfs: OOM allocating {} bytes for ESP", size);
            return false;
        }
    };

    // Читаем весь ESP
    let sectors_to_read = esp_sectors as u16;
    if let Err(_) = ufs::ufs_read_sectors(esp_lba, sectors_to_read, unsafe { slice::from_raw_parts_mut(dst as *mut u8, size) }) {
        crate::kprintln!("initramfs: failed to read full ESP");
        return false;
    }

    // Сдвигаем указатель на cpio offset
    let cpio_ptr = unsafe { (dst as *const u8).add(cpio_offset) };
    let cpio_size = size - cpio_offset;
    let data = unsafe { slice::from_raw_parts(cpio_ptr, cpio_size) };

    let Some(uncompressed) = decompress(data) else {
        crate::kprintln!("initramfs: decompress failed");
        return false;
    };

    // Парсим cpio
    parse_cpio(uncompressed);
    crate::kprintln!("initramfs: loaded {} files from UFS ESP", unsafe { FILES_COUNT });
    true
}

/// Инициализация: пробует DTB /chosen (bootloader-provided initramfs для текущего slot),
/// затем UFS ESP (fallback для standalone boot), затем RAM.
/// Логгирует выбранный источник.
pub fn init(fdt: &crate::fdt::BootInfo) {
    // 1. Сначала DTB /chosen — загрузчик знает правильный slot и кладёт нужный initramfs
    let (start, end) = match (fdt.initrd_start, fdt.initrd_end) {
        (Some(s), Some(e)) if e > s => (s, e),
        _ => {
            crate::kprintln!("initramfs: no initrd in DTB /chosen, trying UFS ESP");
            // 2. Fallback: UFS ESP partition
            if try_load_from_ufs() {
                crate::kprintln!("initramfs: source = UFS ESP");
                return;
            }
            crate::kprintln!("initramfs: UFS ESP failed, source = NONE (no initramfs loaded)");
            return;
        }
    };
    crate::kprintln!("initramfs: source = DTB /chosen ({:#x}..{:#x}, {} KiB)",
                     start, end, (end - start) / 1024);

    // Копируем в память ядра (чтобы не зависеть от карты памяти загрузчика).
    let size = end - start;
    let dst = match pmm::alloc_contiguous(size) {
        Some(p) => p,
        None => {
            crate::kprintln!("initramfs: OOM allocating {} bytes", size);
            return;
        }
    };
    unsafe { core::ptr::copy_nonoverlapping(start as *const u8, dst as *mut u8, size) };

    // DEBUG: показываем первые 32 байта
    let first_bytes = unsafe { core::slice::from_raw_parts(dst as *const u8, core::cmp::min(size, 32)) };
    crate::kprintln!("initramfs: first 32 bytes: {:02x?}", first_bytes);

    // Данные уже лежат в памяти из PMM (dst), поэтому дополнительный
    // статический буфер не нужен: PMM-память не освобождается.
    let data = unsafe { slice::from_raw_parts(dst as *const u8, size) };
    let Some(uncompressed) = decompress(data) else {
        crate::kprintln!("initramfs: decompress failed");
        return;
    };

    parse_cpio(uncompressed);
    crate::kprintln!("initramfs: loaded {} files from DTB initrd", unsafe { FILES_COUNT });
}

/// Возвращает распакованный cpio, живущий в PMM-памяти (никогда не освобождается).
/// Несжатые данные используются на месте, gzip распаковывается в свежий буфер.
fn decompress(data: &[u8]) -> Option<&'static [u8]> {
    if data.len() >= 2 && data[0] == 0x1f && data[1] == 0x8b {
        // Пробуем ёмкости от разумной стартовой до MAX_UNCOMPRESSED.
        let mut cap = core::cmp::max(data.len().saturating_mul(16), 1 << 20);
        cap = core::cmp::min(cap, MAX_UNCOMPRESSED);
        loop {
            let dst = pmm::alloc_contiguous(cap)?;
            let out = unsafe { slice::from_raw_parts_mut(dst as *mut u8, cap) };
            if let Some(len) = gunzip(data, out) {
                return Some(unsafe { slice::from_raw_parts(dst as *const u8, len) });
            }
            if cap >= MAX_UNCOMPRESSED {
                return None;
            }
            cap = core::cmp::min(cap.saturating_mul(2), MAX_UNCOMPRESSED);
        }
    } else {
        if data.len() > MAX_UNCOMPRESSED {
            return None;
        }
        // SAFETY: буфер выделен из PMM и не освобождается, поэтому живёт вечно.
        Some(unsafe { core::mem::transmute::<&[u8], &'static [u8]>(data) })
    }
}

/// Поиск файла по имени (без ведущего '/').
pub fn find(name: &str) -> Option<&'static [u8]> {
    let name_bytes = name.as_bytes();
    unsafe {
        for f in FILES.iter().take(FILES_COUNT) {
            if let Some(file) = f {
                if file.name_len == name_bytes.len() && file.name[..file.name_len] == *name_bytes {
                    return Some(file.data);
                }
            }
        }
    }
    None
}

/// Список всех файлов (для отладки).
pub fn list() {
    unsafe {
        for f in FILES.iter().take(FILES_COUNT) {
            if let Some(file) = f {
                let name_str = core::str::from_utf8(&file.name[..file.name_len]).unwrap_or("<bad>");
                crate::kprintln!("  /{} ({} bytes)", name_str, file.data.len());
            }
        }
    }
}

// --- gzip (RFC 1952) minimal decoder ---

/// Максимальный размер распакованного initramfs (64 MiB).
const MAX_UNCOMPRESSED: usize = 64 * 1024 * 1024;

/// Распаковывает gzip (только stored blocks) в предвыделенный буфер.
/// Возвращает длину распакованных данных или None при ошибке.
fn gunzip(data: &[u8], out_buf: &mut [u8]) -> Option<usize> {
    if data.len() < 10 {
        return None;
    }
    let mut i = 10;
    let flg = data[3];
    if flg & 0x04 != 0 {
        if i + 2 > data.len() { return None; }
        let xlen = u16::from_le_bytes([data[i], data[i+1]]) as usize;
        i += 2 + xlen;
    }
    if flg & 0x08 != 0 { while i < data.len() && data[i] != 0 { i += 1; } i += 1; }
    if flg & 0x10 != 0 { while i < data.len() && data[i] != 0 { i += 1; } i += 1; }
    if flg & 0x02 != 0 { i += 2; }

    let mut out_len = 0;
    while i < data.len() {
        if i + 1 >= data.len() { break; }
        let bfinal = data[i] & 1;
        let btype = (data[i] >> 1) & 3;
        i += 1;
        if btype == 0 {
            if i + 4 > data.len() { break; }
            let len = u16::from_le_bytes([data[i], data[i+1]]) as usize;
            let nlen = u16::from_le_bytes([data[i+2], data[i+3]]) as usize;
            i += 4;
            if len != (!nlen & 0xffff) { break; }
            if i + len > data.len() { break; }
            if out_len + len > out_buf.len() { return None; }
            out_buf[out_len..out_len+len].copy_from_slice(&data[i..i+len]);
            out_len += len;
            i += len;
            if bfinal != 0 { break; }
        } else {
            crate::kprintln!("initramfs: deflate block not supported, need stored blocks");
            return None;
        }
    }
    Some(out_len)
}

// --- cpio newc parser ---

/// data должен указывать на статический буфер (GUNZIP_BUF), поэтому безопасно
/// привести к 'static.
fn parse_cpio(data: &'static [u8]) {
    let mut offset = 0;
    while offset < data.len() {
        if offset + core::mem::size_of::<CpioHeader>() > data.len() {
            break;
        }
        let hdr = unsafe { &*(data[offset..].as_ptr() as *const CpioHeader) };
        if &hdr.magic != CPIO_MAGIC {
            crate::kprintln!("initramfs: bad magic at offset {}", offset);
            break;
        }
        let namesize = parse_hex8(&hdr.namesize);
        let filesize = parse_hex8(&hdr.filesize);
        let hdr_size = core::mem::size_of::<CpioHeader>();
        let name_start = offset + hdr_size;
        let name_end = name_start + namesize;
        if name_end > data.len() { break; }
        let name_bytes = &data[name_start..name_end - 1];
        let name = str::from_utf8(name_bytes).unwrap_or("");
        // Имя в cpio включает null-терминатор и выравнивается на 4 байта.
        // data_start = name_start + align_up(namesize, 4)
        let name_padded = (namesize + 3) & !3;
        let data_start = name_start + name_padded;
        let data_end = data_start + filesize;
        if data_end > data.len() { break; }
        let file_data = &data[data_start..data_end];

        if name == TRAILER_NAME {
            break;
        }
        if !name.is_empty() && filesize > 0 {
            // Копируем имя в фиксированный буфер.
            let mut name_buf = [0u8; 64];
            let name_bytes = name.as_bytes();
            let nlen = name_bytes.len().min(63);
            name_buf[..nlen].copy_from_slice(&name_bytes[..nlen]);
            unsafe {
                if FILES_COUNT < FILES.len() {
                    FILES[FILES_COUNT] = Some(InitramfsFile {
                        name: name_buf,
                        name_len: nlen,
                        data: file_data,
                    });
                    FILES_COUNT += 1;
                }
            }
        }
        // Следующий заголовок выровнен на 4 байта
        offset = (data_end + 3) & !3;
    }
}