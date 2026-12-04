use super::*;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    FileRemoteProtocolInfo, GetDriveTypeW, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_REMOTE_PROTOCOL_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::Storage::InstallableFileSystems::WNNC_NET_LANMAN;

pub(super) struct Root {
    path: PathBuf,
    _guard: File,
}

#[cfg(test)]
impl Root {
    pub(super) fn guard(&self) -> &File {
        &self._guard
    }
}

fn open(path: &Path) -> io::Result<File> {
    progress::measure(Stage::LocalMetadata, 0, || open_entry(path))
}

fn open_entry(path: &Path) -> io::Result<File> {
    let before = safe_metadata(path)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(if before.is_dir() {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            FILE_SHARE_READ
        })
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_dir() != before.is_dir()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(invalid(format!(
            "working copy reparse point: {}",
            path.display()
        )));
    }
    Ok(file)
}

pub(super) fn open_root(path: &Path) -> io::Result<Root> {
    let guard = open(path)?;
    if !guard.metadata()?.is_dir() {
        return Err(invalid("working root is not a directory"));
    }
    Ok(Root {
        path: path.into(),
        _guard: guard,
    })
}

pub(in crate::working) fn local_mount(path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(invalid("Windows working copies require a local NTFS drive"));
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(invalid("Windows working copies require a local NTFS drive"));
    };
    let drive = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    // DRIVE_FIXED = 3. Mapped network drives are rejected here as well as UNC.
    if unsafe { GetDriveTypeW(drive.as_ptr()) } != 3 {
        return Err(invalid(
            "Windows working copies require a local fixed NTFS drive",
        ));
    }
    let dir = open_root(&path)?;
    let mut name = [0u16; 32];
    // The handle identifies the actual volume, including volume mount points.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            dir._guard.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if name[..5] != [78, 84, 70, 83, 0] {
        return Err(invalid("Windows working copies require NTFS"));
    }
    Ok(())
}

pub(super) fn repository_mount(path: &Path) -> io::Result<()> {
    // Vault::open has already canonicalized this path. Keep the workspace and
    // client state on local NTFS, and use the Windows redirector for UNC only.
    if !is_unc(path) {
        return local_mount(path);
    }

    let marker = progress::measure(Stage::VaultMetadata, 0, || {
        open_entry(&path.join("vault.json"))
    })?;
    // The redirector needs a naturally aligned query buffer.
    #[repr(C, align(8))]
    struct ProtocolBuffer(FILE_REMOTE_PROTOCOL_INFO);
    let mut info = ProtocolBuffer(FILE_REMOTE_PROTOCOL_INFO::default());
    // The Windows redirector fills the fixed-size protocol information record.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            marker.as_raw_handle(),
            FileRemoteProtocolInfo,
            (&mut info.0 as *mut FILE_REMOTE_PROTOCOL_INFO).cast(),
            std::mem::size_of_val(&info.0) as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.0.Protocol != WNNC_NET_LANMAN || info.0.ProtocolMajorVersion < 3 {
        return Err(invalid("Windows UNC repositories require SMB 3"));
    }
    progress::set_transport("smb_unc");
    Ok(())
}

