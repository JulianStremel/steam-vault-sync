use super::*;
use serde_json::{json, Value};
use std::cell::Cell;

thread_local! { static STOP:Cell<Option<&'static str>>=const {Cell::new(None)}; }
pub(super) fn interrupt(point: &str) -> io::Result<()> {
    if STOP.get() == Some(point) {
        STOP.set(None);
        return Err(io::Error::other("injected interruption"));
    }
    Ok(())
}

struct Fixture {
    temp: tempfile::TempDir,
    work: PathBuf,
    state: PathBuf,
    vault: Vault,
    policy: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        Self::with_format(cfg!(windows))
    }
    fn with_format(indexed: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        fs::create_dir_all(work.join("data")).unwrap();
        let vault = if indexed {
            Vault::init_indexed(&temp.path().join("vault"))
        } else {
            Vault::init_strict(&temp.path().join("vault"))
        }
        .unwrap();
        vault.add_workspace("w", &work, 1).unwrap();
        vault.add_project("p", "w", None, &["data".into()]).unwrap();
        let state = temp.path().join("state");
        let policy = temp.path().join("policy.json");
        fs::write(&policy, "{}").unwrap();
        bind(&vault.root, &work, "p", &state, Some(&policy)).unwrap();
        Self {
            temp,
            work,
            state,
            vault,
            policy,
        }
    }
    fn put(&self, name: &str, data: &str) {
        fs::write(self.work.join("data").join(name), data).unwrap();
    }
    fn sync(&self) -> Value {
        serde_json::from_str(&run("sync", &self.state, None).unwrap()).unwrap()
    }
    fn fresh(&self) -> PathBuf {
        let path = self.temp.path().join("fresh");
        bind(&self.vault.root, &self.work, "p", &path, Some(&self.policy)).unwrap();
        path
    }
    fn restored(&self, id: &str) -> PathBuf {
        let out = self.temp.path().join("out");
        fs::create_dir_all(&out).unwrap();
        self.vault.verify(id).unwrap();
        self.vault.restore(id, &out).unwrap()
    }
}
#[test]
fn bind_publishes_complete_state_and_never_replaces_existing_directory() {
    let f = Fixture::with_format(true);
    let pending = f.temp.path().join("new-state");
    crate::fault::inject("bind-before-publish", 5);
    assert!(bind(&f.vault.root, &f.work, "p", &pending, None).is_err());
    assert!(!pending.exists());
    assert!(!fs::read_dir(f.temp.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".vault-bind-")
    }));

    fs::create_dir(&pending).unwrap();
    assert!(bind(&f.vault.root, &f.work, "p", &pending, None).is_err());
    assert_eq!(fs::read_dir(&pending).unwrap().count(), 0);
    fs::remove_dir(&pending).unwrap();
    bind(&f.vault.root, &f.work, "p", &pending, None).unwrap();

    let saved = inspect(&pending).unwrap();
    assert_eq!(saved.project, "p");
    assert_eq!(saved.paths, ["data"]);
    assert!(!saved.recovery_required);
    assert!(saved.base.is_none());
}

#[test]
fn inspection_reads_local_state_with_repository_offline() {
    let f = Fixture::with_format(true);
    f.put("file", "published");
    let id = f.sync()["revision"].as_str().unwrap().to_owned();
    fs::rename(&f.vault.root, f.temp.path().join("offline")).unwrap();
    let saved = inspect(&f.state).unwrap();
    assert_eq!(saved.base.as_deref(), Some(id.as_str()));
    assert_eq!(saved.vault, f.vault.root);
    assert!(!saved.recovery_required);
}

