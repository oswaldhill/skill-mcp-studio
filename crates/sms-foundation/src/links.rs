//! Cross-platform link primitives.
//!
//! Skill directories on Windows use NTFS directory junctions, which do not
//! require `SeCreateSymbolicLinkPrivilege` or elevation. File links keep the
//! native symlink behaviour because the skill flows only create directory
//! links.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::paths::is_link_like;

#[cfg(any(windows, test))]
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
#[cfg(any(windows, test))]
const REPARSE_HEADER_LEN: usize = 8;
#[cfg(any(windows, test))]
const MOUNT_POINT_HEADER_LEN: usize = 8;
#[cfg(any(windows, test))]
const MAX_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;

/// Resolve a link target relative to the link's parent rather than the
/// process working directory.
pub fn resolve_link_target(link: &Path, target: &Path) -> io::Result<PathBuf> {
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        link.parent().unwrap_or_else(|| Path::new(".")).join(target)
    };
    let absolute = std::path::absolute(&joined)?;
    Ok(fs::canonicalize(&absolute).unwrap_or(absolute))
}

/// Create a directory link. Unix uses a symlink; Windows uses a junction
/// created with `FSCTL_SET_REPARSE_POINT` so no administrator is required.
pub fn create_dir_link(link: &Path, target: &Path) -> io::Result<()> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        let resolved = resolve_link_target(link, target)?;
        if !fs::metadata(&resolved)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows junction target must be an existing directory",
            ));
        }
        windows_junction::create(&resolved, link)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link, target);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "directory links are unsupported on this platform",
        ))
    }
}

/// Create a file link using the platform's symlink primitive.
pub fn create_file_link(link: &Path, target: &Path) -> io::Result<()> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link, target);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file links are unsupported on this platform",
        ))
    }
}

/// Read a link target, falling back to junction reparse data on Windows.
pub fn read_link_target(path: &Path) -> io::Result<PathBuf> {
    let direct = fs::read_link(path);
    #[cfg(windows)]
    {
        direct.or_else(|error| windows_junction::read_target(path).or(Err(error)))
    }
    #[cfg(not(windows))]
    {
        direct
    }
}

/// Remove a link without following it. On Windows a directory junction must
/// be removed with `RemoveDirectory`, not `DeleteFile`.
pub fn remove_link(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    if is_link_like(&metadata) && metadata.is_dir() {
        return fs::remove_dir(path);
    }
    let _ = &metadata;
    fs::remove_file(path)
}

/// Remove a tree without following links or junctions.
pub fn remove_tree_no_follow(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return remove_link(path);
    }
    for entry in fs::read_dir(path)? {
        remove_tree_no_follow(&entry?.path())?;
    }
    fs::remove_dir(path)
}

#[cfg(any(windows, test))]
fn build_mount_point_buffer_from_units(substitute: &[u16], print: &[u16]) -> io::Result<Vec<u8>> {
    if substitute.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction substitute name is empty",
        ));
    }
    if substitute.contains(&0) || print.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction path contains NUL",
        ));
    }
    let path_units = substitute
        .len()
        .checked_add(1)
        .and_then(|units| units.checked_add(print.len()))
        .and_then(|units| units.checked_add(1))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    let path_bytes = path_units
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    let data_len = MOUNT_POINT_HEADER_LEN
        .checked_add(path_bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    let total_len = REPARSE_HEADER_LEN
        .checked_add(data_len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    if data_len > u16::MAX as usize || total_len > MAX_REPARSE_DATA_BUFFER_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction reparse data is too long",
        ));
    }
    let substitute_bytes = substitute
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    let print_bytes = print
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    let print_offset = substitute_bytes
        .checked_add(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction path is too long"))?;
    if substitute_bytes > u16::MAX as usize
        || print_bytes > u16::MAX as usize
        || print_offset > u16::MAX as usize
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction path is too long",
        ));
    }
    let mut buffer = vec![0u8; total_len];
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer[4..6].copy_from_slice(&(data_len as u16).to_le_bytes());
    buffer[6..8].copy_from_slice(&0u16.to_le_bytes());
    buffer[8..10].copy_from_slice(&0u16.to_le_bytes());
    buffer[10..12].copy_from_slice(&(substitute_bytes as u16).to_le_bytes());
    buffer[12..14].copy_from_slice(&(print_offset as u16).to_le_bytes());
    buffer[14..16].copy_from_slice(&(print_bytes as u16).to_le_bytes());
    let mut offset = REPARSE_HEADER_LEN + MOUNT_POINT_HEADER_LEN;
    for unit in substitute {
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        offset += 2;
    }
    offset += 2;
    for unit in print {
        buffer[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        offset += 2;
    }
    offset += 2;
    debug_assert_eq!(offset, buffer.len());
    Ok(buffer)
}

