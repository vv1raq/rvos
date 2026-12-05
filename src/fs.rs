//! Minimal ext2 (rev 1) filesystem on top of the polled virtio-blk driver.
//!
//! Supports: mount, `ls`, read, write/create/truncate, `mkdir`, `rm` (files and
//! empty directories), `stat`, `rename`.
//!
//! On-disk format: block size 1..4 KiB, 32-bit file sizes, classic group
//! descriptors, direct and single-indirect blocks, filetype directory entries.
//! Not supported: double/triple indirect blocks, htree (`dir_index`) lookups,
//! extended attributes, sparse writes, >4 GiB files. Names are limited to 31
//! bytes (the `FsEntry` ABI), so longer entries are not shown by `ls` and
//! cannot be opened.
use crate::{
    sync::SpinLock,
    virtio_blk::{self, SECTOR_SIZE},
};

pub const MAX_PATH: usize = 128;
pub const MAX_NAME: usize = 32; // 31 bytes + NUL
const MAX_PARTS: usize = 16;
const MAX_ENTRIES: usize = 64;
const MAX_BLOCK_SIZE: usize = 4096;
const MAX_INODE_SIZE: usize = 256;
const MAX_FILE_SIZE: usize = 64 * 1024;

const EXT2_MAGIC: u16 = 0xEF53;
const ROOT_INO: u32 = 2;
const INCOMPAT_FILETYPE: u32 = 0x0002;

const S_IFMT: u16 = 0xF000;
const S_IFREG: u16 = 0x8000;
const S_IFDIR: u16 = 0x4000;
const PERM_FILE: u16 = 0o644;
const PERM_DIR: u16 = 0o755;

// Inode field offsets.
const INO_MODE: usize = 0;
const INO_SIZE: usize = 4;
const INO_LINKS: usize = 26;
const INO_BLOCKS: usize = 28;
const INO_BLOCK: usize = 40; // i_block[15]
const INO_SIZE_HIGH: usize = 108;

// Directory entry file types.
const FT_REG: u8 = 1;
const FT_DIR: u8 = 2;

#[derive(Clone, Copy)]
pub struct FsEntry {
    pub name: [u8; MAX_NAME],
    pub size: u32,
    pub is_dir: bool,
    pub ino: u32,
}

impl FsEntry {
    pub const fn empty() -> Self {
        Self { name: [0; MAX_NAME], size: 0, is_dir: false, ino: 0 }
    }