// Resolve one component at a time. Windows may resolve a differently cased
// name even when it is untracked or excluded by policy.
fn child(parent: &Path, name: &str) -> io::Result<Option<File>> {
    let path = parent.join(name);
    let expected: Vec<_> = std::ffi::OsStr::new(name).encode_wide().collect();
    let mut exact = false;
    for entry in fs::read_dir(parent)? {
        let actual = entry?.file_name();
        if actual.encode_wide().eq(expected.iter().copied()) {
            exact = true;
        } else if actual
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(name))
        {
            return Err(invalid(format!(
                "destination case collision: {}",
                path.display()
            )));
        }
    }
    match open(&path) {
        Ok(file) if exact => Ok(Some(file)),
        Ok(_) => Err(invalid(format!(
            "working copy path alias: {}",
            path.display()
        ))),
        Err(e) if !exact && e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Keep every opened directory alive until the operation below it finishes.
// Holding the handles denies rename/delete of those components.
pub(super) fn walk(
    root: &Root,
    relative: &str,
    create: bool,
) -> io::Result<Option<(PathBuf, Vec<File>)>> {
    let mut path = root.path.clone();
    let mut guards = Vec::new();
    for name in relative.split('/').filter(|name| !name.is_empty()) {
        let file = match child(&path, name)? {
            Some(file) => file,
            None if create => {
                fs::create_dir(path.join(name))?;
                child(&path, name)?.ok_or_else(|| invalid("new working directory disappeared"))?
            }
            None => return Ok(None),
        };
        if !file.metadata()?.is_dir() {
            return Err(invalid(format!(
                "expected working directory: {}",
                path.join(name).display()
            )));
        }
        guards.push(file);
        path.push(name);
    }
    Ok(Some((path, guards)))
}

pub(super) fn scan(
    root: &Root,
    paths: &[String],
    policy: &Policy,
    mut chunk: impl FnMut(blake3::Hash, &[u8]) -> io::Result<()>,
) -> io::Result<Inventory> {
    let mut entries = Inventory::new();
    let mut budget = InventoryBudget::default();
    let mut paths: Vec<_> = paths.iter().collect();
    paths.sort_unstable();
    for relative in paths {
        crate::cancellation::checkpoint()?;
        validate_path(relative)?;
        if policy.mode(relative).excluded() {
            continue;
        }
        let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        if let Some((parent, _guards)) = walk(root, parent, false)? {
            if let Some(file) = child(&parent, name)? {
                scan_entry(
                    &parent.join(name),
                    relative,
                    file,
                    policy,
                    &mut entries,
                    &mut budget,
                    &mut chunk,
                )?;
            }
        }
    }
    Ok(entries)
}

fn scan_entry(
    path: &Path,
    relative: &str,
    mut file: File,
    policy: &Policy,
    entries: &mut Inventory,
    budget: &mut InventoryBudget,
    chunk: &mut impl FnMut(blake3::Hash, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    validate_path(relative)?;
    let before = file.metadata()?;
    budget.add(relative, if before.is_file() { before.len() } else { 0 })?;
    let entry = if before.is_dir() {
        for child in sorted_children(path)? {
            let name = child
                .into_string()
                .map_err(|_| invalid("non-Unicode path"))?;
            validate_component(&name)?;
            let relative = format!("{relative}/{name}");
            if !policy.mode(&relative).excluded() {
                let path = path.join(name);
                scan_entry(
                    &path,
                    &relative,
                    open(&path)?,
                    policy,
                    entries,
                    budget,
                    chunk,
                )?;
            }
        }
        Entry::Directory
    } else if before.is_file() {
        let mut chunks = Vec::new();
        let mut remaining = before.len();
        let mut buffer = vec![0; remaining.min(CHUNK_SIZE as u64) as usize];
        while remaining != 0 {
            crate::cancellation::checkpoint()?;
            let n = remaining.min(CHUNK_SIZE as u64) as usize;
            progress::measure(Stage::LocalRead, n as u64, || {
                file.read_exact(&mut buffer[..n])
            })?;
            let id = progress::hash(&buffer[..n]);
            chunk(id, &buffer[..n])?;
            chunks.push(id.into());
            remaining -= n as u64;
        }
        Entry::File {
            size: before.len(),
            chunks,
        }
    } else {
        return Err(invalid("unsupported working copy entry"));
    };
    let after = file.metadata()?;
    if before.len() != after.len() || before.last_write_time() != after.last_write_time() {
        return Err(invalid(format!("working entry changed: {relative}")));
    }
    entries.insert(relative.into(), entry);
    Ok(())
}

pub(super) fn check_destination(root: &Root, relative: &str) -> io::Result<()> {
    validate_path(relative)?;
    let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
    if let Some((parent, _guards)) = walk(root, parent, false)? {
        if child(&parent, name)?.is_some() {
            return Err(invalid(format!(
                "hydration destination already exists: {relative}"
            )));
        }
    }
    Ok(())
}

pub(super) fn install(
    root: &Root,
    relative: &str,
    entry: &Entry,
    index: &Index,
    reader: &mut format::PackReader,
) -> io::Result<()> {
    validate_path(relative)?;
    let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
    let (dir, _guards) =
        walk(root, parent, true)?.ok_or_else(|| invalid("missing hydration parent"))?;
    if child(&dir, name)?.is_some() {
        return Err(invalid(format!(
            "hydration destination already exists: {relative}"
        )));
    }
    let target = dir.join(name);
    match entry {
        Entry::Directory => fs::create_dir(target),
        Entry::File { size, chunks } => {
            // Staging is on the same volume and outside all registered paths.
            // A process kill can leave a staging file at the workspace root.
            let mut temp = Builder::new()
                .prefix("~uv-hydrate-")
                .tempfile_in(&root.path)?;
            decode_file_with(index, *size, chunks, &mut temp, reader, true)?;
            #[cfg(test)]
            crate::fault::at("hydration-flush")?;
            progress::measure(Stage::LocalFlush, 0, || temp.as_file().sync_all())?;
            temp.persist_noclobber(target).map_err(|err| err.error)?;
            Ok(())
        }
    }
}
