//! NTFS quarantine transaction, compiled only into unit-test binaries.
use super::*;
use std::mem::{offset_of, size_of};
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle},
};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FileEaInformation, FileNameInformation, FileRenameInformation, NtCreateFile,
    NtQueryInformationFile, NtSetInformationFile, FILE_EA_INFORMATION, FILE_NON_DIRECTORY_FILE,
    FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
};
use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, GENERIC_READ,
    INVALID_HANDLE_VALUE, OBJ_DONT_REPARSE, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    ExtendedFileIdType, FileDispositionInfo, FileIdInfo, FileStreamInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, OpenFileById,
    SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_ARCHIVE,
    FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0,
    FILE_ID_INFO, FILE_NAME_INFO, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STREAM_INFO, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const QUARANTINE: &str = "eviction-quarantine";

fn locked_leaf(parent: &File, name: &std::ffi::OsStr) -> io::Result<Option<File>> {
    guarded_leaf(parent, name, FILE_SHARE_READ)
}

fn guarded_leaf(parent: &File, name: &std::ffi::OsStr, share: u32) -> io::Result<Option<File>> {
    let mut name: Vec<_> = name.encode_wide().collect();
    if name.is_empty() || name.iter().any(|c| [0, 47, 58, 92].contains(c)) {
        return Err(invalid("expected a single NTFS file name"));
    }
    let byte_len = u16::try_from(std::mem::size_of_val(name.as_slice()))
        .map_err(|_| invalid("NTFS file name is too long"))?;
    let object_name = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &object_name,
        Attributes: OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = INVALID_HANDLE_VALUE;
    let mut status = IO_STATUS_BLOCK::default();
    // Resolve only the leaf, relative to the already pinned parent handle.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            GENERIC_READ | DELETE | SYNCHRONIZE,
            &attributes,
            &mut status,
            std::ptr::null(),
            0,
            share,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if result < 0 {
        let error = io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(result) } as i32);
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let file = unsafe { File::from_raw_handle(handle) };
    let mut buffer = vec![0u32; 16_384];
    let result = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<u32>()) as u32,
            FileNameInformation,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    let start = offset_of!(FILE_NAME_INFO, FileName);
    let name_bytes = buffer[0] as usize;
    if !name_bytes.is_multiple_of(2) || name_bytes + start > buffer.len() * size_of::<u32>() {
        return Err(invalid("invalid NTFS name information"));
    }
    let actual = unsafe {
        std::slice::from_raw_parts(
            buffer.as_ptr().cast::<u8>().add(start).cast::<u16>(),
            name_bytes / 2,
        )
    };
    if actual.rsplit(|c| *c == 92).next() != Some(&name) {
        return Err(invalid("eviction path resolves through a case alias"));
    }
    Ok(Some(file))
}

fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut info = FILE_ID_INFO::default();
    // Query the identity of the open object on its actual volume.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

fn plain_file(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The handle remains open and the initialized output has the API size.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & !(FILE_ATTRIBUTE_NORMAL | FILE_ATTRIBUTE_ARCHIVE) != 0
    {
        return Err(invalid(
            "eviction blocks hard links and unsupported NTFS attributes",
        ));
    }
    let mut status = IO_STATUS_BLOCK::default();
    let mut ea = FILE_EA_INFORMATION::default();
    let result = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&mut ea as *mut FILE_EA_INFORMATION).cast(),
            size_of::<FILE_EA_INFORMATION>() as u32,
            FileEaInformation,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    if ea.EaSize != 0 {
        return Err(invalid("eviction blocks NTFS extended attributes"));
    }
    let mut streams = [0u64; 1024];
    // The aligned buffer holds FILE_STREAM_INFO followed by its stream name.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            streams.as_mut_ptr().cast(),
            size_of::<[u64; 1024]>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let info_stream = unsafe { &*streams.as_ptr().cast::<FILE_STREAM_INFO>() };
    let expected = [58u16, 58, 36, 68, 65, 84, 65]; // ::$DATA
    if info_stream.NextEntryOffset != 0
        || info_stream.StreamNameLength != size_of::<[u16; 7]>() as u32
    {
        return Err(invalid("eviction blocks alternate data streams"));
    }
    let actual = unsafe {
        let start = streams
            .as_ptr()
            .cast::<u8>()
            .add(offset_of!(FILE_STREAM_INFO, StreamName));
        std::slice::from_raw_parts(start.cast::<u16>(), expected.len())
    };
    if actual != expected {
        return Err(invalid("unexpected NTFS data stream"));
    }
    identity(file)
}