    pub fn name_str(&self) -> &str {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(MAX_NAME);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

#[derive(Clone, Copy)]
pub struct FsStats {
    pub block_size: u32,
    pub blocks: u32,
    pub free_blocks: u32,
    pub inodes: u32,
    pub free_inodes: u32,
}

struct Ext2 {
    mounted: bool,
    block_size: u32,
    first_data_block: u32,
    blocks_per_group: u32,
    inodes_per_group: u32,
    inode_size: u32,
    blocks_count: u32,
    inodes_count: u32,
    groups: u32,
    filetype: bool,
    free_blocks: u32,
    free_inodes: u32,
}

impl Ext2 {
    const fn new() -> Self {
        Self {
            mounted: false,
            block_size: 1024,
            first_data_block: 1,
            blocks_per_group: 0,
            inodes_per_group: 0,
            inode_size: 128,
            blocks_count: 0,
            inodes_count: 0,
            groups: 0,
            filetype: false,
            free_blocks: 0,
            free_inodes: 0,
        }
    }
}

static FS: SpinLock<Ext2> = SpinLock::new(Ext2::new());

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn set_le16(b: &mut [u8], o: usize, v: u16) {
    let x = v.to_le_bytes();
    b[o] = x[0];
    b[o + 1] = x[1];
}
fn set_le32(b: &mut [u8], o: usize, v: u32) {
    let x = v.to_le_bytes();
    b[o..o + 4].copy_from_slice(&x);
}

// ---- raw block device access -------------------------------------------------

fn read_bytes(off: u64, buf: &mut [u8]) -> Result<(), ()> {
    let mut done = 0usize;
    while done < buf.len() {
        let pos = off + done as u64;
        let sector = pos / SECTOR_SIZE as u64;
        let idx = (pos % SECTOR_SIZE as u64) as usize;
        let mut sec = [0u8; SECTOR_SIZE];
        virtio_blk::read_sector(sector, &mut sec)?;
        let n = core::cmp::min(SECTOR_SIZE - idx, buf.len() - done);
        buf[done..done + n].copy_from_slice(&sec[idx..idx + n]);
        done += n;
    }
    Ok(())
}

fn write_bytes(off: u64, buf: &[u8]) -> Result<(), ()> {
    let mut done = 0usize;
    while done < buf.len() {
        let pos = off + done as u64;
        let sector = pos / SECTOR_SIZE as u64;
        let idx = (pos % SECTOR_SIZE as u64) as usize;
        let n = core::cmp::min(SECTOR_SIZE - idx, buf.len() - done);
        let mut sec = [0u8; SECTOR_SIZE];
        if idx != 0 || n != SECTOR_SIZE {
            virtio_blk::read_sector(sector, &mut sec)?;
        }
        sec[idx..idx + n].copy_from_slice(&buf[done..done + n]);
        virtio_blk::write_sector(sector, &sec)?;
        done += n;
    }
    Ok(())
}

fn block_offset(fs: &Ext2, block: u32) -> u64 {
    block as u64 * fs.block_size as u64
}

fn read_block(fs: &Ext2, block: u32, buf: &mut [u8; MAX_BLOCK_SIZE]) -> Result<(), ()> {
    let bs = fs.block_size as usize;
    read_bytes(block_offset(fs, block), &mut buf[..bs])
}

fn write_block(fs: &Ext2, block: u32, buf: &[u8; MAX_BLOCK_SIZE]) -> Result<(), ()> {
    let bs = fs.block_size as usize;
    write_bytes(block_offset(fs, block), &buf[..bs])
}

fn zero_block(fs: &Ext2, block: u32) -> Result<(), ()> {
    let zero = [0u8; MAX_BLOCK_SIZE];
    write_block(fs, block, &zero)
}

// ---- superblock / group descriptors ------------------------------------------

fn write_free_counts(fs: &Ext2) -> Result<(), ()> {
    let mut b = [0u8; 8];
    set_le32(&mut b, 0, fs.free_blocks);
    set_le32(&mut b, 4, fs.free_inodes);
    write_bytes(1024 + 12, &b)
}

fn gdt_offset(fs: &Ext2, group: u32) -> u64 {
    (fs.first_data_block as u64 + 1) * fs.block_size as u64 + group as u64 * 32
}

fn read_gd(fs: &Ext2, group: u32, gd: &mut [u8; 32]) -> Result<(), ()> {
    if group >= fs.groups {
        return Err(());
    }
    read_bytes(gdt_offset(fs, group), gd)
}

fn write_gd(fs: &Ext2, group: u32, gd: &[u8; 32]) -> Result<(), ()> {
    if group >= fs.groups {
        return Err(());
    }
    write_bytes(gdt_offset(fs, group), gd)
}

// ---- inodes ------------------------------------------------------------------

fn inode_pos(fs: &Ext2, ino: u32) -> Result<u64, ()> {
    if ino == 0 || ino > fs.inodes_count {
        return Err(());
    }
    let idx = ino - 1;
    let group = idx / fs.inodes_per_group;
    let within = idx % fs.inodes_per_group;
    let mut gd = [0u8; 32];
    read_gd(fs, group, &mut gd)?;
    let table = le32(&gd, 8);
    Ok(block_offset(fs, table) + within as u64 * fs.inode_size as u64)
}

fn read_inode(fs: &Ext2, ino: u32, buf: &mut [u8; MAX_INODE_SIZE]) -> Result<(), ()> {
    let pos = inode_pos(fs, ino)?;
    let n = fs.inode_size as usize;
    *buf = [0u8; MAX_INODE_SIZE];
    read_bytes(pos, &mut buf[..n])
}

fn write_inode(fs: &Ext2, ino: u32, buf: &[u8; MAX_INODE_SIZE]) -> Result<(), ()> {
    let pos = inode_pos(fs, ino)?;
    let n = fs.inode_size as usize;
    write_bytes(pos, &buf[..n])
}

fn ino_mode(b: &[u8]) -> u16 {
    le16(b, INO_MODE)
}
fn set_ino_mode(b: &mut [u8], mode: u16) {
    set_le16(b, INO_MODE, mode);
}
fn ino_is_dir(b: &[u8]) -> bool {
    ino_mode(b) & S_IFMT == S_IFDIR
}
fn ino_size(b: &[u8]) -> u32 {
    le32(b, INO_SIZE)
}
fn set_ino_size(b: &mut [u8], size: u32) {
    set_le32(b, INO_SIZE, size);
    set_le32(b, INO_SIZE_HIGH, 0);
}
fn ino_links(b: &[u8]) -> u16 {
    le16(b, INO_LINKS)
}
fn set_ino_links(b: &mut [u8], n: u16) {
    set_le16(b, INO_LINKS, n);
}
fn ino_blocks(b: &[u8]) -> u32 {
    le32(b, INO_BLOCKS)
}
fn set_ino_blocks(b: &mut [u8], n: u32) {
    set_le32(b, INO_BLOCKS, n);
}
fn ino_block(b: &[u8], i: usize) -> u32 {
    le32(b, INO_BLOCK + i * 4)
}
fn set_ino_block(b: &mut [u8], i: usize, v: u32) {
    set_le32(b, INO_BLOCK + i * 4, v);
}

fn indirect_per_block(fs: &Ext2) -> u32 {
    fs.block_size / 4
}

/// Maps a logical file block to a physical one (`None` for a hole).
fn map_block(fs: &Ext2, inode: &[u8; MAX_INODE_SIZE], logical: u32) -> Result<Option<u32>, ()> {
    if logical < 12 {
        let b = ino_block(inode, logical as usize);
        return Ok(if b == 0 { None } else { Some(b) });
    }
    let idx = logical - 12;
    if idx >= indirect_per_block(fs) {
        return Err(()); // double indirect is not supported
    }
    let ind = ino_block(inode, 12);
    if ind == 0 {
        return Ok(None);
    }
    let mut buf = [0u8; MAX_BLOCK_SIZE];
    read_block(fs, ind, &mut buf)?;
    let b = le32(&buf, idx as usize * 4);
    Ok(if b == 0 { None } else { Some(b) })
}

fn set_map_block(
    fs: &mut Ext2,
    inode: &mut [u8; MAX_INODE_SIZE],
    logical: u32,
    block: u32,
) -> Result<(), ()> {
    if logical < 12 {
        set_ino_block(inode, logical as usize, block);
        return Ok(());
    }
    let idx = logical - 12;
    if idx >= indirect_per_block(fs) {
        return Err(());
    }
    let mut ind = ino_block(inode, 12);
    if ind == 0 {
        ind = alloc_block(fs)?;
        set_ino_block(inode, 12, ind);
    }
    let mut buf = [0u8; MAX_BLOCK_SIZE];
    read_block(fs, ind, &mut buf)?;
    set_le32(&mut buf, idx as usize * 4, block);
    write_block(fs, ind, &buf)
}

// ---- allocation --------------------------------------------------------------

fn alloc_block(fs: &mut Ext2) -> Result<u32, ()> {
    for group in 0..fs.groups {
        let mut gd = [0u8; 32];
        read_gd(fs, group, &mut gd)?;
        if le16(&gd, 12) == 0 {
            continue;
        }
        let bitmap = le32(&gd, 0);
        let mut map = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, bitmap, &mut map)?;
        let group_start = fs.first_data_block + group * fs.blocks_per_group;
        let remain = fs.blocks_count - group_start;
        let group_blocks = core::cmp::min(fs.blocks_per_group, remain);
        for i in 0..group_blocks {
            let byte = (i / 8) as usize;
            let bit = (i % 8) as u8;
            if map[byte] & (1 << bit) == 0 {
                map[byte] |= 1 << bit;
                write_block(fs, bitmap, &map)?;
                let free = le16(&gd, 12) - 1;
                set_le16(&mut gd, 12, free);
                write_gd(fs, group, &gd)?;
                fs.free_blocks -= 1;
                write_free_counts(fs)?;
                let block = group_start + i;
                zero_block(fs, block)?;
                return Ok(block);
            }
        }
    }
    Err(())
}

fn free_block(fs: &mut Ext2, block: u32) -> Result<(), ()> {
    if block < fs.first_data_block {
        return Err(());
    }
    let rel = block - fs.first_data_block;
    let group = rel / fs.blocks_per_group;
    let i = rel % fs.blocks_per_group;
    let mut gd = [0u8; 32];
    read_gd(fs, group, &mut gd)?;
    let bitmap = le32(&gd, 0);
    let mut map = [0u8; MAX_BLOCK_SIZE];
    read_block(fs, bitmap, &mut map)?;
    let byte = (i / 8) as usize;
    let bit = (i % 8) as u8;
    if map[byte] & (1 << bit) != 0 {
        map[byte] &= !(1 << bit);
        write_block(fs, bitmap, &map)?;
        let free = le16(&gd, 12) + 1;
        set_le16(&mut gd, 12, free);
        write_gd(fs, group, &gd)?;
        fs.free_blocks += 1;
        write_free_counts(fs)?;
    }
    Ok(())
}

fn alloc_inode(fs: &mut Ext2, is_dir: bool) -> Result<u32, ()> {
    for group in 0..fs.groups {
        let mut gd = [0u8; 32];
        read_gd(fs, group, &mut gd)?;
        if le16(&gd, 14) == 0 {
            continue;
        }
        let group_start = group * fs.inodes_per_group;
        let remain = fs.inodes_count - group_start;
        let group_inodes = core::cmp::min(fs.inodes_per_group, remain);
        let bitmap = le32(&gd, 4);
        let mut map = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, bitmap, &mut map)?;
        for i in 0..group_inodes {
            let byte = (i / 8) as usize;
            let bit = (i % 8) as u8;
            if map[byte] & (1 << bit) == 0 {
                map[byte] |= 1 << bit;
                write_block(fs, bitmap, &map)?;
                let free_inodes = le16(&gd, 14) - 1;
                set_le16(&mut gd, 14, free_inodes);
                if is_dir {
                    let dirs = le16(&gd, 16) + 1;
                    set_le16(&mut gd, 16, dirs);
                }
                write_gd(fs, group, &gd)?;
                fs.free_inodes -= 1;
                write_free_counts(fs)?;
                let ino = group_start + i + 1;
                let zero = [0u8; MAX_INODE_SIZE];
                write_inode(fs, ino, &zero)?;
                return Ok(ino);
            }
        }
    }
    Err(())
}

