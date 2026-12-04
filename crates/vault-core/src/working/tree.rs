//! Operations on untrusted relative names start at a pinned workspace fd.
use super::*;
use rustix::fs::{linkat, mkdirat, openat2, AtFlags, Mode, OFlags, ResolveFlags, CWD};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;

pub(super) type Root = File;

pub(super) fn open_root(path: &Path) -> io::Result<Root> {
    File::open(path)
}

fn open(root: &File, path: &str, flags: OFlags, mode: Mode) -> io::Result<File> {
    progress::measure(Stage::LocalMetadata, 0, || {
        Ok(openat2(
            root,
            path,
            flags | OFlags::CLOEXEC | OFlags::NONBLOCK,
            mode,
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?
        .into())
    })
}

#[derive(Serialize, Deserialize)]
pub(super) struct Witness {
    // dev, inode, length, ctime seconds and nanoseconds (Linux).
    stamp: (u64, u64, u64, i64, i64),
    entry: Entry,
}

pub(super) type Witnesses = BTreeMap<String, Witness>;

pub(super) fn scan(
    root: &Root,
    paths: &[String],
    policy: &Policy,
    chunk: impl FnMut(blake3::Hash, &[u8]) -> io::Result<()>,
) -> io::Result<Inventory> {
    scan_with_witnesses(root, paths, policy, None, None, chunk)
}

pub(super) fn scan_with_witnesses(
    root: &File,
    paths: &[String],
    policy: &Policy,
    reuse: Option<(&Witnesses, &Inventory)>,
    mut seen: Option<&mut Witnesses>,
    mut chunk: impl FnMut(blake3::Hash, &[u8]) -> io::Result<()>,
) -> io::Result<Inventory> {
    let mut entries = Inventory::new();
    let mut budget = InventoryBudget::default();
    let mut pending = paths.to_vec();
    pending.sort_unstable_by(|a, b| b.cmp(a));
    while let Some(path) = pending.pop() {
        crate::cancellation::checkpoint()?;
        validate_path(&path)?;
        if policy.mode(&path).excluded() {
            continue;
        }
        let mut file = match open(root, &path, OFlags::RDONLY, Mode::empty()) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound && paths.contains(&path) => continue,
            Err(e) => return Err(e),
        };
        let before = file.metadata()?;
        budget.add(&path, if before.is_file() { before.len() } else { 0 })?;
        let stamp = (
            before.dev(),
            before.ino(),
            before.len(),
            before.ctime(),
            before.ctime_nsec(),
        );
        let known = reuse.and_then(|(files, base)| {
            files
                .get(&path)
                .filter(|w| w.stamp == stamp && base.get(&path) == Some(&w.entry))
        });
        let entry = if before.is_dir() {
            let pinned = format!("/proc/self/fd/{}", file.as_raw_fd());
            for child in sorted_children(Path::new(&pinned))?.into_iter().rev() {
                let name = child.into_string().map_err(|_| invalid("non-UTF8 path"))?;
                validate_component(&name)?;
                if pending.len() as u64 >= MANIFEST_LIMIT / 20 {
                    return Err(invalid("too many pending working paths"));
                }
                pending.push(format!("{path}/{name}"));
            }
            Entry::Directory
        } else if let Some(witness) = known {
            witness.entry.clone()
        } else if before.is_file() {
            let mut chunks = Vec::new();
            let mut remaining = before.len();
            let mut buffer = vec![0; remaining.min(CHUNK_SIZE as u64) as usize];
            while remaining > 0 {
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
        if (before.ctime(), before.ctime_nsec(), before.len())
            != (after.ctime(), after.ctime_nsec(), after.len())
        {
            return Err(invalid(format!("working file changed: {path}")));
        }
        if before.is_file() {
            if let Some(ref mut files) = seen {
                files.insert(
                    path.clone(),
                    Witness {
                        stamp,
                        entry: entry.clone(),
                    },
                );
            }
        }
        entries.insert(path, entry);
    }
    Ok(entries)
}

// Include ignored and untracked sibling names in the destination check.
pub(super) fn check_destination(root: &File, path: &str) -> io::Result<()> {
    let mut parent = root.try_clone()?;
    let mut names = path.split('/').peekable();
    while let Some(name) = names.next() {
        for entry in fs::read_dir(format!("/proc/self/fd/{}", parent.as_raw_fd()))? {
            let found = entry?.file_name();
            if let Some(other) = found.to_str() {
                if other != name && other.eq_ignore_ascii_case(name) {
                    return Err(invalid(format!("destination case collision: {path}")));
                }
            }
        }
        if names.peek().is_some() {
            match open(&parent, name, OFlags::DIRECTORY, Mode::empty()) {
                Ok(dir) => parent = dir,
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

fn make_dirs(root: &File, path: &str) -> io::Result<File> {
    let mut current = root.try_clone()?;
    for name in path.split('/').filter(|s| !s.is_empty()) {
        match mkdirat(&current, name, Mode::RWXU) {
            Ok(()) => current.sync_all()?,
            Err(rustix::io::Errno::EXIST) => (),
            Err(e) => return Err(e.into()),
        }
        current = open(&current, name, OFlags::DIRECTORY, Mode::empty())?;
    }
    Ok(current)
}

pub(super) fn install(
    root: &File,
    path: &str,
    entry: &Entry,
    index: &Index,
    reader: &mut format::PackReader,
) -> io::Result<()> {
    validate_path(path)?;
    match entry {
        Entry::Directory => {
            make_dirs(root, path)?;
        }
        Entry::File { size, chunks } => {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let dir = make_dirs(root, parent)?;
            // Anonymous until all bytes verify. linkat fails on any existing name.
            let mut temp = open(
                &dir,
                ".",
                OFlags::TMPFILE | OFlags::RDWR,
                Mode::RUSR | Mode::WUSR,
            )?;
            decode_file_with(index, *size, chunks, &mut temp, reader, true)?;
            #[cfg(test)]
            crate::fault::at("hydration-flush")?;
            progress::measure(Stage::LocalFlush, 0, || temp.sync_all())?;
            linkat(
                CWD,
                format!("/proc/self/fd/{}", temp.as_raw_fd()),
                &dir,
                name,
                AtFlags::SYMLINK_FOLLOW,
            )?;
            progress::measure(Stage::LocalFlush, 0, || dir.sync_all())?;
        }
    }
    Ok(())
}
