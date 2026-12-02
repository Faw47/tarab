//! Handle-relative filesystem operations for paths already resolved by the grant check.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr;

use windows::core::PWSTR;
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FileRenameInformation, FileRenameInformationEx, NtCreateFile, NtSetInformationFile,
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF,
    FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_RENAME_POSIX_SEMANTICS,
    FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT, NTCREATEFILE_CREATE_DISPOSITION,
    NTCREATEFILE_CREATE_OPTIONS,
};
use windows::Win32::Foundation::{
    RtlNtStatusToDosError, BOOLEAN, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_NOT_SUPPORTED, HANDLE, NTSTATUS, UNICODE_STRING,
};
use windows::Win32::Storage::FileSystem::{
    FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx, ReOpenFile,
    SetFileInformationByHandle, DELETE, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES,
    SYNCHRONIZE,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;

const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const OBJ_DONT_REPARSE: u32 = 0x1000;
const TRAVERSE: FILE_ACCESS_RIGHTS = FILE_ACCESS_RIGHTS(FILE_TRAVERSE.0 | FILE_READ_ATTRIBUTES.0);
const SHARE_WHILE_MUTATING: FILE_SHARE_MODE =
    FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);

fn invalid_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Expected a resolved file path")
}

fn utf16_component(name: &OsStr) -> io::Result<Vec<u16>> {
    let encoded: Vec<_> = name.encode_wide().collect();
    if name.is_empty()
        || name == "."
        || name == ".."
        || encoded.iter().any(|&c| matches!(c, 0 | 47 | 58 | 92))
        || encoded.len() > u16::MAX as usize / size_of::<u16>()
    {
        return Err(invalid_path());
    }
    Ok(encoded)
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn nt_result(status: NTSTATUS) -> io::Result<()> {
    if status.0 >= 0 {
        return Ok(());
    }
    // A failed NTSTATUS is an integer value and requires no borrowed state.
    let code = unsafe { RtlNtStatusToDosError(status) };
    Err(io::Error::from_raw_os_error(code as i32))
}

fn win32_error(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    if code >> 16 == 0x8007 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(error)
    }
}

fn reject_reparse_point(file: &File) -> io::Result<()> {
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The resolved file path contains a reparse point",
        ));
    }
    Ok(())
}

fn open_at(
    directory: &File,
    name: &OsStr,
    access: FILE_ACCESS_RIGHTS,
    share: FILE_SHARE_MODE,
    disposition: NTCREATEFILE_CREATE_DISPOSITION,
    kind: NTCREATEFILE_CREATE_OPTIONS,
) -> io::Result<File> {
    let mut encoded = utf16_component(name)?;
    let bytes = (encoded.len() * size_of::<u16>()) as u16;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: PWSTR(encoded.as_mut_ptr()),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: handle(directory),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut opened = HANDLE::default();
    let mut status = IO_STATUS_BLOCK::default();
    // The buffers and directory handle stay alive for the synchronous call. The object name is
    // exactly one relative component and the call is forbidden to follow reparse points.
    nt_result(unsafe {
        NtCreateFile(
            &mut opened,
            access | SYNCHRONIZE,
            &attributes,
            &mut status,
            None,
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            None,
            0,
        )
    })?;
    // A successful NtCreateFile gives the caller one owned file handle.
    let file = unsafe { File::from_raw_handle(opened.0) };
    reject_reparse_point(&file)?;
    Ok(file)
}

pub(super) struct Directory(Vec<File>);