fn fingerprint(file: &mut File, expected: Option<&Entry>) -> io::Result<String> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let size = file.metadata()?.len();
    let mut remaining = size;
    let mut buffer = vec![0; remaining.min(CHUNK_SIZE as u64) as usize];
    let mut hash = blake3::Hasher::new();
    let chunks = match expected {
        Some(Entry::File {
            size: expected_size,
            chunks,
        }) if *expected_size == size => Some(chunks),
        Some(_) => return Err(invalid("file differs from published base")),
        None => None,
    };
    for index in 0..size.div_ceil(CHUNK_SIZE as u64) {
        cancellation::checkpoint()?;
        let n = remaining.min(CHUNK_SIZE as u64) as usize;
        file.read_exact(&mut buffer[..n])?;
        if chunks.is_some_and(|chunks| {
            chunks.get(index as usize).map(|id| id.hash()) != Some(blake3::hash(&buffer[..n]))
        }) {
            return Err(invalid("file differs from published base"));
        }
        hash.update(&buffer[..n]);
        remaining -= n as u64;
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid("file grew during eviction validation"));
    }
    Ok(hash.finalize().to_hex().to_string())
}

fn rename_handle(file: &File, parent: &File, destination: &std::ffi::OsStr) -> io::Result<()> {
    let utf16: Vec<_> = destination.encode_wide().collect();
    let name_bytes = std::mem::size_of_val(utf16.as_slice());
    let bytes =
        (offset_of!(FILE_RENAME_INFO, FileName) + name_bytes).max(size_of::<FILE_RENAME_INFO>());
    let length = u32::try_from(bytes).map_err(|_| invalid("eviction destination name too long"))?;
    // The aligned, zeroed record leaves ReplaceIfExists false.
    let mut storage =
        vec![FILE_RENAME_INFO::default(); bytes.div_ceil(size_of::<FILE_RENAME_INFO>())];
    storage[0].FileNameLength = name_bytes as u32;
    storage[0].RootDirectory = parent.as_raw_handle();
    unsafe {
        let name = storage
            .as_mut_ptr()
            .cast::<u8>()
            .add(offset_of!(FILE_RENAME_INFO, FileName));
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), name.cast::<u16>(), utf16.len());
        let mut status = IO_STATUS_BLOCK::default();
        let result = NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            storage.as_ptr().cast(),
            length,
            FileRenameInformation,
        );
        if result < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(result) as i32
            ));
        }
    }
    Ok(())
}

fn locked_policy(copy: &Copy) -> io::Result<(Policy, Option<File>)> {
    let guard = copy
        .binding
        .policy
        .as_deref()
        .map(open_archive_source)
        .transpose()?;
    let registration: ownership::Project =
        ownership::read_record(&copy.vault.root.join("projects").join(&copy.binding.project))?;
    Ok((Policy::load(&copy.binding, &registration.workspace)?, guard))
}

fn receipt_path(folder: &Path, token: &str) -> PathBuf {
    folder.join(format!("{token}.receipt"))
}