#[test]
fn cancelled_operation_preserves_published_revision_and_scope_is_reset() {
    let f = Fixture::with_format(true);
    f.put("file", "old revision");
    let id = f.sync()["revision"].as_str().unwrap().to_owned();
    f.put("file", "new contents");
    let cancelled = cancellation::Cancellation::default();
    cancelled.request();
    let rejected = cancelled.scope(|| run("sync", &f.state, None)).unwrap_err();
    assert_eq!(rejected.kind(), io::ErrorKind::Interrupted);
    let status = inspect(&f.state).unwrap();
    assert_eq!(status.base.as_deref(), Some(id.as_str()));
    assert!(!status.recovery_required);
    let out = f.temp.path().join("cancelled-restore");
    fs::create_dir(&out).unwrap();
    let rejected = cancelled.scope(|| f.vault.restore(&id, &out)).unwrap_err();
    assert_eq!(rejected.kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    assert_ne!(f.sync()["revision"].as_str().unwrap(), id);
    f.vault.verify(&id).unwrap();
}

#[test]
fn incremental_history_and_cache() {
    let f = Fixture::new();
    for (name, data) in [
        ("keep", "keep"),
        ("edit", "one"),
        ("move", "move"),
        ("del", "delete"),
    ] {
        f.put(name, data);
    }
    let one = f.sync();
    let first = one["revision"].as_str().unwrap();
    let client = Copy::open(&f.state).unwrap();
    let packs = f.vault.packs(Some(client.profile)).unwrap();
    drop(client);
    let pack_count = fs::read_dir(&packs).unwrap().count();
    #[cfg(target_os = "linux")]
    format::DECODES.set(0);
    assert_eq!(f.sync()["revision"], first);
    #[cfg(target_os = "linux")]
    if rustix::fs::fstatfs(File::open(&packs).unwrap())
        .unwrap()
        .f_type as u32
        != 0x01021994
    {
        assert_eq!(
            format::DECODES.get(),
            0,
            "warm sync transferred pack payload"
        );
    }
    assert_eq!(fs::read_dir(&packs).unwrap().count(), pack_count);
    fs::rename(f.work.join("data/move"), f.work.join("data/moved")).unwrap();
    fs::remove_file(f.work.join("data/del")).unwrap();
    f.put("edit", "two");
    f.put("added", "new");
    let two = f.sync();
    assert_eq!(two["changes"]["data/keep"], "unchanged");
    assert_eq!(two["changes"]["data/del"], "deleted");
    assert_eq!(two["changes"]["data/edit"], "modified");
    assert_eq!(two["changes"]["data/added"], "created");
    assert_eq!(two["changes"]["data/moved"], "renamed from data/move");
    for (id, files) in [
        (
            first,
            vec![
                ("keep", "keep"),
                ("edit", "one"),
                ("move", "move"),
                ("del", "delete"),
            ],
        ),
        (
            two["revision"].as_str().unwrap(),
            vec![
                ("keep", "keep"),
                ("edit", "two"),
                ("added", "new"),
                ("moved", "move"),
            ],
        ),
    ] {
        let out = f.restored(id).join("data");
        assert_eq!(fs::read_dir(&out).unwrap().count(), files.len());
        for (p, s) in files {
            assert_eq!(fs::read_to_string(out.join(p)).unwrap(), s);
        }
    }
    // A changed physical pack invalidates the previously verified cached record.
    let pack = fs::read_dir(packs).unwrap().next().unwrap().unwrap().path();
    let mut bytes = fs::read(&pack).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(pack, bytes).unwrap();
    assert!(run("evict-plan", &f.state, None).is_err());
    assert!(run("sync", &f.state, None).is_err());
    assert_eq!(fs::read_to_string(f.work.join("data/edit")).unwrap(), "two");
}

#[test]
fn partial_checkout_conflicts_and_unmaterialized_absence() {
    let f = Fixture::new();
    f.put("a", "original");
    f.put("b", "payload");
    let first = f.sync()["revision"].as_str().unwrap().to_string();
    fs::remove_file(f.work.join("data/b")).unwrap();
    let fresh = f.fresh();
    run("bind-base", &fresh, Some(&first)).unwrap();
    let synced = run("sync", &fresh, None).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&synced).unwrap()["revision"],
        first
    );
    f.put("extra", "keep");
    run("hydrate", &fresh, Some(&first)).unwrap();
    assert_eq!(fs::read(f.work.join("data/b")).unwrap(), b"payload");
    assert_eq!(fs::read(f.work.join("data/extra")).unwrap(), b"keep");
    f.put("a", "target");
    f.put("c", "another");
    let second = f.sync()["revision"].as_str().unwrap().to_owned();
    f.put("a", "diverged");
    fs::remove_file(f.work.join("data/c")).unwrap();
    let saved = fs::read(fresh.join("state")).unwrap();
    let preview = preview_hydration(&fresh, &second).unwrap();
    assert_eq!(preview.additions, 1);
    assert_eq!(preview.conflict_paths, ["data/a"]);
    assert_eq!(preview.replacements_or_removals, 0);
    assert_eq!(fs::read(fresh.join("state")).unwrap(), saved);
    assert!(!f.work.join("data/c").exists());
    assert!(run("hydrate", &fresh, Some(&second))
        .unwrap_err()
        .to_string()
        .contains("conflict"));
    assert_eq!(fs::read(f.work.join("data/a")).unwrap(), b"diverged");
    assert!(!f.work.join("data/c").exists());
}