fn free_inode(fs: &mut Ext2, ino: u32, was_dir: bool) -> Result<(), ()> {
    let idx = ino - 1;
    let group = idx / fs.inodes_per_group;
    let i = idx % fs.inodes_per_group;
    let mut gd = [0u8; 32];
    read_gd(fs, group, &mut gd)?;
    let bitmap = le32(&gd, 4);
    let mut map = [0u8; MAX_BLOCK_SIZE];
    read_block(fs, bitmap, &mut map)?;
    let byte = (i / 8) as usize;
    let bit = (i % 8) as u8;
    if map[byte] & (1 << bit) != 0 {
        map[byte] &= !(1 << bit);
        write_block(fs, bitmap, &map)?;
        let free_inodes = le16(&gd, 14) + 1;
        set_le16(&mut gd, 14, free_inodes);
        if was_dir && le16(&gd, 16) > 0 {
            let dirs = le16(&gd, 16) - 1;
            set_le16(&mut gd, 16, dirs);
        }
        write_gd(fs, group, &gd)?;
        fs.free_inodes += 1;
        write_free_counts(fs)?;
    }
    let zero = [0u8; MAX_INODE_SIZE];
    write_inode(fs, ino, &zero)
}

/// Frees all data blocks of an inode (direct + single indirect) and clears the
/// block pointers. Returns an error if double/triple indirect blocks are present,
/// since this minimal implementation cannot free them.
fn free_inode_data(fs: &mut Ext2, inode: &mut [u8; MAX_INODE_SIZE]) -> Result<(), ()> {
    if ino_block(inode, 13) != 0 || ino_block(inode, 14) != 0 {
        return Err(());
    }
    for i in 0..12 {
        let b = ino_block(inode, i);
        if b != 0 {
            free_block(fs, b)?;
            set_ino_block(inode, i, 0);
        }
    }
    let ind = ino_block(inode, 12);
    if ind != 0 {
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, ind, &mut buf)?;
        let per = indirect_per_block(fs);
        for j in 0..per {
            let b = le32(&buf, j as usize * 4);
            if b != 0 {
                free_block(fs, b)?;
            }
        }
        free_block(fs, ind)?;
        set_ino_block(inode, 12, 0);
    }
    set_ino_blocks(inode, 0);
    Ok(())
}

