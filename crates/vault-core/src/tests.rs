//! Archive publication tests run natively on Windows as well as Linux.
use super::*;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BOUNDARIES: [&str; 6] = [
    "pack-publish",
    "pack-visible",
    "index-head",
    "index-visible",
    "manifest-publish",
    "manifest-visible",
];

struct Fixture {
    temp: tempfile::TempDir,
    vault: Vault,
    work: PathBuf,
    output: PathBuf,
    old: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        let output = temp.path().join("output");
        fs::create_dir(&work).unwrap();
        fs::create_dir(&output).unwrap();
        let vault = Vault::init_indexed(&temp.path().join("vault")).unwrap();
        vault.add_workspace("w", &work, 1).unwrap();
        vault.add_project("p", "w", None, &["file".into()]).unwrap();
        fs::write(work.join("file"), b"old").unwrap();
        let old = vault.archive(&work, "p", &["file".into()]).unwrap();
        fs::write(work.join("file"), b"new").unwrap();
        Self {
            temp,
            vault,
            work,
            output,
            old,
        }
    }

    fn check_interrupted(&self, point: &str) {
        let report: serde_json::Value =
            serde_json::from_str(&self.vault.index_report(1, None, true).unwrap()).unwrap();
        let head_published = matches!(
            point,
            "index-visible" | "manifest-publish" | "manifest-visible"
        );
        assert_eq!(
            report["domain_generation"],
            if head_published { 2 } else { 1 },
            "{point}"
        );
        assert_eq!(
            fs::read_dir(self.vault.root.join("manifests"))
                .unwrap()
                .count(),
            if point == "manifest-visible" { 2 } else { 1 },
            "{point}: an incomplete revision must not become visible"
        );
    }

    fn check_retry(&self) {
        let vault = Vault::open(&self.vault.root).unwrap();
        vault.verify(&self.old).unwrap();
        let restored = vault.restore(&self.old, &self.output).unwrap();
        assert_eq!(fs::read(restored.join("file")).unwrap(), b"old");
        assert_eq!(fs::read(self.work.join("file")).unwrap(), b"new");
        // Reopening and retrying must release the old writer lock and accept
        // either an orphan pack or an already-visible index/manifest safely.
        let new = vault.archive(&self.work, "p", &["file".into()]).unwrap();
        assert_ne!(new, self.old);
        vault.verify(&new).unwrap();
        let restored = vault.restore(&new, &self.output).unwrap();
        assert_eq!(fs::read(restored.join("file")).unwrap(), b"new");
        assert_eq!(
            vault.archive(&self.work, "p", &["file".into()]).unwrap(),
            new
        );
        let packs = vault.packs(Some(Profile::from_level(1).unwrap())).unwrap();
        assert_eq!(fs::read_dir(packs).unwrap().count(), 2);
        vault.index_report(1, None, true).unwrap();
    }
}

#[test]
fn archive_publication_errors_preserve_history_and_retry() {
    // These are injected OS errors, not an actual exhausted NTFS volume or
    // disconnected server. Real storage failures need separate fixtures.
    #[cfg(windows)]
    let errors = [112, 64]; // ERROR_DISK_FULL, ERROR_NETNAME_DELETED
    #[cfg(not(windows))]
    let errors = [28, 107]; // ENOSPC, ENOTCONN on Linux
    for point in BOUNDARIES {
        for errno in errors {
            let f = Fixture::new();
            fault::inject(point, errno);
            let error = f.vault.archive(&f.work, "p", &["file".into()]).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(errno), "{point}");
            f.check_interrupted(point);
            f.check_retry();
        }
    }
}

// Ensure a failing assertion or timeout never leaves a blocked child running.
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn archive_process_kill_preserves_history_and_retry() {
    const ROOT: &str = "UV_TEST_ARCHIVE_ROOT";
    const POINT: &str = "UV_TEST_ARCHIVE_POINT";
    if let Some(root) = std::env::var_os(ROOT) {
        let requested = std::env::var(POINT).unwrap();
        let point = BOUNDARIES.into_iter().find(|p| *p == requested).unwrap();
        let root = Path::new(&root);
        fault::inject(point, -1);
        Vault::open(&root.join("vault"))
            .unwrap()
            .archive(&root.join("work"), "p", &["file".into()])
            .unwrap();
        panic!("archive missed publication barrier");
    }
    for point in BOUNDARIES {
        let f = Fixture::new();
        let barrier = f.temp.path().join("barrier");
        let mut child = ChildGuard(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::archive_process_kill_preserves_history_and_retry",
                ])
                .env(ROOT, f.temp.path())
                .env(POINT, point)
                .env("UV_TEST_KILL_BARRIER", &barrier)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while !barrier.exists() && Instant::now() < deadline {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "{point}: child exited early"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(barrier.exists(), "{point}: publication barrier timed out");
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        f.check_interrupted(point);
        f.check_retry();
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn restore_process_kill_leaves_only_staging_and_retry_publishes() {
    const ROOT: &str = "UV_TEST_RESTORE_ROOT";
    const REVISION: &str = "UV_TEST_RESTORE_REVISION";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = Path::new(&root);
        fault::inject("restore-file-staged", -1);
        Vault::open(&root.join("vault"))
            .unwrap()
            .restore(&std::env::var(REVISION).unwrap(), &root.join("output"))
            .unwrap();
        panic!("restore missed staging barrier");
    }
    let f = Fixture::new();
    fault::inject("restore-before-publish", 28);
    assert!(f.vault.restore(&f.old, &f.output).is_err());
    assert_eq!(fs::read_dir(&f.output).unwrap().count(), 0);

    let barrier = f.temp.path().join("restore-barrier");
    let mut child = ChildGuard(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::restore_process_kill_leaves_only_staging_and_retry_publishes",
            ])
            .env(ROOT, f.temp.path())
            .env(REVISION, &f.old)
            .env("UV_TEST_KILL_BARRIER", &barrier)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while !barrier.exists() && Instant::now() < deadline {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "restore child exited early"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(barrier.exists(), "restore staging barrier timed out");
    child.0.kill().unwrap();
    child.0.wait().unwrap();

    let entries: Vec<_> = fs::read_dir(&f.output)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].to_string_lossy().starts_with("~uv-restore-"));
    f.vault.verify(&f.old).unwrap();
    let restored = f.vault.restore(&f.old, &f.output).unwrap();
    assert!(restored
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("vault-restore-"));
    assert_eq!(fs::read(restored.join("file")).unwrap(), b"old");
}