#[test]
fn hydration_keeps_one_payload_handle_across_files_in_the_same_pack() {
    let source = Fixture::with_format(true);
    source.put("one", "one");
    source.put("two", "two");
    let revision = source.sync()["revision"].as_str().unwrap().to_owned();
    fs::rename(
        source.work.join("data"),
        source.temp.path().join("originals"),
    )
    .unwrap();
    let fresh = source.fresh();

    let (tx, rx) = std::sync::mpsc::channel();
    progress::observe(
        || run("hydrate", &fresh, Some(&revision)),
        |sample| tx.send(sample).unwrap(),
    )
    .unwrap();
    let access = rx.try_iter().last().unwrap().pack_accesses;
    assert_eq!(access.metadata_opens, 1);
    assert_eq!(access.payload_opens, 1);
    assert_eq!(fs::read(source.work.join("data/one")).unwrap(), b"one");
    assert_eq!(fs::read(source.work.join("data/two")).unwrap(), b"two");
}

#[test]
fn replay_publication_and_hydration_and_interrupt_plan() {
    let f = Fixture::new();
    f.put("x", "old");
    f.put("y", "other");
    STOP.set(Some("after-publish"));
    assert!(run("sync", &f.state, None).is_err());
    assert!(run("abort-sync", &f.state, None).is_err());
    f.put("x", "new user data");
    let report: Value = serde_json::from_str(&run("recover", &f.state, None).unwrap()).unwrap();
    let id = report["revision"].as_str().unwrap();
    assert_eq!(fs::read(f.restored(id).join("data/x")).unwrap(), b"old");
    assert!(read_checked::<State>(&f.state.join("state")).unwrap().dirty);
    // Keep originals outside the workspace while exercising an empty checkout.
    fs::rename(f.work.join("data"), f.temp.path().join("originals")).unwrap();
    let fresh = f.fresh();
    STOP.set(Some("after-install"));
    assert!(run("hydrate", &fresh, Some(id)).is_err());
    run("recover", &fresh, None).unwrap();
    assert_eq!(fs::read(f.work.join("data/x")).unwrap(), b"old");
    assert_eq!(fs::read(f.work.join("data/y")).unwrap(), b"other");
    STOP.set(Some("evict-plan"));
    assert!(run("evict-plan", &fresh, None).is_err());
    assert_eq!(fs::read(f.work.join("data/y")).unwrap(), b"other");
    assert!(run("evict-plan", &fresh, None).unwrap().contains("data/x"));
    assert_eq!(
        fs::read(f.temp.path().join("originals/x")).unwrap(),
        b"new user data"
    );
}

#[test]
fn abort_unprepared_sync_offline_preserves_source_and_history() {
    let f = Fixture::with_format(true);
    f.put("x", "original");
    let revision = f.sync()["revision"].as_str().unwrap().to_owned();
    f.put("x", "new local data");
    fault::inject("pack-table-staged", 28);
    assert!(run("sync", &f.state, None).is_err());
    let offline = f.temp.path().join("offline");
    fs::rename(&f.vault.root, &offline).unwrap();
    let pending = inspect(&f.state).unwrap();
    assert!(pending.recovery_required);
    assert!(pending.can_abandon_sync);
    assert_eq!(run("abort-sync", &f.state, None).unwrap(), "aborted");
    let cleared = inspect(&f.state).unwrap();
    assert!(!cleared.recovery_required);
    assert!(!cleared.can_abandon_sync);
    assert_eq!(fs::read(f.work.join("data/x")).unwrap(), b"new local data");
    fs::rename(offline, &f.vault.root).unwrap();
    assert_eq!(run("recover", &f.state, None).unwrap(), "idle");
    assert_eq!(
        fs::read(f.restored(&revision).join("data/x")).unwrap(),
        b"original"
    );
    assert_ne!(f.sync()["revision"], revision);
}

