use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use sms_contracts::{AppError, ErrorCode};
use uuid::Uuid;

pub const DEFAULT_FILE_MODE: u32 = 0o644;
pub const SECRET_FILE_MODE: u32 = 0o600;

pub fn file_mode_bits(metadata: &Metadata, fallback: u32) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fallback;
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        fallback
    }
}

pub fn apply_file_mode(path: &Path, mode: u32) -> Result<(), AppError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777)).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot set mode on {}: {error}", path.display()),
            )
        })
    }
    #[cfg(windows)]
    {
        if mode & 0o077 == 0 {
            windows_acl::apply_current_user_only_dacl(path)?;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

pub fn mode_matches(path: &Path, expected: u32) -> Result<bool, AppError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect {}: {error}", path.display()),
        )
    })?;
    #[cfg(unix)]
    {
        Ok(file_mode_bits(&metadata, expected) == (expected & 0o7777))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        if expected & 0o077 == 0 {
            windows_acl::dacl_is_current_user_only(path)
        } else {
            Ok(true)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = metadata;
        Ok(true)
    }
}

pub fn create_new_secure_file(parent: &Path, prefix: &str) -> Result<(PathBuf, File), AppError> {
    #[cfg(windows)]
    {
        let security_descriptor = windows_acl::current_user_security_descriptor()?;
        let security_attributes = windows_acl::security_attributes(&security_descriptor);
        for attempt in 0..64_u32 {
            let name = format!(
                ".{prefix}.{}-{}-{attempt}",
                std::process::id(),
                Uuid::new_v4().simple()
            );
            let path = parent.join(name);
            match windows_acl::create_new_file_with_security(&path, &security_attributes) {
                Ok(file) => return Ok((path, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!(
                            "cannot create temporary file in {}: {error}",
                            parent.display()
                        ),
                    ));
                }
            }
        }
        return Err(AppError::new(
            ErrorCode::ExecutionError,
            format!(
                "cannot allocate unique temporary file in {}",
                parent.display()
            ),
        ));
    }
    #[cfg(not(windows))]
    for attempt in 0..64_u32 {
        let name = format!(
            ".{prefix}.{}-{}-{attempt}",
            std::process::id(),
            Uuid::new_v4().simple()
        );
        let path = parent.join(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(SECRET_FILE_MODE);
        }
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot create temporary file in {}: {error}",
                        parent.display()
                    ),
                ));
            }
        }
    }
    Err(AppError::new(
        ErrorCode::ExecutionError,
        format!(
            "cannot allocate unique temporary file in {}",
            parent.display()
        ),
    ))
}

pub fn sync_parent_dir(parent: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    {
        let directory = File::open(parent).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot open directory {} for sync: {error}",
                    parent.display()
                ),
            )
        })?;
        directory.sync_all().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot sync directory {}: {error}", parent.display()),
            )
        })
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        Ok(())
    }
}

pub fn replace_file_atomic(from: &Path, to: &Path) -> Result<(), AppError> {
    #[cfg(not(windows))]
    {
        fs::rename(from, to).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot replace {} with {}: {error}",
                    to.display(),
                    from.display()
                ),
            )
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        fn wide(path: &Path) -> Vec<u16> {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        }

        let source = wide(from);
        let target = wide(to);
        let result = unsafe {
            MoveFileExW(
                source.as_ptr(),
                target.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if result == 0 {
            Err(AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot atomically replace {} with {}: {}",
                    to.display(),
                    from.display(),
                    io::Error::last_os_error()
                ),
            ))
        } else {
            Ok(())
        }
    }
}

pub fn remove_file_if_exists(path: &Path) -> Result<bool, AppError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot remove {}: {error}", path.display()),
        )),
    }
}

pub fn remove_path_if_exists(path: &Path) -> Result<bool, AppError> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(false);
    }
    remove_file_if_exists(path)
}