// ---- directory entries -------------------------------------------------------

fn dir_entry_size(name_len: usize) -> usize {
    (8 + name_len + 3) & !3
}

fn dir_name_len(fs: &Ext2, buf: &[u8], off: usize) -> usize {
    if fs.filetype {
        buf[off + 6] as usize
    } else {
        le16(buf, off + 6) as usize
    }
}

fn dir_write_entry(
    fs: &Ext2,
    buf: &mut [u8; MAX_BLOCK_SIZE],
    off: usize,
    rec_len: usize,
    ino: u32,
    ftype: u8,
    name: &str,
) {
    set_le32(buf, off, ino);
    set_le16(buf, off + 4, rec_len as u16);
    let bytes = name.as_bytes();
    if fs.filetype {
        buf[off + 6] = bytes.len() as u8;
        buf[off + 7] = ftype;
    } else {
        set_le16(buf, off + 6, bytes.len() as u16);
    }
    buf[off + 8..off + 8 + bytes.len()].copy_from_slice(bytes);
}

fn dir_is_dot(name: &[u8]) -> bool {
    name == b"." || name == b".."
}

fn file_type(mode: u16) -> u8 {
    match mode & S_IFMT {
        S_IFREG => FT_REG,
        S_IFDIR => FT_DIR,
        _ => 0,
    }
}

fn dir_lookup(fs: &Ext2, dir_ino: u32, name: &str) -> Result<Option<u32>, ()> {
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(fs, dir_ino, &mut inode)?;
    if !ino_is_dir(&inode) {
        return Err(());
    }
    let bs = fs.block_size as usize;
    let size = ino_size(&inode);
    let nblocks = (size + fs.block_size - 1) / fs.block_size;
    let target = name.as_bytes();
    for bi in 0..nblocks {
        let Some(block) = map_block(fs, &inode, bi)? else { continue };
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, block, &mut buf)?;
        let mut off = 0usize;
        while off + 8 <= bs {
            let rec = le16(&buf, off + 4) as usize;
            if rec < 8 || off + rec > bs {
                break;
            }
            let ino = le32(&buf, off);
            if ino != 0 {
                let nlen = dir_name_len(fs, &buf, off);
                if nlen > rec - 8 {
                    break;
                }
                if nlen == target.len() && &buf[off + 8..off + 8 + nlen] == target {
                    return Ok(Some(ino));
                }
            }
            off += rec;
        }
    }
    Ok(None)
}