#[test]
fn hierarchy_preserves_excluded_and_protected_paths() {
    let f = Fixture::new();
    let rule = |p: &str, m: &str| json!({"path":format!("data/{p}"),"mode":m});
    let policy = json!({"global":[rule("local","local-only"),rule("over","local-only")],
        "vaults":{f.vault.root.to_str().unwrap():{"rules":[rule("junk","disposable"),rule("over","managed")],
            "workspaces":{"w":{"rules":[rule("backup","backup-only"),rule("over","local-only")],
                "projects":{"p":[rule("guard","protected"),rule("over","managed")]}}}}}});
    fs::write(&f.policy, policy.to_string()).unwrap();
    for p in ["local", "over", "guard", "junk", "backup"] {
        f.put(p, p);
    }
    let id = f.sync()["revision"].as_str().unwrap().to_string();
    let restored = f.restored(&id).join("data");
    for p in ["over", "backup", "guard"] {
        assert_eq!(fs::read(restored.join(p)).unwrap(), p.as_bytes());
    }
    for p in ["local", "junk"] {
        assert!(!restored.join(p).exists());
    }
    let plan: Value = serde_json::from_str(&run("evict-plan", &f.state, None).unwrap()).unwrap();
    assert_eq!(plan["eligible_after_qualification"], json!(["data/over"]));
    for p in ["local", "junk", "guard", "backup"] {
        f.put(p, "preserve");
    }
    run("hydrate", &f.state, Some(&id)).unwrap();
    for p in ["local", "junk", "guard", "backup"] {
        assert_eq!(fs::read(f.work.join("data").join(p)).unwrap(), b"preserve");
    }
}