#[cfg(any(windows, test))]
fn parse_mount_point_buffer(buffer: &[u8]) -> io::Result<PathBuf> {
    if buffer.len() < REPARSE_HEADER_LEN + MOUNT_POINT_HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "junction reparse buffer is truncated",
        ));
    }
    let tag = u32::from_le_bytes(buffer[0..4].try_into().expect("four bytes"));
    if tag != IO_REPARSE_TAG_MOUNT_POINT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reparse point is not a directory junction",
        ));
    }
    let data_len = u16::from_le_bytes(buffer[4..6].try_into().expect("two bytes")) as usize;
    let available = buffer.len() - REPARSE_HEADER_LEN;
    if data_len < MOUNT_POINT_HEADER_LEN || data_len > available {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "junction reparse data length is invalid",
        ));
    }
    let substitute_offset =
        u16::from_le_bytes(buffer[8..10].try_into().expect("two bytes")) as usize;
    let substitute_length =
        u16::from_le_bytes(buffer[10..12].try_into().expect("two bytes")) as usize;
    let print_offset = u16::from_le_bytes(buffer[12..14].try_into().expect("two bytes")) as usize;
    let print_length = u16::from_le_bytes(buffer[14..16].try_into().expect("two bytes")) as usize;
    if !substitute_offset.is_multiple_of(2)
        || !substitute_length.is_multiple_of(2)
        || !print_offset.is_multiple_of(2)
        || !print_length.is_multiple_of(2)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "junction path offsets must be UTF-16 aligned",
        ));
    }
    let path_bytes_len = data_len - MOUNT_POINT_HEADER_LEN;
    if substitute_offset
        .checked_add(substitute_length)
        .is_none_or(|end| end > path_bytes_len)
        || print_offset
            .checked_add(print_length)
            .is_none_or(|end| end > path_bytes_len)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "junction path range exceeds reparse data",
        ));
    }
    let path_start = REPARSE_HEADER_LEN + MOUNT_POINT_HEADER_LEN;
    let read_units = |offset: usize, length: usize| -> Vec<u16> {
        buffer[path_start + offset..path_start + offset + length]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect()
    };
    let units = if substitute_length > 0 {
        read_units(substitute_offset, substitute_length)
    } else {
        read_units(print_offset, print_length)
    };
    if units.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "junction target is empty",
        ));
    }
    let target = String::from_utf16(&units).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "junction target is not valid UTF-16",
        )
    })?;
    Ok(PathBuf::from(normalize_nt_target(&target)))
}

#[cfg(any(windows, test))]
fn normalize_nt_target(target: &str) -> String {
    if let Some(rest) = target.strip_prefix(r"\??\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = target.strip_prefix(r"\??\") {
        rest.to_string()
    } else if let Some(rest) = target.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = target.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        target.to_string()
    }
}