impl Directory {
    pub(super) fn open(path: &Path, create: bool) -> io::Result<Self> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(invalid_path());
        };
        if !matches!(
            prefix.kind(),
            Prefix::Disk(_)
                | Prefix::VerbatimDisk(_)
                | Prefix::UNC(_, _)
                | Prefix::VerbatimUNC(_, _)
        ) || components.next() != Some(Component::RootDir)
        {
            return Err(invalid_path());
        }
        let mut root = prefix.as_os_str().to_os_string();
        root.push("\\");
        let opened = OpenOptions::new()
            .access_mode((TRAVERSE | SYNCHRONIZE).0)
            .share_mode(SHARE_WHILE_MUTATING.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(PathBuf::from(root))?;
        reject_reparse_point(&opened)?;
        let mut directories = Self(vec![opened]);
        for part in components {
            let Component::Normal(name) = part else {
                return Err(invalid_path());
            };
            let open_directory = |disposition| {
                open_at(
                    directories.parent(),
                    name,
                    TRAVERSE,
                    SHARE_WHILE_MUTATING,
                    disposition,
                    FILE_DIRECTORY_FILE,
                )
            };
            let next = match open_directory(FILE_OPEN) {
                Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                    open_directory(FILE_OPEN_IF)?
                }
                result => result?,
            };
            // Retain every ancestor without delete sharing until the operation finishes.
            directories.0.push(next);
        }
        Ok(directories)
    }

    pub(super) fn for_file(path: &Path) -> io::Result<(Self, &OsStr)> {
        let name = path.file_name().ok_or_else(invalid_path)?;
        let parent = path.parent().ok_or_else(invalid_path)?;
        Ok((Self::open(parent, false)?, name))
    }

    fn parent(&self) -> &File {
        self.0.last().expect("the root directory is always open")
    }

    pub(super) fn read(&self, name: &OsStr) -> io::Result<File> {
        open_at(
            self.parent(),
            name,
            FILE_GENERIC_READ,
            SHARE_WHILE_MUTATING | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )
    }

    pub(super) fn create_staged_file(&self, name: &OsStr) -> io::Result<File> {
        open_at(
            self.parent(),
            name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
            SHARE_WHILE_MUTATING,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE,
        )
    }

    fn open_for_mutation(&self, name: &OsStr, read: bool) -> io::Result<File> {
        let (access, share) = if read {
            // Deny other writers during a cross-volume copy.
            (FILE_GENERIC_READ | DELETE, FILE_SHARE_READ)
        } else {
            (FILE_READ_ATTRIBUTES | DELETE, SHARE_WHILE_MUTATING)
        };
        open_at(
            self.parent(),
            name,
            access,
            share,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )
    }

    pub(super) fn rename_from(&self, source: &File, name: &OsStr, replace: bool) -> io::Result<()> {
        let encoded = utf16_component(name)?;
        let name_bytes = encoded.len() * size_of::<u16>();
        let bytes = size_of::<FILE_RENAME_INFORMATION>() + name_bytes;
        let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let information = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        let mut status = IO_STATUS_BLOCK::default();
        // The aligned buffer includes the trailing UTF-16 name. Both file handles and the
        // buffer are live until the synchronous rename has finished.
        unsafe {
            (*information).Anonymous.ReplaceIfExists = BOOLEAN(u8::from(replace));
            (*information).RootDirectory = handle(self.parent());
            (*information).FileNameLength = name_bytes as u32;
            ptr::copy_nonoverlapping(
                encoded.as_ptr(),
                ptr::addr_of_mut!((*information).FileName).cast::<u16>(),
                encoded.len(),
            );
        }
        let mut rename = |information: *mut FILE_RENAME_INFORMATION, class| {
            nt_result(unsafe {
                NtSetInformationFile(
                    handle(source),
                    &mut status,
                    information.cast(),
                    bytes as u32,
                    class,
                )
            })
        };
        match rename(information, FileRenameInformation) {
            Err(error) if replace && error.kind() == io::ErrorKind::PermissionDenied => {
                // An open destination can still be replaced if its handles allow delete sharing.
                unsafe {
                    (*information).Anonymous.Flags =
                        FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
                }
                rename(information, FileRenameInformationEx).map_err(|_| error)
            }
            result => result,
        }
    }
}

pub(super) fn open_move_source(path: &Path) -> io::Result<(File, Directory)> {
    let (parent, name) = Directory::for_file(path)?;
    let source = parent.open_for_mutation(name, true)?;
    Ok((source, parent))
}

pub(super) fn create_record(path: &Path) -> io::Result<File> {
    let (parent, name) = Directory::for_file(path)?;
    open_at(
        parent.parent(),
        name,
        FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES,
        SHARE_WHILE_MUTATING,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE,
    )
}