/// Adds an entry to a directory, reusing free space in an existing block or
/// appending a new block when the directory is full.
fn dir_add(
    fs: &mut Ext2,
    dir_ino: u32,
    name: &str,
    ino: u32,
    ftype: u8,
) -> Result<(), ()> {
    let bs = fs.block_size as usize;
    let need = dir_entry_size(name.len());
    let mut dir = [0u8; MAX_INODE_SIZE];
    read_inode(fs, dir_ino, &mut dir)?;
    if !ino_is_dir(&dir) {
        return Err(());
    }
    let size = ino_size(&dir);
    let nblocks = (size + fs.block_size - 1) / fs.block_size;

    for bi in 0..nblocks {
        let Some(block) = map_block(fs, &dir, bi)? else { continue };
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, block, &mut buf)?;
        let mut off = 0usize;
        while off + 8 <= bs {
            let rec = le16(&buf, off + 4) as usize;
            if rec < 8 || off + rec > bs {
                break;
            }
            if le32(&buf, off) == 0 {
                if rec >= need {
                    dir_write_entry(fs, &mut buf, off, rec, ino, ftype, name);
                    write_block(fs, block, &buf)?;
                    return Ok(());
                }
            } else {
                let nlen = dir_name_len(fs, &buf, off);
                let used = dir_entry_size(nlen);
                if used + need <= rec {
                    set_le16(&mut buf, off + 4, used as u16);
                    dir_write_entry(fs, &mut buf, off + used, rec - used, ino, ftype, name);
                    write_block(fs, block, &buf)?;
                    return Ok(());
                }
            }
            off += rec;
        }
    }

    // No space in existing blocks: append a fresh block.
    let block = alloc_block(fs)?;
    let mut buf = [0u8; MAX_BLOCK_SIZE];
    dir_write_entry(fs, &mut buf, 0, bs, ino, ftype, name);
    write_block(fs, block, &buf)?;
    set_map_block(fs, &mut dir, nblocks, block)?;
    let total = nblocks + 1 + if ino_block(&dir, 12) != 0 { 1 } else { 0 };
    set_ino_blocks(&mut dir, total * (fs.block_size / 512));
    set_ino_size(&mut dir, size + fs.block_size);
    write_inode(fs, dir_ino, &dir)
}

fn dir_remove(fs: &mut Ext2, dir_ino: u32, name: &str) -> Result<(), ()> {
    let bs = fs.block_size as usize;
    let mut dir = [0u8; MAX_INODE_SIZE];
    read_inode(fs, dir_ino, &mut dir)?;
    let size = ino_size(&dir);
    let nblocks = (size + fs.block_size - 1) / fs.block_size;
    let target = name.as_bytes();
    for bi in 0..nblocks {
        let Some(block) = map_block(fs, &dir, bi)? else { continue };
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, block, &mut buf)?;
        let mut off = 0usize;
        while off + 8 <= bs {
            let rec = le16(&buf, off + 4) as usize;
            if rec < 8 || off + rec > bs {
                break;
            }
            let ino = le32(&buf, off);
            if ino != 0 {
                let nlen = dir_name_len(fs, &buf, off);
                if nlen == target.len() && &buf[off + 8..off + 8 + nlen] == target {
                    set_le32(&mut buf, off, 0);
                    return write_block(fs, block, &buf);
                }
            }
            off += rec;
        }
    }
    Err(())
}

fn dir_is_empty(fs: &Ext2, dir_ino: u32) -> Result<bool, ()> {
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(fs, dir_ino, &mut inode)?;
    let bs = fs.block_size as usize;
    let nblocks = (ino_size(&inode) + fs.block_size - 1) / fs.block_size;
    for bi in 0..nblocks {
        let Some(block) = map_block(fs, &inode, bi)? else { continue };
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, block, &mut buf)?;
        let mut off = 0usize;
        while off + 8 <= bs {
            let rec = le16(&buf, off + 4) as usize;
            if rec < 8 || off + rec > bs {
                break;
            }
            if le32(&buf, off) != 0 {
                let nlen = dir_name_len(fs, &buf, off);
                if !dir_is_dot(&buf[off + 8..off + 8 + nlen]) {
                    return Ok(false);
                }
            }
            off += rec;
        }
    }
    Ok(true)
}

/// Rewrites the `..` entry of `dir_ino` to point at `parent_ino`.
fn dir_set_dotdot(fs: &Ext2, dir_ino: u32, parent_ino: u32) -> Result<(), ()> {
    let bs = fs.block_size as usize;
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(fs, dir_ino, &mut inode)?;
    let nblocks = (ino_size(&inode) + fs.block_size - 1) / fs.block_size;
    for bi in 0..nblocks {
        let Some(block) = map_block(fs, &inode, bi)? else { continue };
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(fs, block, &mut buf)?;
        let mut off = 0usize;
        while off + 8 <= bs {
            let rec = le16(&buf, off + 4) as usize;
            if rec < 8 || off + rec > bs {
                break;
            }
            let nlen = dir_name_len(fs, &buf, off);
            if nlen == 2 && &buf[off + 8..off + 10] == b".." {
                set_le32(&mut buf, off, parent_ino);
                return write_block(fs, block, &buf);
            }
            off += rec;
        }
    }
    Err(())
}

// ---- path handling -----------------------------------------------------------