#[test]
fn multi_pack_archive_is_atomic_and_deduplicates_through_checkpoint() {
    let f = Fixture::new();
    pack_set::TEST_TARGET.set(120);
    let data: Vec<_> = (0..19)
        .map(|i| (format!("file-{i:02}"), format!("chunk-{i:02}")))
        .collect();
    // Archive a directory so the same contents appear in more than one file.
    fs::remove_file(f.work.join("file")).unwrap();
    let dir = f.work.join("file");
    fs::create_dir(&dir).unwrap();
    for (name, value) in &data {
        fs::write(dir.join(name), value).unwrap();
    }
    fs::write(dir.join("zz-duplicate"), &data[0].1).unwrap();
    let other = f.work.join("other");
    fs::create_dir(&other).unwrap();
    f.vault
        .add_project("other", "w", Some(9), &["other".into()])
        .unwrap();
    fs::write(other.join("entry"), &data[0].1).unwrap();
    let foreign = f
        .vault
        .archive(&f.work, "other", &["other".into()])
        .unwrap();
    let profile = Profile::from_level(1).unwrap();
    let pack_path = f.vault.packs(Some(profile)).unwrap();
    let generation = |scrub| {
        let report = f.vault.index_report(1, None, scrub).unwrap();
        serde_json::from_str::<serde_json::Value>(&report).unwrap()
    };
    fault::inject("index-head", 28);
    assert_eq!(
        f.vault
            .archive(&f.work, "p", &["file".into()])
            .unwrap_err()
            .raw_os_error(),
        Some(28)
    );
    assert_eq!(fs::read_dir(&pack_path).unwrap().count(), 20);
    assert_eq!(generation(false)["domain_generation"], 1);
    f.vault.verify(&f.old).unwrap();
    f.vault.verify(&foreign).unwrap();
    let new = f.vault.archive(&f.work, "p", &["file".into()]).unwrap();
    let stats = generation(true);
    assert_eq!(stats["chunks"], 20);
    assert_eq!(stats["domain_generation"], 20);
    assert_eq!(fs::read_dir(&pack_path).unwrap().count(), 20);
    assert_eq!(
        f.vault.archive(&f.work, "p", &["file".into()]).unwrap(),
        new
    );
    let out = f.vault.restore(&new, &f.output).unwrap().join("file");
    for (name, value) in &data {
        assert_eq!(fs::read_to_string(out.join(name)).unwrap(), *value);
    }
    assert_eq!(
        fs::read_to_string(out.join("zz-duplicate")).unwrap(),
        data[0].1
    );
}

#[test]
fn archive_repairs_missing_index_references_from_identical_source() {
    let f = Fixture::new();
    let head = f.vault.root.join("indexes/HEAD");
    let prior = fs::read(&head).unwrap();
    let revision = f.vault.archive(&f.work, "p", &["file".into()]).unwrap();
    let manifest = f.vault.manifest_path(&revision).unwrap();
    let published = fs::read(&manifest).unwrap();
    fs::write(head, prior).unwrap();
    f.vault.verify(&f.old).unwrap();
    assert!(f.vault.verify(&revision).is_err());
    assert_eq!(
        f.vault.archive(&f.work, "p", &["file".into()]).unwrap(),
        revision
    );
    assert_eq!(fs::read(manifest).unwrap(), published);
    f.vault.verify(&revision).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_archive_rejects_an_existing_shared_writer() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    let writer = OpenOptions::new()
        .write(true)
        .share_mode(7)
        .open(f.work.join("file"))
        .unwrap();
    let error = f.vault.archive(&f.work, "p", &["file".into()]).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
    drop(writer);
    f.check_retry();
}

#[cfg(windows)]
#[test]
fn windows_archive_source_guard_blocks_writes_and_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("source");
    fs::write(&path, b"original").unwrap();
    let mut source = open_archive_source(&path).unwrap();
    assert!(File::open(&path).is_ok()); // Other readers remain permitted.
    assert_eq!(
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap_err()
            .raw_os_error(),
        Some(32)
    );
    assert!(fs::rename(&path, temp.path().join("moved")).is_err());
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"original");
    drop(source);
    fs::write(&path, b"changed after close").unwrap();
}

#[cfg(windows)]
#[test]
fn windows_blocked_head_replacement_preserves_old_revision() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    let path = f.vault.root.join("indexes/HEAD");
    let old_head = fs::read(&path).unwrap();
    // A reader that denies FILE_SHARE_DELETE must cause publication to fail,
    // preserving the old HEAD rather than removing it before replacement.
    let reader = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    assert!(f.vault.archive(&f.work, "p", &["file".into()]).is_err());
    assert_eq!(fs::read(&path).unwrap(), old_head);
    f.vault.verify(&f.old).unwrap();
    drop(reader);
    f.check_retry();
}