pub(super) fn create_directory(path: &Path) -> io::Result<()> {
    let (parent, name) = Directory::for_file(path)?;
    open_at(
        parent.parent(),
        name,
        TRAVERSE,
        SHARE_WHILE_MUTATING,
        FILE_CREATE,
        FILE_DIRECTORY_FILE,
    )
    .map(drop)
}

pub(super) fn remove_empty_directory(path: &Path) -> io::Result<()> {
    let (parent, name) = Directory::for_file(path)?;
    let directory = open_at(
        parent.parent(),
        name,
        FILE_READ_ATTRIBUTES | DELETE,
        SHARE_WHILE_MUTATING,
        FILE_OPEN,
        FILE_DIRECTORY_FILE,
    )?;
    mark_for_removal(&directory)
}

pub(super) fn rename_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    let (source_parent, source_name) = Directory::for_file(from)?;
    let (target_parent, target_name) = Directory::for_file(to)?;
    let source = source_parent.open_for_mutation(source_name, false)?;
    target_parent.rename_from(&source, target_name, false)
}

pub(super) fn remove_file(path: &Path) -> io::Result<()> {
    let (parent, name) = Directory::for_file(path)?;
    mark_for_removal(&parent.open_for_mutation(name, false)?)
}

pub(super) fn mark_for_removal(file: &File) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    // Both calls use the same open file. The borrowed structures match the information classes.
    let info = unsafe {
        SetFileInformationByHandle(
            handle(file),
            FileDispositionInfoEx,
            ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    match info {
        Ok(()) => Ok(()),
        Err(error)
            if [
                ERROR_INVALID_FUNCTION,
                ERROR_NOT_SUPPORTED,
                ERROR_INVALID_PARAMETER,
            ]
            .iter()
            .any(|code| error.code() == code.to_hresult()) =>
        {
            remove_with_legacy_disposition(file)
        }
        Err(error) => Err(win32_error(error)),
    }
}

fn remove_with_legacy_disposition(file: &File) -> io::Result<()> {
    let delete = || {
        let disposition = FILE_DISPOSITION_INFO {
            DeleteFile: BOOLEAN(1),
        };
        unsafe {
            SetFileInformationByHandle(
                handle(file),
                FileDispositionInfo,
                ptr::from_ref(&disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        }
        .map_err(win32_error)
    };
    let error = match delete() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => error,
        result => return result,
    };
    let attributes = file.metadata()?.file_attributes();
    if attributes & FILE_ATTRIBUTE_READONLY.0 == 0 {
        return Err(error);
    }

    // Legacy SMB and FAT may require clearing the read-only bit. Reopen the same file by handle.
    let reopened = unsafe {
        ReOpenFile(
            handle(file),
            FILE_WRITE_ATTRIBUTES.0,
            SHARE_WHILE_MUTATING | FILE_SHARE_DELETE,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    }
    .map_err(win32_error)?;
    let reopened = unsafe { File::from_raw_handle(reopened.0) };
    let set_attributes = |attributes| {
        let info = FILE_BASIC_INFO {
            FileAttributes: if attributes == 0 {
                FILE_ATTRIBUTE_NORMAL.0
            } else {
                attributes
            },
            ..Default::default()
        };
        unsafe {
            SetFileInformationByHandle(
                handle(&reopened),
                FileBasicInfo,
                ptr::from_ref(&info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        }
        .map_err(win32_error)
    };
    set_attributes(attributes & !FILE_ATTRIBUTE_READONLY.0)?;
    if let Err(error) = delete() {
        set_attributes(attributes).map_err(|restore_error| {
            io::Error::other(format!(
                "{error}; could not restore the read-only attribute: {restore_error}"
            ))
        })?;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_directory_handle_keeps_its_ancestors_in_place() {
        let sandbox = std::env::temp_dir().join(format!("tarab-{:032x}", rand::random::<u128>()));
        let original = sandbox.join("original");
        let renamed = sandbox.join("renamed");
        let nested = original.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let directory = Directory::open(&fs::canonicalize(nested).unwrap(), false).unwrap();
        let blocked_while_open = fs::rename(&original, &renamed).is_err();
        drop(directory);
        if blocked_while_open {
            fs::rename(&original, &renamed).unwrap();
        }
        fs::remove_dir_all(sandbox).unwrap();
        assert!(blocked_while_open);
    }
}