pub(super) fn quarantine_fixture(state: &Path, relative: &str) -> io::Result<PathBuf> {
    validate_path(relative)?;
    let mut copy = Copy::open(state)?;
    let _writer = copy.vault.writer_lock()?;
    let _state_dir = tree::open_root(&copy.dir)?;
    if copy.state.journal.is_some() || copy.state.absent.contains(relative) {
        return Err(invalid("working copy is not ready for eviction"));
    }
    let (policy, _policy_guard) = locked_policy(&copy)?;
    if policy.mode(relative) != Mode::Managed {
        return Err(invalid("policy does not allow eviction of this path"));
    }
    let revision = copy
        .state
        .base
        .as_deref()
        .ok_or_else(|| invalid("working copy has no published base"))?;
    let manifest = copy.manifest(revision)?;
    let expected = manifest
        .entries
        .get(relative)
        .ok_or_else(|| invalid("path absent from base"))?;
    fault::at("evict-before-verify")?;
    copy.vault.verify(revision)?;
    let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
    let (_, guards) = tree::walk(&copy.root, parent, false)?
        .ok_or_else(|| invalid("eviction source parent missing"))?;
    let mut source = locked_leaf(guards.last().unwrap_or(copy.root.guard()), name.as_ref())?
        .ok_or_else(|| invalid("eviction source missing"))?;
    let (volume, file) = plain_file(&source)?;
    let content = fingerprint(&mut source, Some(expected))?;
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    let token = blake3::Hash::from_bytes(random).to_hex().to_string();
    let folder = copy.dir.join(QUARANTINE);
    match fs::create_dir(&folder) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let folder = directory(&folder)?;
    let quarantine = tree::open_root(&folder)?;
    let (source_volume, source_parent) = identity(guards.last().unwrap_or(copy.root.guard()))?;
    let (quarantine_volume, quarantine_parent) = identity(quarantine.guard())?;
    if volume != source_volume || volume != quarantine_volume {
        return Err(invalid("quarantine must be on the source NTFS volume"));
    }
    let destination = folder.join(&token);
    copy.state.journal_policy = Some(policy.fingerprint()?);
    let intent = EvictionIntent {
        path: relative.to_owned(),
        revision: revision.to_owned(),
        token,
        volume,
        file,
        content: content.clone(),
        source_parent,
        quarantine_parent,
    };
    write_checked(&receipt_path(&folder, &intent.token), &intent)?;
    copy.state.journal = Some(Operation::Evict(intent));
    copy.save()?;
    eviction_vm::fence_state(&copy.dir)?;
    fault::at("evict-before-rename")?;
    if plain_file(&source)? != (volume, file)
        || fingerprint(&mut source, Some(expected))? != content
    {
        return Err(invalid("source file changed before quarantine"));
    }
    rename_handle(
        &source,
        quarantine.guard(),
        destination.file_name().unwrap(),
    )?;
    eviction_vm::fence_state(&copy.dir)?;
    fault::at("evict-after-rename")?;
    if plain_file(&source)? != (volume, file)
        || fingerprint(&mut source, Some(expected))? != content
    {
        return Err(invalid("quarantined file changed during eviction"));
    }
    copy.state.inventory.remove(relative);
    copy.state.absent.insert(relative.to_owned());
    copy.state.hydration = "partial".into();
    copy.state.dirty = true;
    copy.state.journal = None;
    copy.state.journal_policy = None;
    copy.save()?;
    eviction_vm::fence_state(&copy.dir)?;
    Ok(destination)
}