fn split_path(path: &str, parts: &mut [[u8; MAX_NAME]; MAX_PARTS]) -> Option<usize> {
    let mut n = 0usize;
    for p in path.split('/') {
        if p.is_empty() || p == "." {
            continue;
        }
        if p.len() >= MAX_NAME || n >= MAX_PARTS {
            return None;
        }
        let mut b = [0u8; MAX_NAME];
        b[..p.len()].copy_from_slice(p.as_bytes());
        parts[n] = b;
        n += 1;
    }
    Some(n)
}

fn part_str(p: &[u8; MAX_NAME]) -> &str {
    let n = p.iter().position(|&c| c == 0).unwrap_or(MAX_NAME);
    core::str::from_utf8(&p[..n]).unwrap_or("")
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < MAX_NAME
        && name != "."
        && name != ".."
        && !name.bytes().any(|b| b == b'/' || b == 0)
}

fn resolve(fs: &Ext2, path: &str) -> Result<Option<u32>, ()> {
    let mut parts = [[0u8; MAX_NAME]; MAX_PARTS];
    let Some(n) = split_path(path, &mut parts) else { return Ok(None) };
    let mut dir = ROOT_INO;
    for i in 0..n {
        let Some(ino) = dir_lookup(fs, dir, part_str(&parts[i]))? else {
            return Ok(None);
        };
        if i + 1 < n {
            let mut inode = [0u8; MAX_INODE_SIZE];
            read_inode(fs, ino, &mut inode)?;
            if !ino_is_dir(&inode) {
                return Ok(None);
            }
        }
        dir = ino;
    }
    Ok(Some(dir))
}

fn resolve_parent(fs: &Ext2, path: &str) -> Result<(u32, [u8; MAX_NAME]), ()> {
    let mut parts = [[0u8; MAX_NAME]; MAX_PARTS];
    let Some(n) = split_path(path, &mut parts) else { return Err(()) };
    if n == 0 {
        return Err(());
    }
    let mut dir = ROOT_INO;
    for i in 0..n - 1 {
        let Some(ino) = dir_lookup(fs, dir, part_str(&parts[i]))? else { return Err(()) };
        let mut inode = [0u8; MAX_INODE_SIZE];
        read_inode(fs, ino, &mut inode)?;
        if !ino_is_dir(&inode) {
            return Err(());
        }
        dir = ino;
    }
    Ok((dir, parts[n - 1]))
}

// ---- public API --------------------------------------------------------------

pub fn init() {
    if !virtio_blk::is_ready() {
        crate::kprintln!("FS   no block device, ext2 not mounted");
        return;
    }
    match mount() {
        Ok(fs) => {
            crate::kprintln!(
                "FS   ext2 mounted: bs={} groups={} inodes={} free={}/{}",
                fs.block_size,
                fs.groups,
                fs.inodes_count,
                fs.free_blocks,
                fs.free_inodes
            );
            *FS.lock() = fs;
        }
        Err(e) => crate::kprintln!("FS   ext2 mount failed: {}", e),
    }
}

fn mount() -> Result<Ext2, &'static str> {
    let mut sb = [0u8; 1024];
    read_bytes(1024, &mut sb).map_err(|_| "cannot read superblock")?;
    if le16(&sb, 56) != EXT2_MAGIC {
        return Err("bad magic (not an ext2 volume)");
    }
    let log_bs = le32(&sb, 24);
    if log_bs > 2 {
        return Err("unsupported block size");
    }
    let block_size = 1024u32 << log_bs;
    let first_data_block = le32(&sb, 20);
    let blocks_count = le32(&sb, 4);
    let inodes_count = le32(&sb, 0);
    let blocks_per_group = le32(&sb, 32);
    let inodes_per_group = le32(&sb, 40);
    let rev = le32(&sb, 76);
    let inode_size = if rev == 0 { 128 } else { le16(&sb, 88) as u32 };
    if blocks_count <= first_data_block || blocks_per_group == 0 || inodes_per_group == 0 {
        return Err("bad superblock geometry");
    }
    if inode_size < 128 || inode_size as usize > MAX_INODE_SIZE {
        return Err("unsupported inode size");
    }
    let groups = (blocks_count - first_data_block + blocks_per_group - 1) / blocks_per_group;
    let incompat = le32(&sb, 96);
    Ok(Ext2 {
        mounted: true,
        block_size,
        first_data_block,
        blocks_per_group,
        inodes_per_group,
        inode_size,
        blocks_count,
        inodes_count,
        groups,
        filetype: incompat & INCOMPAT_FILETYPE != 0,
        free_blocks: le32(&sb, 12),
        free_inodes: le32(&sb, 16),
    })
}

pub fn is_mounted() -> bool {
    FS.lock().mounted
}

pub fn stats() -> Result<FsStats, ()> {
    let fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    Ok(FsStats {
        block_size: fs.block_size,
        blocks: fs.blocks_count,
        free_blocks: fs.free_blocks,
        inodes: fs.inodes_count,
        free_inodes: fs.free_inodes,
    })
}