#[test]
fn refuses_symlinks_and_cross_project_restore() {
    let f = Fixture::new();
    f.put("x", "safe");
    let outside = f.temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    #[cfg(target_os = "linux")]
    std::os::unix::fs::symlink(&outside, f.work.join("data/link")).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(f.work.join("data").join("link"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
    }
    assert!(run("sync", &f.state, None).is_err());
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    #[cfg(target_os = "linux")]
    fs::remove_file(f.work.join("data/link")).unwrap();
    #[cfg(windows)]
    fs::remove_dir(f.work.join("data/link")).unwrap();
    run("recover", &f.state, None).unwrap();
    f.vault
        .add_project("other", "w", None, &["other".into()])
        .unwrap();
    fs::write(f.work.join("other"), "foreign").unwrap();
    let id = f
        .vault
        .archive(&f.work, "other", &["other".into()])
        .unwrap();
    assert!(run("hydrate", &f.state, Some(&id)).is_err());
}

#[test]
fn missing_pack_blocks_commit_and_retry_keeps_old_revision() {
    let f = Fixture::new();
    f.put("x", "old");
    let id = f.sync()["revision"].as_str().unwrap().to_string();
    let client = Copy::open(&f.state).unwrap();
    let packs = f.vault.packs(Some(client.profile)).unwrap();
    drop(client);
    let pack = fs::read_dir(packs).unwrap().next().unwrap().unwrap().path();
    let offline = f.temp.path().join("offline-pack");
    fs::rename(&pack, &offline).unwrap();
    f.put("x", "new");
    let error = run("sync", &f.state, None).unwrap_err();
    #[cfg(target_os = "linux")]
    assert!(error.to_string().contains("invalid physical reference"));
    #[cfg(windows)]
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        fs::read_dir(f.vault.root.join("manifests"))
            .unwrap()
            .count(),
        1
    );
    fs::rename(offline, pack).unwrap();
    let result: Value = serde_json::from_str(&run("recover", &f.state, None).unwrap()).unwrap();
    assert_eq!(fs::read(f.restored(&id).join("data/x")).unwrap(), b"old");
    assert_eq!(
        fs::read(
            f.restored(result["revision"].as_str().unwrap())
                .join("data/x")
        )
        .unwrap(),
        b"new"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn scan_refuses_mount_crossing() {
    // Read-only boundary probe; the kernel rejects traversal before reading data.
    let root = File::open("/").unwrap();
    let binding = Binding {
        root: PathBuf::from("/"),
        vault: PathBuf::from("/"),
        project: "p".into(),
        paths: vec![],
        policy: None,
    };
    let policy = Policy::load(&binding, "w").unwrap();
    let err = tree::scan(&root, &["proc/version".into()], &policy, |_, _| {
        panic!("crossed mount")
    })
    .unwrap_err();
    assert_eq!(
        err.raw_os_error(),
        Some(rustix::io::Errno::XDEV.raw_os_error())
    );
}

#[cfg(windows)]
#[test]
fn ntfs_hydration_rejects_case_alias_before_writing_other_files() {
    let f = Fixture::new();
    f.put("a", "missing");
    f.put("file", "archived");
    let saved = f.sync();
    let revision = saved["revision"].as_str().unwrap();
    fs::rename(f.work.join("data"), f.temp.path().join("originals")).unwrap();
    fs::create_dir(f.work.join("data")).unwrap();
    f.put("FILE", "local");
    fs::write(
        &f.policy,
        r#"{"global":[{"path":"data/FILE","mode":"local-only"}]}"#,
    )
    .unwrap();
    let fresh = f.fresh();
    let error = run("hydrate", &fresh, Some(revision)).unwrap_err();
    assert!(error.to_string().contains("case collision"));
    assert_eq!(fs::read(f.work.join("data/FILE")).unwrap(), b"local");
    assert!(!f.work.join("data/a").exists());
    assert_eq!(run("recover", &fresh, None).unwrap(), "idle");
}

#[test]
fn indexed_fault_matrix_preserves_old_and_retries() {
    for (point, errno) in [
        ("local-state", 28),
        ("pack-publish", 28),
        ("index-head", 107),
        ("manifest-publish", 28),
    ] {
        let f = Fixture::with_format(true);
        f.put("x", "old");
        let old = f.sync()["revision"].as_str().unwrap().to_owned();
        f.put("x", "new");
        crate::fault::inject(point, errno);
        let err = run("sync", &f.state, None).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(errno), "{point}");
        assert_eq!(fs::read(f.restored(&old).join("data/x")).unwrap(), b"old");
        run("recover", &f.state, None).unwrap();
        let new = f.sync()["revision"].as_str().unwrap().to_owned();
        assert_eq!(fs::read(f.restored(&new).join("data/x")).unwrap(), b"new");
    }
    let f = Fixture::with_format(true);
    f.put("x", "safe");
    let old = f.sync()["revision"].as_str().unwrap().to_owned();
    fs::rename(f.work.join("data"), f.temp.path().join("original")).unwrap();
    let fresh = f.fresh();
    crate::fault::inject("hydration-flush", 28);
    assert!(run("hydrate", &fresh, Some(&old)).is_err());
    assert!(!f.work.join("data/x").exists());
    run("recover", &fresh, None).unwrap();
    assert_eq!(fs::read(f.work.join("data/x")).unwrap(), b"safe");
}

#[test]
#[cfg(target_os = "linux")]
fn previous_v2_empty_manifests_remain_readable() {
    let f = Fixture::new();
    fs::remove_dir(f.work.join("data")).unwrap();
    assert!(run("sync", &f.state, None).is_err());
    let profile = Profile::from_level(1).unwrap();
    let legacy = Manifest {
        version: 2,
        project: "p".into(),
        domain: Some(profile.hash().to_hex().to_string()),
        entries: Inventory::new(),
    };
    let raw = serde_json::to_vec(&legacy).unwrap();
    let id = blake3::hash(&raw).to_hex().to_string();
    fs::write(f.vault.manifest_path(&id).unwrap(), &raw).unwrap();
    f.vault.verify(&id).unwrap();
    run("recover", &f.state, None).unwrap();
    assert_eq!(fs::read(f.vault.manifest_path(&id).unwrap()).unwrap(), raw);
    let indexed = Fixture::with_format(true);
    fs::remove_dir(indexed.work.join("data")).unwrap();
    indexed
        .vault
        .verify(indexed.sync()["revision"].as_str().unwrap())
        .unwrap();
}

#[test]
fn process_kill_before_index_head_recovers() {
    const VAR: &str = "UV_TEST_KILL_CLIENT_STATE";
    if let Some(state) = std::env::var_os(VAR) {
        crate::fault::inject("index-head", -1);
        run("sync", Path::new(&state), None).unwrap();
        panic!("child missed index publication barrier");
    }
    let f = Fixture::with_format(true);
    f.put("x", "old");
    let old = f.sync()["revision"].as_str().unwrap().to_owned();
    f.put("x", "new");
    let barrier = f.temp.path().join("barrier");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "working::tests::process_kill_before_index_head_recovers",
        ])
        .env(VAR, &f.state)
        .env("UV_TEST_KILL_BARRIER", &barrier)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !barrier.exists() && std::time::Instant::now() < deadline {
        assert!(child.try_wait().unwrap().is_none(), "child exited early");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(barrier.exists());
    assert_eq!(fs::read(f.restored(&old).join("data/x")).unwrap(), b"old");
    let result: Value = serde_json::from_str(&run("recover", &f.state, None).unwrap()).unwrap();
    assert_eq!(
        fs::read(
            f.restored(result["revision"].as_str().unwrap())
                .join("data/x")
        )
        .unwrap(),
        b"new"
    );
}