/// Roll back an interrupted fixture transaction offline. A collision, missing
/// evidence or a changed object leaves the journal and both paths untouched.
pub(super) fn rollback_fixture(state: &Path) -> io::Result<()> {
    let (dir, _lock) = lock_state(state)?;
    let _state_dir = tree::open_root(&dir)?;
    let mut saved: State = read_checked(&dir.join("state"))?;
    let intent = match saved.journal.as_ref() {
        Some(Operation::Evict(intent)) => intent,
        None => return Ok(()),
        _ => return Err(invalid("pending operation is not eviction")),
    };
    validate_path(&intent.path)?;
    validate_id(&intent.token)?;
    validate_id(&intent.content)?;
    validate_id(&intent.revision)?;
    if saved.base.as_deref() != Some(&intent.revision) {
        return Err(invalid("base changed during eviction"));
    }
    let binding: Binding = read_checked(&dir.join("binding"))?;
    if !binding.paths.iter().any(|root| {
        intent.path == *root
            || intent
                .path
                .strip_prefix(root)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }) {
        return Err(invalid("eviction journal outside working-copy paths"));
    }
    let root_dir = directory(&binding.root)?;
    if root_dir != binding.root {
        return Err(invalid("working-copy root moved"));
    }
    disjoint(&root_dir, &dir)?;
    local_mount(&root_dir)?;
    let root = tree::open_root(&root_dir)?;
    let (parent, name) = intent.path.rsplit_once('/').unwrap_or(("", &intent.path));
    let (_, guards) = tree::walk(&root, parent, false)?
        .ok_or_else(|| invalid("original parent missing during recovery"))?;
    let folder = directory(&dir.join(QUARANTINE))?;
    let quarantine = tree::open_root(&folder)?;
    if identity(guards.last().unwrap_or(root.guard()))? != (intent.volume, intent.source_parent)
        || identity(quarantine.guard())? != (intent.volume, intent.quarantine_parent)
    {
        return Err(invalid("eviction source or quarantine directory changed"));
    }
    let parent = guards.last().unwrap_or(root.guard());
    let at_source = locked_leaf(parent, name.as_ref())?;
    let quarantined = locked_leaf(quarantine.guard(), intent.token.as_ref())?;
    let (mut file, restore) = match (at_source, quarantined) {
        (Some(file), None) => (file, false),
        (None, Some(file)) => (file, true),
        _ => return Err(invalid("ambiguous eviction recovery locations")),
    };
    if plain_file(&file)? != (intent.volume, intent.file)
        || fingerprint(&mut file, None)? != intent.content
    {
        return Err(invalid("eviction recovery object changed"));
    }
    if restore {
        rename_handle(&file, parent, name.as_ref())?;
    }
    eviction_vm::fence_state(&dir)?;
    fault::at("evict-after-rollback")?;
    saved.journal = None;
    saved.journal_policy = None;
    write_checked(&dir.join("state"), &saved)?;
    eviction_vm::fence_state(&dir)
}

fn open_by_id(volume_hint: &File, identifier: [u8; 16]) -> io::Result<File> {
    let id = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 {
                Identifier: identifier,
            },
        },
    };
    // Query only attributes on the already identified local volume.
    let handle = unsafe {
        OpenFileById(
            volume_hint.as_raw_handle(),
            &id,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_handle(handle) })
    }
}

fn confirm_identity_removed(volume_hint: &File, intent: &EvictionIntent) -> io::Result<()> {
    match open_by_id(volume_hint, intent.file) {
        Ok(_) => Err(invalid("eviction file identity is still on the volume")),
        Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(()),
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            // The qualification NTFS returns this for a stale file ID. Check
            // that the same lookup still succeeds on the live directory ID.
            // This branch is confined to the fixture backend.
            let control = open_by_id(volume_hint, intent.quarantine_parent)?;
            if identity(&control)? != (intent.volume, intent.quarantine_parent) {
                return Err(invalid("NTFS identity control probe disagrees"));
            }
            Ok(())
        }
        // In particular, access denied and delete-pending are not absence.
        Err(error) => Err(error),
    }
}