pub fn list_dir(path: &str, out: &mut [FsEntry; MAX_ENTRIES]) -> Result<usize, ()> {
    let fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    let Some(dir_ino) = resolve(&fs, path)? else { return Err(()) };
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, dir_ino, &mut inode)?;
    if !ino_is_dir(&inode) {
        return Err(());
    }
    let bs = fs.block_size as usize;
    let size = ino_size(&inode);
    let nblocks = (size + fs.block_size - 1) / fs.block_size;
    let mut count = 0usize;
    for bi in 0..nblocks {
        let Some(block) = map_block(&fs, &inode, bi)? else { continue };
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        read_block(&fs, block, &mut buf)?;
        let mut off = 0usize;
        while off + 8 <= bs {
            let rec = le16(&buf, off + 4) as usize;
            if rec < 8 || off + rec > bs {
                break;
            }
            let ino = le32(&buf, off);
            if ino != 0 {
                let nlen = dir_name_len(&fs, &buf, off);
                if nlen > rec - 8 {
                    break;
                }
                let name = &buf[off + 8..off + 8 + nlen];
                if !dir_is_dot(name) && nlen < MAX_NAME {
                    if count >= MAX_ENTRIES {
                        return Ok(count);
                    }
                    let mut child = [0u8; MAX_INODE_SIZE];
                    read_inode(&fs, ino, &mut child)?;
                    let mut ent = FsEntry::empty();
                    ent.name[..nlen].copy_from_slice(name);
                    ent.size = ino_size(&child);
                    ent.is_dir = ino_is_dir(&child);
                    ent.ino = ino;
                    out[count] = ent;
                    count += 1;
                }
            }
            off += rec;
        }
    }
    Ok(count)
}

pub fn read_file(path: &str, out: &mut [u8]) -> Result<usize, ()> {
    let fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    let Some(ino) = resolve(&fs, path)? else { return Err(()) };
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, ino, &mut inode)?;
    if ino_is_dir(&inode) {
        return Err(());
    }
    let bs = fs.block_size as usize;
    let size = ino_size(&inode) as usize;
    let to_read = core::cmp::min(size, out.len());
    let mut done = 0usize;
    while done < to_read {
        let bi = (done / bs) as u32;
        let off = done % bs;
        let n = core::cmp::min(bs - off, to_read - done);
        match map_block(&fs, &inode, bi)? {
            Some(block) => {
                let mut buf = [0u8; MAX_BLOCK_SIZE];
                read_block(&fs, block, &mut buf)?;
                out[done..done + n].copy_from_slice(&buf[off..off + n]);
            }
            None => {
                // Sparse hole: ext2 reads as zeroes.
                for b in &mut out[done..done + n] {
                    *b = 0;
                }
            }
        }
        done += n;
    }
    Ok(done)
}

pub fn write_file(path: &str, data: &[u8]) -> Result<(), ()> {
    if data.len() > MAX_FILE_SIZE {
        return Err(());
    }
    let mut fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    let (parent, leaf) = resolve_parent(&fs, path)?;
    let name = part_str(&leaf);
    if !valid_name(name) {
        return Err(());
    }
    let mut parent_inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, parent, &mut parent_inode)?;
    if !ino_is_dir(&parent_inode) {
        return Err(());
    }

    let existing = dir_lookup(&fs, parent, name)?;
    let ino = match existing {
        Some(ino) => {
            let mut check = [0u8; MAX_INODE_SIZE];
            read_inode(&fs, ino, &mut check)?;
            if ino_is_dir(&check) {
                return Err(());
            }
            ino
        }
        None => alloc_inode(&mut fs, false)?,
    };

    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, ino, &mut inode)?;
    free_inode_data(&mut fs, &mut inode)?;

    let bs = fs.block_size as usize;
    let nblocks = (data.len() + bs - 1) / bs;
    let mut written = 0usize;
    for bi in 0..nblocks as u32 {
        let block = alloc_block(&mut fs)?;
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        let n = core::cmp::min(bs, data.len() - written);
        buf[..n].copy_from_slice(&data[written..written + n]);
        write_block(&fs, block, &buf)?;
        set_map_block(&mut fs, &mut inode, bi, block)?;
        written += n;
    }

    let total = nblocks + if ino_block(&inode, 12) != 0 { 1 } else { 0 };
    set_ino_size(&mut inode, data.len() as u32);
    set_ino_blocks(&mut inode, total as u32 * (fs.block_size / 512));
    if existing.is_none() {
        set_ino_mode(&mut inode, S_IFREG | PERM_FILE);
        set_ino_links(&mut inode, 1);
    }
    write_inode(&fs, ino, &inode)?;

    if existing.is_none() {
        dir_add(&mut fs, parent, name, ino, FT_REG)?;
    }
    Ok(())
}