#[cfg(windows)]
mod windows_acl {
    use std::ffi::{c_void, OsStr};
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::ptr::{null, null_mut};

    use sms_contracts::{AppError, ErrorCode};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_FILE_EXISTS, GENERIC_WRITE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
        TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub struct SecurityDescriptorGuard {
        pointer: PSECURITY_DESCRIPTOR,
    }

    impl SecurityDescriptorGuard {
        fn from_sddl(sddl: &[u16]) -> Result<Self, AppError> {
            let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                )
            };
            if ok == 0 || descriptor.is_null() {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot build protected security descriptor: {}",
                        io::Error::last_os_error()
                    ),
                ));
            }
            Ok(Self {
                pointer: descriptor,
            })
        }
    }

    impl Drop for SecurityDescriptorGuard {
        fn drop(&mut self) {
            if !self.pointer.is_null() {
                unsafe {
                    LocalFree(self.pointer as _);
                }
            }
        }
    }

    struct CurrentUserSid {
        words: Vec<usize>,
        offset: usize,
    }

    impl CurrentUserSid {
        fn load() -> Result<Self, AppError> {
            let mut token = null_mut();
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
            if ok == 0 || token.is_null() {
                return Err(last_windows_error("OpenProcessToken"));
            }
            let result = (|| {
                let mut needed = 0_u32;
                unsafe {
                    GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
                }
                if needed == 0 {
                    return Err(last_windows_error("GetTokenInformation size query"));
                }
                let word_count = (needed as usize + std::mem::size_of::<usize>() - 1)
                    / std::mem::size_of::<usize>();
                let mut words = vec![0_usize; word_count];
                let buffer = words.as_mut_ptr().cast::<c_void>();
                let mut written = 0_u32;
                let ok =
                    unsafe { GetTokenInformation(token, TokenUser, buffer, needed, &mut written) };
                if ok == 0 || written == 0 {
                    return Err(last_windows_error("GetTokenInformation"));
                }
                let token_user = unsafe { &*(words.as_ptr().cast::<TOKEN_USER>()) };
                let base = words.as_ptr() as usize;
                let sid = token_user.User.Sid as usize;
                if sid < base || sid >= base + words.len() * std::mem::size_of::<usize>() {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        "current user SID is outside token buffer",
                    ));
                }
                Ok(Self {
                    offset: sid - base,
                    words,
                })
            })();
            unsafe {
                CloseHandle(token);
            }
            result
        }

        fn pointer(&self) -> PSID {
            unsafe {
                self.words
                    .as_ptr()
                    .cast::<u8>()
                    .add(self.offset)
                    .cast_mut()
                    .cast()
            }
        }

        fn to_string_wide(&self) -> Result<Vec<u16>, AppError> {
            let mut raw: *mut u16 = null_mut();
            let ok = unsafe { ConvertSidToStringSidW(self.pointer(), &mut raw) };
            if ok == 0 || raw.is_null() {
                return Err(last_windows_error("ConvertSidToStringSidW"));
            }
            let mut length = 0usize;
            unsafe {
                while *raw.add(length) != 0 {
                    length += 1;
                }
            }
            let text = unsafe { std::slice::from_raw_parts(raw, length) }.to_vec();
            unsafe {
                LocalFree(raw as _);
            }
            Ok(text)
        }
    }

    pub fn current_user_security_descriptor() -> Result<SecurityDescriptorGuard, AppError> {
        let sid = CurrentUserSid::load()?;
        let sid_text = sid.to_string_wide()?;
        let mut sddl = "D:P(A;;FA;;;".encode_utf16().collect::<Vec<u16>>();
        sddl.extend_from_slice(&sid_text);
        sddl.push(')' as u16);
        sddl.push(0);
        SecurityDescriptorGuard::from_sddl(&sddl)
    }

    pub fn security_attributes(descriptor: &SecurityDescriptorGuard) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.pointer as *mut c_void,
            bInheritHandle: 0,
        }
    }

    pub fn create_new_file_with_security(
        path: &std::path::Path,
        attributes: &SECURITY_ATTRIBUTES,
    ) -> io::Result<File> {
        let wide = to_wide(path.as_os_str());
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE,
                0,
                attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_FILE_EXISTS as i32) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, error));
            }
            return Err(error);
        }
        Ok(unsafe { File::from_raw_handle(handle as _) })
    }

    pub fn apply_current_user_only_dacl(path: &std::path::Path) -> Result<(), AppError> {
        let current = CurrentUserSid::load()?;
        let sid_text = current.to_string_wide()?;
        let mut sddl = "D:P(A;;FA;;;".encode_utf16().collect::<Vec<u16>>();
        sddl.extend_from_slice(&sid_text);
        sddl.push(')' as u16);
        sddl.push(0);
        let descriptor = SecurityDescriptorGuard::from_sddl(&sddl)?;
        let mut present = 0;
        let mut dacl: *mut ACL = null_mut();
        let mut defaulted = 0;
        let ok = unsafe {
            GetSecurityDescriptorDacl(descriptor.pointer, &mut present, &mut dacl, &mut defaulted)
        };
        if ok == 0 || present == 0 || dacl.is_null() {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot extract protected DACL: {}",
                    io::Error::last_os_error()
                ),
            ));
        }
        let wide = to_wide(path.as_os_str());
        let result = unsafe {
            windows_sys::Win32::Security::Authorization::SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null(),
            )
        };
        if result != 0 {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot set protected DACL on {}: {result}", path.display()),
            ));
        }
        Ok(())
    }

    pub fn dacl_is_current_user_only(path: &std::path::Path) -> Result<bool, AppError> {
        let current = match CurrentUserSid::load() {
            Ok(current) => current,
            Err(_) => return Ok(false),
        };
        let wide = to_wide(path.as_os_str());
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let mut owner: PSID = null_mut();
        let mut group: PSID = null_mut();
        let mut dacl_out: *mut ACL = null_mut();
        let mut sacl_out: *mut ACL = null_mut();
        let result = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                &mut owner,
                &mut group,
                &mut dacl_out,
                &mut sacl_out,
                &mut descriptor,
            )
        };
        if result != 0 || descriptor.is_null() {
            return Ok(false);
        }
        let valid = (|| {
            let mut control = 0_u16;
            let mut revision = 0_u32;
            let ok =
                unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) };
            if ok == 0 || control & SE_DACL_PROTECTED == 0 {
                return false;
            }
            let mut present = 0;
            let mut dacl: *mut ACL = null_mut();
            let mut defaulted = 0;
            let ok = unsafe {
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
            };
            if ok == 0 || present == 0 || dacl.is_null() {
                return false;
            }
            let acl = unsafe { &*dacl };
            if acl.AceCount != 1 {
                return false;
            }
            let ace_pointer = unsafe { (dacl as *const u8).add(std::mem::size_of::<ACL>()) };
            let header = unsafe { &*(ace_pointer as *const ACE_HEADER) };
            if header.AceType != 0 || header.AceSize < 12 {
                return false;
            }
            let allowed = unsafe { &*(ace_pointer as *const ACCESS_ALLOWED_ACE) };
            if allowed.Mask & FILE_ALL_ACCESS != FILE_ALL_ACCESS {
                return false;
            }
            let ace_sid = std::ptr::addr_of!(allowed.SidStart) as PSID;
            unsafe { EqualSid(ace_sid, current.pointer()) != 0 }
        })();
        unsafe {
            LocalFree(descriptor as _);
        }
        Ok(valid)
    }

    fn to_wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn last_windows_error(operation: &str) -> AppError {
        let code = unsafe { GetLastError() };
        AppError::new(
            ErrorCode::ExecutionError,
            format!("{operation} failed with error code {code}"),
        )
    }
}