#[cfg(windows)]
mod windows_junction {
    use std::ffi::c_void;
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
    };
    use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    use super::{build_mount_point_buffer_from_units, parse_mount_point_buffer, Path, PathBuf};

    pub(super) fn create(target: &Path, link: &Path) -> io::Result<()> {
        fs::create_dir(link)?;
        let result = set_mount_point(link, target);
        if result.is_err() {
            let _ = fs::remove_dir(link);
        }
        result
    }

    pub(super) fn read_target(link: &Path) -> io::Result<PathBuf> {
        let file = open_reparse_handle(link, GENERIC_READ)?;
        let mut buffer = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_GET_REPARSE_POINT,
                null(),
                0,
                buffer.as_mut_ptr().cast::<c_void>(),
                buffer.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let returned = returned as usize;
        if returned > buffer.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "junction reparse read exceeded buffer",
            ));
        }
        parse_mount_point_buffer(&buffer[..returned])
    }

    fn set_mount_point(link: &Path, target: &Path) -> io::Result<()> {
        let (substitute, print) = windows_path_units(target)?;
        let buffer = build_mount_point_buffer_from_units(&substitute, &print)?;
        let file = open_reparse_write_handle(link)?;
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast::<c_void>(),
                buffer.len() as u32,
                null_mut(),
                0,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn open_reparse_write_handle(path: &Path) -> io::Result<File> {
        match open_reparse_handle(path, GENERIC_WRITE) {
            Ok(file) => Ok(file),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                open_reparse_handle(path, FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES)
            }
            Err(error) => Err(error),
        }
    }

    fn open_reparse_handle(path: &Path, access: u32) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        options.open(path)
    }

    fn windows_path_units(path: &Path) -> io::Result<(Vec<u16>, Vec<u16>)> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows junction target must be an absolute path",
            ));
        }
        let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows junction path contains NUL",
            ));
        }
        let verbatim = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        if units.starts_with(&verbatim) {
            units.drain(..4);
            let unc = [b'U' as u16, b'N' as u16, b'C' as u16, b'\\' as u16];
            if units.starts_with(&unc) {
                let mut restored = vec![b'\\' as u16, b'\\' as u16];
                restored.extend_from_slice(&units[4..]);
                units = restored;
            }
        }
        if units.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows junction path is empty",
            ));
        }
        let print = units;
        let mut substitute = if print.starts_with(&[b'\\' as u16, b'\\' as u16]) {
            let mut prefix: Vec<u16> = r"\??\UNC\".encode_utf16().collect();
            prefix.extend_from_slice(&print[2..]);
            prefix
        } else {
            let mut prefix: Vec<u16> = r"\??\".encode_utf16().collect();
            prefix.extend_from_slice(&print);
            prefix
        };
        substitute.shrink_to_fit();
        Ok((substitute, print))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_point_reparse_buffer_round_trips() {
        let substitute: Vec<u16> = r"\??\C:\Users\demo\skills\alpha".encode_utf16().collect();
        let print: Vec<u16> = r"C:\Users\demo\skills\alpha".encode_utf16().collect();
        let buffer = build_mount_point_buffer_from_units(&substitute, &print).unwrap();
        assert_eq!(
            u16::from_le_bytes(buffer[4..6].try_into().unwrap()) as usize,
            MOUNT_POINT_HEADER_LEN + (substitute.len() + 1 + print.len() + 1) * 2
        );
        assert_eq!(
            u16::from_le_bytes(buffer[12..14].try_into().unwrap()) as usize,
            (substitute.len() + 1) * 2
        );
        assert_eq!(
            buffer.len(),
            8 + u16::from_le_bytes(buffer[4..6].try_into().unwrap()) as usize
        );
        assert_eq!(&buffer[buffer.len() - 2..], &[0, 0]);
        let print_offset = u16::from_le_bytes(buffer[12..14].try_into().unwrap()) as usize;
        assert_eq!(
            &buffer[REPARSE_HEADER_LEN + MOUNT_POINT_HEADER_LEN + print_offset - 2
                ..REPARSE_HEADER_LEN + MOUNT_POINT_HEADER_LEN + print_offset],
            &[0, 0]
        );
        assert_eq!(
            parse_mount_point_buffer(&buffer).unwrap(),
            PathBuf::from(r"C:\Users\demo\skills\alpha")
        );
    }

    #[test]
    fn mount_point_buffer_handles_unc_and_rejects_invalid_data() {
        let substitute: Vec<u16> = r"\??\UNC\server\share\skills\alpha"
            .encode_utf16()
            .collect();
        let print: Vec<u16> = r"\\server\share\skills\alpha".encode_utf16().collect();
        let buffer = build_mount_point_buffer_from_units(&substitute, &print).unwrap();
        assert_eq!(
            parse_mount_point_buffer(&buffer).unwrap(),
            PathBuf::from(r"\\server\share\skills\alpha")
        );

        let mut wrong_tag = buffer.clone();
        wrong_tag[0] = 0;
        assert!(parse_mount_point_buffer(&wrong_tag).is_err());

        let mut truncated = buffer;
        truncated[4..6].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(parse_mount_point_buffer(&truncated).is_err());
    }

    #[test]
    fn mount_point_buffer_rejects_nul_and_oversized_paths() {
        let substitute: Vec<u16> = r"\??\C:\skills".encode_utf16().collect();
        let mut with_nul = substitute.clone();
        with_nul.push(0);
        assert!(build_mount_point_buffer_from_units(&with_nul, &[]).is_err());

        let oversized = vec![b'a' as u16; MAX_REPARSE_DATA_BUFFER_SIZE / 2];
        assert!(build_mount_point_buffer_from_units(&oversized, &[]).is_err());
    }

    #[test]
    fn resolve_link_target_uses_the_link_parent() {
        let temp = tempfile::tempdir().unwrap();
        let client = temp.path().join("client");
        let target = temp.path().join("unified").join("alpha");
        fs::create_dir_all(&client).unwrap();
        fs::create_dir_all(&target).unwrap();
        let resolved =
            resolve_link_target(&client.join("alpha"), Path::new("../unified/alpha")).unwrap();
        assert_eq!(resolved, fs::canonicalize(&target).unwrap_or(target));
    }
}
