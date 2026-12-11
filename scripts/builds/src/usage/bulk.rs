//! A folder's entries with their sizes, read by `getattrlistbulk(2)`: one call
//! returns the name, kind, data length, allocated size, modification time,
//! device, inode and link count of many entries, where `lstat` costs one call
//! for each.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use super::{Entry, Kind};

const BUFFER: usize = 128 * 1024;
/// ATTR_CMN_ERROR, which <libc> lacks.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const VREG: u32 = 1;
const VDIR: u32 = 2;

/// Calls <visit> with the name and attributes of each entry of the folder
/// <folder>. An entry that vanishes while it is listed is skipped.
pub fn each_entry(
    folder: &std::path::Path,
    mut visit: impl FnMut(&OsStr, Entry),
) -> std::io::Result<()> {
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let listed = read_all(fd, &mut visit);
    unsafe { libc::close(fd) };
    listed
}

fn read_all(fd: libc::c_int, visit: &mut impl FnMut(&OsStr, Entry)) -> std::io::Result<()> {
    let mut wanted = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_ERROR
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_DEVID
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_MODTIME
            | libc::ATTR_CMN_FILEID,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_LINKCOUNT
            | libc::ATTR_FILE_ALLOCSIZE
            | libc::ATTR_FILE_DATALENGTH,
        forkattr: 0,
    };
    // u64 elements keep the buffer 8-byte aligned.
    let mut buffer = vec![0u64; BUFFER / 8];
    loop {
        let count = unsafe {
            libc::getattrlistbulk(
                fd,
                &mut wanted as *mut libc::attrlist as *mut libc::c_void,
                buffer.as_mut_ptr() as *mut libc::c_void,
                BUFFER,
                libc::FSOPT_RETURN_REALDEV as u64,
            )
        };
        if count < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if count == 0 {
            return Ok(());
        }
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr() as *const u8, BUFFER) };
        let mut at = 0;
        for _ in 0..count {
            let record = &bytes[at..];
            let length = u32_at(record, 0) as usize;
            if let Some((name, entry)) = parse(&record[..length])? {
                visit(name, entry);
            }
            at += length;
        }
    }
}

fn u32_at(record: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(record[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(record: &[u8], at: usize) -> u64 {
    u64::from_ne_bytes(record[at..at + 8].try_into().expect("eight bytes"))
}

/// One record: its length, the attributes that came back, then each in the
/// order of its bit, common ones before file ones. None for an entry that
/// vanished. An attribute that was asked for and did not come back is an
/// error.
fn parse(record: &[u8]) -> std::io::Result<Option<(&OsStr, Entry)>> {
    let common = u32_at(record, 4);
    let file = u32_at(record, 4 + 12);
    let mut at = 4 + 20;
    if common & ATTR_CMN_ERROR != 0 {
        let code = u32_at(record, at) as i32;
        at += 4;
        if code != 0 {
            let error = std::io::Error::from_raw_os_error(code);
            return if crate::fail::gone(&error) {
                Ok(None)
            } else {
                Err(error)
            };
        }
    }
    let every = libc::ATTR_CMN_NAME
        | libc::ATTR_CMN_DEVID
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_MODTIME
        | libc::ATTR_CMN_FILEID;
    if common & every != every {
        return Err(missing(common & every, every));
    }
    let offset = u32_at(record, at) as i32;
    let length = u32_at(record, at + 4) as usize;
    let start = (at as i64 + offset as i64) as usize;
    // The length counts the closing NUL.
    let name = OsStr::from_bytes(&record[start..start + length - 1]);
    let dev = u32_at(record, at + 8) as u64;
    let objtype = u32_at(record, at + 12);
    let mtime = u64_at(record, at + 16) as i64;
    let ino = u64_at(record, at + 32);
    at += 40;
    let kind = if objtype == VDIR {
        Kind::Dir
    } else {
        let every =
            libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;
        if file & every != every {
            return Err(missing(file & every, every));
        }
        let nlink = u32_at(record, at) as u64;
        let allocated = u64_at(record, at + 4);
        let size = u64_at(record, at + 12);
        let kind = if objtype == VREG {
            Kind::File {
                size,
                nlink,
                allocated,
            }
        } else {
            Kind::Other { nlink, allocated }
        };
        return Ok(Some((
            name,
            Entry {
                kind,
                mtime,
                dev,
                ino,
            },
        )));
    };
    Ok(Some((
        name,
        Entry {
            kind,
            mtime,
            dev,
            ino,
        },
    )))
}

fn missing(got: u32, wanted: u32) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("getattrlistbulk returned attributes {got:#x} of the {wanted:#x} asked for"),
    )
}
