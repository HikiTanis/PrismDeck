use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

/// Keep the on-disk spelling of the existing prefix, even for an old project
/// whose last few components no longer exist.
pub(crate) struct Directory {
    spelling: PathBuf,
    base: PathBuf,
    tail: PathBuf,
    case_sensitive: bool,
}

impl Directory {
    pub fn resolve(path: &Path) -> Self {
        let spelling = path.to_owned();
        for parent in path.ancestors() {
            if let Ok(base) = fs::canonicalize(parent) {
                let tail = path.strip_prefix(parent).unwrap().to_owned();
                let case_sensitive = tail.as_os_str().is_empty() || sensitive_directory(&base);
                return Self {
                    spelling,
                    base,
                    tail,
                    case_sensitive,
                };
            }
        }
        Self {
            spelling,
            base: PathBuf::new(),
            tail: path.to_owned(),
            case_sensitive: !cfg!(windows),
        }
    }

    fn contains(&self, other: &Self) -> bool {
        if self.base != other.base {
            return self.tail.as_os_str().is_empty() && other.base.starts_with(&self.base);
        }
        let mut other_parts = other.tail.components();
        self.tail.components().all(|part| {
            other_parts.next().is_some_and(|p| {
                let (a, b) = (part.as_os_str(), p.as_os_str());
                a == b || (!self.case_sensitive && folded_equal(a, b))
            })
        })
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        // Deleting an ancestor also removes junctions used to reach a workspace.
        self.spelling.starts_with(&other.spelling)
            || other.spelling.starts_with(&self.spelling)
            || self.contains(other)
            || other.contains(self)
    }

    pub fn same(&self, other: &Self) -> bool {
        self.contains(other) && other.contains(self)
    }
}

#[cfg(not(windows))]
fn sensitive_directory(_: &Path) -> bool {
    true
}
#[cfg(not(windows))]
fn folded_equal(a: &OsStr, b: &OsStr) -> bool {
    a == b
}

#[cfg(windows)]
fn folded_equal(a: &OsStr, b: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
    let a: Vec<u16> = a.encode_wide().collect();
    let b: Vec<u16> = b.encode_wide().collect();
    // Both buffers live throughout the call; lengths are UTF-16 code units.
    unsafe {
        CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
            == CSTR_EQUAL
    }
}

#[cfg(windows)]
fn sensitive_directory(dir: &Path) -> bool {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, GetFileInformationByHandleEx, FILE_CASE_SENSITIVE_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };
    let Ok(handle) = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
    else {
        return false;
    };
    let mut info = FILE_CASE_SENSITIVE_INFO::default();
    // The directory handle and writable result buffer are valid for this call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&mut info as *mut FILE_CASE_SENSITIVE_INFO).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    ok != 0 && info.Flags & 1 != 0
}