pub fn mkdir(path: &str) -> Result<(), ()> {
    let mut fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    let (parent, leaf) = resolve_parent(&fs, path)?;
    let name = part_str(&leaf);
    if !valid_name(name) {
        return Err(());
    }
    let mut parent_inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, parent, &mut parent_inode)?;
    if !ino_is_dir(&parent_inode) || dir_lookup(&fs, parent, name)?.is_some() {
        return Err(());
    }

    let ino = alloc_inode(&mut fs, true)?;
    let block = alloc_block(&mut fs)?;
    let bs = fs.block_size as usize;
    let mut buf = [0u8; MAX_BLOCK_SIZE];
    dir_write_entry(&fs, &mut buf, 0, 12, ino, FT_DIR, ".");
    dir_write_entry(&fs, &mut buf, 12, bs - 12, parent, FT_DIR, "..");
    write_block(&fs, block, &buf)?;

    let mut inode = [0u8; MAX_INODE_SIZE];
    set_ino_mode(&mut inode, S_IFDIR | PERM_DIR);
    set_ino_links(&mut inode, 2);
    set_ino_size(&mut inode, bs as u32);
    set_ino_blocks(&mut inode, fs.block_size / 512);
    set_ino_block(&mut inode, 0, block);
    write_inode(&fs, ino, &inode)?;

    dir_add(&mut fs, parent, name, ino, FT_DIR)?;
    read_inode(&fs, parent, &mut parent_inode)?;
    let links = ino_links(&parent_inode);
    set_ino_links(&mut parent_inode, links + 1);
    write_inode(&fs, parent, &parent_inode)
}

pub fn unlink(path: &str) -> Result<(), ()> {
    let mut fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    let (parent, leaf) = resolve_parent(&fs, path)?;
    let name = part_str(&leaf);
    if !valid_name(name) {
        return Err(());
    }
    let Some(ino) = dir_lookup(&fs, parent, name)? else { return Err(()) };
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, ino, &mut inode)?;
    let is_dir = ino_is_dir(&inode);
    if is_dir && !dir_is_empty(&fs, ino)? {
        return Err(());
    }
    free_inode_data(&mut fs, &mut inode)?;
    free_inode(&mut fs, ino, is_dir)?;
    dir_remove(&mut fs, parent, name)?;
    if is_dir {
        read_inode(&fs, parent, &mut inode)?;
        let links = ino_links(&inode);
        if links > 1 {
            set_ino_links(&mut inode, links - 1);
            write_inode(&fs, parent, &inode)?;
        }
    }
    Ok(())
}

pub fn stat(path: &str) -> Result<FsEntry, ()> {
    let fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    if path.is_empty() || path == "/" {
        let mut e = FsEntry::empty();
        e.name[0] = b'/';
        e.is_dir = true;
        e.ino = ROOT_INO;
        return Ok(e);
    }
    let Some(ino) = resolve(&fs, path)? else { return Err(()) };
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, ino, &mut inode)?;

    let mut parts = [[0u8; MAX_NAME]; MAX_PARTS];
    let Some(n) = split_path(path, &mut parts) else { return Err(()) };
    if n == 0 {
        return Err(());
    }
    let mut e = FsEntry::empty();
    let name = &parts[n - 1];
    let nlen = name.iter().position(|&c| c == 0).unwrap_or(MAX_NAME);
    e.name[..nlen].copy_from_slice(&name[..nlen]);
    e.size = ino_size(&inode);
    e.is_dir = ino_is_dir(&inode);
    e.ino = ino;
    Ok(e)
}

pub fn rename(old: &str, new: &str) -> Result<(), ()> {
    let mut fs = FS.lock();
    if !fs.mounted {
        return Err(());
    }
    let (old_parent, old_leaf) = resolve_parent(&fs, old)?;
    let old_name = part_str(&old_leaf);
    let (new_parent, new_leaf) = resolve_parent(&fs, new)?;
    let new_name = part_str(&new_leaf);
    if !valid_name(old_name) || !valid_name(new_name) {
        return Err(());
    }
    let Some(ino) = dir_lookup(&fs, old_parent, old_name)? else { return Err(()) };
    if dir_lookup(&fs, new_parent, new_name)?.is_some() {
        return Err(());
    }
    let mut inode = [0u8; MAX_INODE_SIZE];
    read_inode(&fs, ino, &mut inode)?;
    let is_dir = ino_is_dir(&inode);
    let ftype = file_type(ino_mode(&inode));

    dir_remove(&mut fs, old_parent, old_name)?;
    dir_add(&mut fs, new_parent, new_name, ino, ftype)?;

    if is_dir {
        if old_parent != new_parent {
            dir_set_dotdot(&fs, ino, new_parent)?;
            let mut p = [0u8; MAX_INODE_SIZE];
            read_inode(&fs, old_parent, &mut p)?;
            if ino_links(&p) > 1 {
                let links = ino_links(&p) - 1;
                set_ino_links(&mut p, links);
                write_inode(&fs, old_parent, &p)?;
            }
            read_inode(&fs, new_parent, &mut p)?;
            let links = ino_links(&p) + 1;
            set_ino_links(&mut p, links);
            write_inode(&fs, new_parent, &p)?;
        }
    }
    Ok(())
}