#[cfg(windows)]
#[test]
fn ntfs_hydration_recovers_after_process_kill() {
    const STATE: &str = "UV_TEST_NTFS_HYDRATE_STATE";
    const REV: &str = "UV_TEST_NTFS_HYDRATE_REV";
    if let Some(state) = std::env::var_os(STATE) {
        fault::inject("hydration-installed", -1);
        run(
            "hydrate",
            Path::new(&state),
            Some(&std::env::var(REV).unwrap()),
        )
        .unwrap();
        panic!("child missed hydration barrier");
    }

    let f = Fixture::new();
    f.put("a", "first");
    f.put("b", "second");
    let saved = f.sync();
    let revision = saved["revision"].as_str().unwrap();
    fs::rename(f.work.join("data"), f.temp.path().join("originals")).unwrap();
    let fresh = f.fresh();
    let barrier = f.temp.path().join("barrier");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "working::tests::ntfs_hydration_recovers_after_process_kill",
        ])
        .env(STATE, &fresh)
        .env(REV, revision)
        .env("UV_TEST_KILL_BARRIER", &barrier)
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !barrier.exists() && std::time::Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            panic!("hydration child exited before the barrier");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let killed = child.kill();
    child.wait().unwrap();
    killed.unwrap();
    assert!(barrier.exists());
    assert_eq!(fs::read(f.work.join("data/a")).unwrap(), b"first");
    assert!(!f.work.join("data/b").exists());
    assert_eq!(
        serde_json::from_str::<Value>(&run("status", &fresh, None).unwrap()).unwrap()
            ["recovery_required"],
        true
    );
    assert_eq!(run("recover", &fresh, None).unwrap(), revision);
    assert_eq!(fs::read(f.work.join("data/b")).unwrap(), b"second");
    assert_eq!(run("recover", &fresh, None).unwrap(), "idle");
}

#[cfg(windows)]
#[test]
fn quarantine_keeps_original_and_sync_hydration_keep_history() {
    let f = Fixture::new();
    f.put("file", "safe content");
    let id = f.sync()["revision"].as_str().unwrap().to_owned();
    let quarantine = eviction_windows::quarantine_fixture(&f.state, "data/file").unwrap();
    assert!(!f.work.join("data/file").exists());
    assert_eq!(fs::read(&quarantine).unwrap(), b"safe content");
    assert_eq!(f.sync()["revision"], id);
    run("hydrate", &f.state, Some(&id)).unwrap();
    assert_eq!(fs::read(f.work.join("data/file")).unwrap(), b"safe content");
    assert_eq!(fs::read(quarantine).unwrap(), b"safe content");
}

#[cfg(windows)]
#[test]
fn quarantine_rejects_modified_busy_and_unsupported_objects() {
    let f = Fixture::new();
    f.put("file", "original");
    f.sync();
    let path = f.work.join("data/file");
    let evict = || eviction_windows::quarantine_fixture(&f.state, "data/file");

    let writer = OpenOptions::new().write(true).open(&path).unwrap();
    assert!(evict().is_err());
    drop(writer);
    f.put("file", "changed!");
    assert!(evict().is_err());
    f.put("file", "original");

    let hard_link = f.work.join("data/linked");
    fs::hard_link(&path, &hard_link).unwrap();
    assert!(evict().is_err());
    fs::remove_file(hard_link).unwrap();
    let ads = f.work.join("data/file:retained");
    fs::write(&ads, b"extra").unwrap();
    assert!(evict().is_err());
    assert_eq!(fs::read(&ads).unwrap(), b"extra");
    fs::remove_file(ads).unwrap();

    fs::write(
        &f.policy,
        br#"{"global":[{"path":"data/file","mode":"protected"}]}"#,
    )
    .unwrap();
    assert!(evict().is_err());
    fs::write(&f.policy, b"{}").unwrap();
    let packs = f
        .vault
        .packs(Some(Profile::from_level(1).unwrap()))
        .unwrap();
    let pack = fs::read_dir(packs).unwrap().next().unwrap().unwrap().path();
    fs::rename(&pack, f.temp.path().join("offline-pack")).unwrap();
    assert!(evict().is_err());
    assert_eq!(fs::read(path).unwrap(), b"original");
    assert!(!inspect(&f.state).unwrap().recovery_required);
}