/// Release the quarantined bytes only after a fresh verification, using the
/// guarded handle as the removal target. Available only to disposable tests.
/// A retry can complete a pending deletion without targeting the source name.
pub(super) fn purge_fixture(state: &Path, token: &str) -> io::Result<()> {
    validate_id(token)?;
    let mut copy = Copy::open(state)?;
    let _writer = copy.vault.writer_lock()?;
    let _state_dir = tree::open_root(&copy.dir)?;
    let folder = directory(&copy.dir.join(QUARANTINE))?;
    let quarantine = tree::open_root(&folder)?;
    let intent: EvictionIntent = read_checked(&receipt_path(&folder, token))?;
    validate_path(&intent.path)?;
    validate_id(&intent.content)?;
    if intent.token != token
        || copy.state.base.as_deref() != Some(&intent.revision)
        || !copy.state.absent.contains(&intent.path)
    {
        return Err(invalid("eviction proof is stale"));
    }
    let pending = match copy.state.journal.as_ref() {
        Some(Operation::Purge(previous)) if previous == &intent => true,
        None => false,
        _ => return Err(invalid("resolve the pending working-copy operation first")),
    };
    let (policy, _policy_guard) = locked_policy(&copy)?;
    if policy.mode(&intent.path) != Mode::Managed {
        return Err(invalid("policy does not allow eviction of this path"));
    }
    let manifest = copy.manifest(&intent.revision)?;
    let expected = manifest
        .entries
        .get(&intent.path)
        .ok_or_else(|| invalid("path absent from base"))?;
    copy.vault.verify(&intent.revision)?;

    let (parent, name) = intent.path.rsplit_once('/').unwrap_or(("", &intent.path));
    let (_, guards) = tree::walk(&copy.root, parent, false)?
        .ok_or_else(|| invalid("original parent missing during purge"))?;
    if identity(guards.last().unwrap_or(copy.root.guard()))?
        != (intent.volume, intent.source_parent)
        || identity(quarantine.guard())? != (intent.volume, intent.quarantine_parent)
    {
        return Err(invalid("eviction source or quarantine directory changed"));
    }
    if locked_leaf(guards.last().unwrap_or(copy.root.guard()), name.as_ref())?.is_some() {
        return Err(invalid("working file has reappeared"));
    }
    let completed = folder.join(format!("{token}.purged"));
    match read_checked::<EvictionIntent>(&completed) {
        Ok(proof)
            if proof == intent && locked_leaf(quarantine.guard(), token.as_ref())?.is_none() =>
        {
            confirm_identity_removed(quarantine.guard(), &intent)?;
            if pending {
                copy.state.journal = None;
                copy.state.journal_policy = None;
                copy.save()?;
                eviction_vm::fence_state(&copy.dir)?;
            }
            return Ok(());
        }
        Ok(_) => return Err(invalid("purge completion evidence disagrees")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    if let Some(mut file) = guarded_leaf(quarantine.guard(), token.as_ref(), 0)? {
        if plain_file(&file)? != (intent.volume, intent.file)
            || fingerprint(&mut file, Some(expected))? != intent.content
        {
            return Err(invalid("quarantined object changed"));
        }
        let policy_id = policy.fingerprint()?;
        if pending && copy.state.journal_policy.as_deref() != Some(&policy_id) {
            return Err(invalid("policy changed during purge"));
        }
        if !pending {
            copy.state.journal_policy = Some(policy_id);
            copy.state.journal = Some(Operation::Purge(intent.clone()));
            copy.save()?;
        }
        eviction_vm::fence_state(&copy.dir)?;
        fault::at("evict-before-disposition")?;
        if plain_file(&file)? != (intent.volume, intent.file)
            || fingerprint(&mut file, Some(expected))? != intent.content
        {
            return Err(invalid("quarantined object changed before disposition"));
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // The open handle denies write and delete sharing. The kernel applies
        // removal to that object identity when its handles close.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(file);
        eviction_vm::fence_state(&copy.dir)?;
        fault::at("evict-after-disposition")?;
        if locked_leaf(quarantine.guard(), token.as_ref())?.is_some() {
            return Err(invalid("quarantine disposition is pending"));
        }
    } else if !pending {
        return Err(invalid("no quarantined object or pending purge"));
    }

    confirm_identity_removed(quarantine.guard(), &intent)?;
    write_checked(&completed, &intent)?;
    eviction_vm::fence_state(&copy.dir)?;
    copy.state.journal = None;
    copy.state.journal_policy = None;
    copy.save()?;
    eviction_vm::fence_state(&copy.dir)
}