#[cfg(windows)]
#[test]
fn quarantine_process_interruption_rolls_back_offline_and_never_clobbers() {
    const ROOT: &str = "UV_TEST_EVICTION_STATE";
    if let Some(state) = std::env::var_os(ROOT) {
        fault::inject("evict-after-rename", -1);
        eviction_windows::quarantine_fixture(Path::new(&state), "data/file").unwrap();
        panic!("eviction missed crash barrier");
    }
    let f = Fixture::new();
    f.put("file", "original");
    f.sync();
    fault::inject("evict-before-rename", 5);
    assert!(eviction_windows::quarantine_fixture(&f.state, "data/file").is_err());
    eviction_windows::rollback_fixture(&f.state).unwrap();
    assert_eq!(fs::read(f.work.join("data/file")).unwrap(), b"original");

    let barrier = f.temp.path().join("eviction-barrier");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "working::tests::quarantine_process_interruption_rolls_back_offline_and_never_clobbers",
        ])
        .env(ROOT, &f.state)
        .env("UV_TEST_KILL_BARRIER", &barrier)
        .spawn()
        .unwrap();
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !barrier.exists() && std::time::Instant::now() < limit {
        if child.try_wait().unwrap().is_some() {
            panic!("eviction process exited before rename");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let blocked = (|| -> io::Result<(bool, bool, bool)> {
        let saved: State = read_checked(&f.state.join("state"))?;
        let Some(Operation::Evict(intent)) = saved.journal else {
            return Err(invalid("eviction intent missing"));
        };
        let object = f.state.join("eviction-quarantine").join(intent.token);
        Ok((
            OpenOptions::new().write(true).open(&object).is_err(),
            fs::rename(object, f.temp.path().join("competing-file")).is_err(),
            fs::rename(f.work.join("data"), f.temp.path().join("competing-parent")).is_err(),
        ))
    })();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(barrier.exists());
    assert_eq!(blocked.unwrap(), (true, true, true));
    assert!(!f.work.join("data/file").exists());
    assert!(inspect(&f.state).unwrap().recovery_required);
    fs::rename(&f.vault.root, f.temp.path().join("offline")).unwrap();
    f.put("file", "independent new data");
    assert!(eviction_windows::rollback_fixture(&f.state).is_err());
    assert_eq!(
        fs::read(f.work.join("data/file")).unwrap(),
        b"independent new data"
    );
    fs::rename(f.work.join("data/file"), f.temp.path().join("new-data")).unwrap();
    fault::inject("evict-after-rollback", 5);
    assert!(eviction_windows::rollback_fixture(&f.state).is_err());
    eviction_windows::rollback_fixture(&f.state).unwrap();
    assert_eq!(fs::read(f.work.join("data/file")).unwrap(), b"original");
    assert!(!inspect(&f.state).unwrap().recovery_required);
}

#[cfg(windows)]
#[test]
fn quarantine_purge_refuses_offline_repo_and_replays_confirmed_removal() {
    let f = Fixture::new();
    f.put("file", "original");
    let id = f.sync()["revision"].as_str().unwrap().to_owned();
    let quarantine = eviction_windows::quarantine_fixture(&f.state, "data/file").unwrap();
    let token = quarantine.file_name().unwrap().to_str().unwrap();
    let offline = f.temp.path().join("offline");
    fs::rename(&f.vault.root, &offline).unwrap();
    assert!(eviction_windows::purge_fixture(&f.state, token).is_err());
    assert_eq!(fs::read(&quarantine).unwrap(), b"original");
    fs::rename(offline, &f.vault.root).unwrap();

    fault::inject("evict-before-disposition", 5);
    assert!(eviction_windows::purge_fixture(&f.state, token).is_err());
    assert_eq!(fs::read(&quarantine).unwrap(), b"original");
    let foreign = f.temp.path().join("moved-quarantine");
    fs::rename(&quarantine, &foreign).unwrap();
    let error = eviction_windows::purge_fixture(&f.state, token).unwrap_err();
    assert!(error.to_string().contains("identity is still"), "{error:?}");
    assert_eq!(fs::read(&foreign).unwrap(), b"original");
    assert!(inspect(&f.state).unwrap().recovery_required);
    fs::rename(foreign, &quarantine).unwrap();
    fault::inject("evict-after-disposition", 5);
    assert!(eviction_windows::purge_fixture(&f.state, token).is_err());
    assert!(!quarantine.exists());
    assert!(inspect(&f.state).unwrap().recovery_required);
    eviction_windows::purge_fixture(&f.state, token).unwrap();
    eviction_windows::purge_fixture(&f.state, token).unwrap();
    assert!(!inspect(&f.state).unwrap().recovery_required);
    assert!(!f.work.join("data/file").exists());
    run("hydrate", &f.state, Some(&id)).unwrap();
    assert_eq!(fs::read(f.work.join("data/file")).unwrap(), b"original");
}

#[cfg(windows)]
#[test]
fn quarantine_recovery_rejects_replaced_file_even_with_identical_content() {
    let f = Fixture::new();
    f.put("file", "identical");
    f.sync();
    fault::inject("evict-before-rename", 5);
    assert!(eviction_windows::quarantine_fixture(&f.state, "data/file").is_err());
    let original = f.temp.path().join("original");
    fs::rename(f.work.join("data/file"), &original).unwrap();
    f.put("file", "identical");
    assert!(eviction_windows::rollback_fixture(&f.state).is_err());
    assert!(inspect(&f.state).unwrap().recovery_required);
    assert_eq!(fs::read(original).unwrap(), b"identical");
    assert_eq!(fs::read(f.work.join("data/file")).unwrap(), b"identical");
}

#[cfg(windows)]
#[test]
fn quarantine_rechecks_metadata_and_keeps_a_concurrent_destination() {
    const CASE: &str = "UV_TEST_EVICTION_RACE";
    if let Some(case) = std::env::var_os(CASE) {
        let state = std::env::var_os("UV_TEST_EVICTION_STATE").unwrap();
        fault::inject("evict-before-rename", -2);
        let error =
            eviction_windows::quarantine_fixture(Path::new(&state), "data/file").unwrap_err();
        if case == "attributes" {
            assert!(
                error.to_string().contains("unsupported NTFS attributes"),
                "{error}"
            );
        } else {
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error}");
        }
        return;
    }
    struct Peer(std::process::Child);
    impl Drop for Peer {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None)) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    for case in ["attributes", "collision"] {
        let f = Fixture::new();
        f.put("file", "original");
        let revision = f.sync()["revision"].as_str().unwrap().to_owned();
        let source = f.work.join("data/file");
        let barrier = f.temp.path().join("barrier");
        let resume = f.temp.path().join("resume");
        let mut peer = Peer(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "working::tests::quarantine_rechecks_metadata_and_keeps_a_concurrent_destination"])
            .env(CASE, case)
            .env("UV_TEST_EVICTION_STATE", &f.state)
            .env("UV_TEST_KILL_BARRIER", &barrier)
            .env("UV_TEST_RESUME_BARRIER", &resume)
            .spawn().unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !barrier.exists() {
            assert!(peer.0.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let saved: State = read_checked(&f.state.join("state")).unwrap();
        let Some(Operation::Evict(intent)) = saved.journal else {
            panic!("missing eviction intent")
        };
        let destination = f.state.join("eviction-quarantine").join(intent.token);
        let original_permissions = fs::metadata(&source).unwrap().permissions();
        if case == "attributes" {
            let mut permissions = original_permissions.clone();
            permissions.set_readonly(true);
            fs::set_permissions(&source, permissions).unwrap();
        } else {
            fs::write(&destination, b"concurrent data").unwrap();
        }
        fs::write(&resume, b"continue").unwrap();
        assert!(peer.0.wait().unwrap().success());
        assert_eq!(fs::read(&source).unwrap(), b"original");
        assert!(eviction_windows::rollback_fixture(&f.state).is_err());
        if case == "attributes" {
            use std::os::windows::fs::MetadataExt;
            assert_ne!(fs::metadata(&source).unwrap().file_attributes() & 1, 0);
            fs::set_permissions(&source, original_permissions).unwrap();
        } else {
            assert_eq!(fs::read(&destination).unwrap(), b"concurrent data");
            fs::rename(&destination, f.temp.path().join("unrelated")).unwrap();
        }
        eviction_windows::rollback_fixture(&f.state).unwrap();
        f.vault.verify(&revision).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn quarantine_blocks_extended_attributes() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Wdk::Storage::FileSystem::NtSetEaFile;
    use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_EA;
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    let f = Fixture::new();
    f.put("file", "original");
    f.sync();
    let path = f.work.join("data/file");
    let file = OpenOptions::new()
        .access_mode(FILE_WRITE_EA)
        .open(&path)
        .unwrap();
    // FILE_FULL_EA_INFORMATION with name "uv", a NUL and value "x".
    let attributes = [0u32, 0x0001_0200, 0x7800_7675];
    let mut status = IO_STATUS_BLOCK::default();
    let result = unsafe {
        NtSetEaFile(
            file.as_raw_handle(),
            &mut status,
            attributes.as_ptr().cast(),
            12,
        )
    };
    assert_eq!(result, 0);
    drop(file);
    let error = eviction_windows::quarantine_fixture(&f.state, "data/file").unwrap_err();
    assert!(error.to_string().contains("extended attributes"), "{error}");
    assert_eq!(fs::read(path).unwrap(), b"original");
    assert!(!inspect(&f.state).unwrap().recovery_required);
}
