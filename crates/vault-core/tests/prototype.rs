use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use universal_vault::Vault;

struct Fixture {
    _temp: TempDir,
    repository: PathBuf,
    workspace: PathBuf,
    output: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("vault");
        let workspace = temp.path().join("workspace");
        let output = temp.path().join("output");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&output).unwrap();
        Self {
            _temp: temp,
            repository,
            workspace,
            output,
        }
    }

    fn packs(&self) -> Vec<PathBuf> {
        fs::read_dir(self.repository.join("packs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }
}

fn cli(args: &[&Path]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_universal-vault"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn records(path: &Path) -> Vec<(u8, u32)> {
    let mut file = fs::File::open(path).unwrap();
    let mut magic = [0; 8];
    file.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"UVPACK01");
    let mut result = Vec::new();
    while file.stream_position().unwrap() < file.metadata().unwrap().len() {
        let mut header = [0; 41];
        file.read_exact(&mut header).unwrap();
        let stored = u32::from_le_bytes(header[36..40].try_into().unwrap());
        result.push((header[40], stored));
        file.seek(SeekFrom::Current(i64::from(stored))).unwrap();
    }
    result
}

#[test]
fn cli_round_trip_revisions_and_global_deduplication() {
    let f = Fixture::new();
    let data = f.workspace.join("data");
    fs::create_dir_all(data.join("empty")).unwrap();
    fs::write(data.join("empty-file"), []).unwrap();
    let mut large = vec![b'x'; 8 * 1024 * 1024];
    large.extend_from_slice(b"abc");
    fs::write(data.join("large"), &large).unwrap();
    fs::write(f.workspace.join("settings.txt"), b"abc").unwrap();
    fs::write(f.workspace.join("untracked"), b"local only").unwrap();
    cli(&[Path::new("init"), &f.repository]);

    let paths = [
        Path::new("archive"),
        &f.repository,
        &f.workspace,
        Path::new("example"),
        Path::new("data"),
        Path::new("settings.txt"),
    ];
    let first = cli(&paths);
    let initial_packs = f.packs();
    assert_eq!(initial_packs.len(), 1);
    let initial_records = records(&initial_packs[0]);
    assert_eq!(initial_records.len(), 2);
    assert!(initial_records.contains(&(0, 3)));
    assert!(initial_records
        .iter()
        .any(|(codec, size)| *codec == 1 && *size < 1024));
    assert_eq!(cli(&paths), first);

    let vault = Vault::open(&f.repository).unwrap();
    let other = vault
        .archive(&f.workspace, "other-project", &["settings.txt".into()])
        .unwrap();
    assert_ne!(other, first);
    assert_eq!(f.packs(), initial_packs);

    fs::write(f.workspace.join("settings.txt"), b"new settings").unwrap();
    let second = cli(&paths);
    assert_ne!(second, first);
    let new_packs: Vec<_> = f
        .packs()
        .into_iter()
        .filter(|path| !initial_packs.contains(path))
        .collect();
    assert_eq!(new_packs.len(), 1);
    assert_eq!(records(&new_packs[0]), vec![(0, 12)]);

    fs::write(f.output.join("untracked"), b"existing output").unwrap();
    for (revision, settings) in [(first, &b"abc"[..]), (second, &b"new settings"[..])] {
        cli(&[Path::new("verify"), &f.repository, Path::new(&revision)]);
        let restored = PathBuf::from(cli(&[
            Path::new("restore"),
            &f.repository,
            Path::new(&revision),
            &f.output,
        ]));
        assert_eq!(fs::read(restored.join("data/large")).unwrap(), large);
        assert!(restored.join("data/empty").is_dir());
        assert_eq!(fs::read(restored.join("data/empty-file")).unwrap(), b"");
        assert_eq!(fs::read(restored.join("settings.txt")).unwrap(), settings);
        assert!(!restored.join("untracked").exists());
    }
    assert_eq!(
        fs::read(f.workspace.join("untracked")).unwrap(),
        b"local only"
    );
    assert_eq!(
        fs::read(f.output.join("untracked")).unwrap(),
        b"existing output"
    );
}

#[test]
fn corrupt_chunk_rejects_verify_restore_and_reuse() {
    let f = Fixture::new();
    let vault = Vault::init(&f.repository).unwrap();
    fs::write(f.workspace.join("file"), b"abc").unwrap();
    let paths = ["file".into()];
    let revision = vault.archive(&f.workspace, "example", &paths).unwrap();
    let mut pack = fs::OpenOptions::new()
        .write(true)
        .open(&f.packs()[0])
        .unwrap();
    pack.seek(SeekFrom::End(-1)).unwrap();
    pack.write_all(b"z").unwrap();
    assert!(vault.verify(&revision).is_err());
    assert!(vault.restore(&revision, &f.output).is_err());
    assert!(vault.archive(&f.workspace, "another", &paths).is_err());
    assert_eq!(fs::read_dir(&f.output).unwrap().count(), 0);
    assert_eq!(fs::read(f.workspace.join("file")).unwrap(), b"abc");
}

#[test]
fn failed_manifest_publication_preserves_previous_revision() {
    let f = Fixture::new();
    let vault = Vault::init(&f.repository).unwrap();
    fs::write(f.workspace.join("file"), b"old").unwrap();
    let paths = ["file".into()];
    let old = vault.archive(&f.workspace, "example", &paths).unwrap();
    let manifests = f.repository.join("manifests");
    let backup = f.repository.join("test-old-manifests");
    fs::rename(&manifests, &backup).unwrap();
    fs::write(&manifests, b"publication blocked").unwrap();

    fs::write(f.workspace.join("file"), b"new").unwrap();
    assert!(vault.archive(&f.workspace, "example", &paths).is_err());
    fs::remove_file(&manifests).unwrap();
    fs::rename(&backup, &manifests).unwrap();
    let reopened = Vault::open(&f.repository).unwrap();
    assert_eq!(fs::read_dir(&manifests).unwrap().count(), 1);
    let restored = reopened.restore(&old, &f.output).unwrap();
    assert_eq!(fs::read(restored.join("file")).unwrap(), b"old");
    assert_eq!(fs::read(f.workspace.join("file")).unwrap(), b"new");
    let new = reopened.archive(&f.workspace, "example", &paths).unwrap();
    assert_ne!(old, new);
    reopened.verify(&new).unwrap();
}

#[test]
fn refuses_existing_vaults_overlaps_unsafe_paths_and_concurrent_writer() {
    let f = Fixture::new();
    fs::create_dir(f.workspace.join("legacy")).unwrap();
    fs::write(f.workspace.join("legacy/vaultsync.db"), b"legacy").unwrap();
    assert_eq!(
        Vault::init(&f.workspace.join("legacy"))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        fs::read(f.workspace.join("legacy/vaultsync.db")).unwrap(),
        b"legacy"
    );
    let vault = Vault::init(&f.repository).unwrap();
    for paths in [
        vec!["../file".into()],
        vec!["/file".into()],
        vec!["C:/file".into()],
        vec!["NUL.txt".into()],
        vec!["folder".into(), "folder/file".into()],
        vec!["folder".into(), "FOLDER".into()],
    ] {
        assert!(
            vault.archive(&f.workspace, "example", &paths).is_err(),
            "{paths:?}"
        );
    }
    fs::write(f.workspace.join("file"), b"abc").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.repository.join("writer.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&lock).unwrap();
    assert!(vault
        .archive(&f.workspace, "example", &["file".into()])
        .is_err());
    assert!(f.packs().is_empty());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_escape_and_case_colliding_directory_entries() {
    let f = Fixture::new();
    let vault = Vault::init(&f.repository).unwrap();
    fs::write(f.output.join("outside"), b"outside").unwrap();
    std::os::unix::fs::symlink(&f.output, f.workspace.join("link")).unwrap();
    assert!(vault
        .archive(&f.workspace, "example", &["link/outside".into()])
        .is_err());
    fs::create_dir(f.workspace.join("folder")).unwrap();
    fs::write(f.workspace.join("folder/Foo"), b"first").unwrap();
    fs::write(f.workspace.join("folder/foo"), b"second").unwrap();
    // Case-insensitive Unix volumes may collapse these names.
    if fs::read_dir(f.workspace.join("folder")).unwrap().count() == 2 {
        assert!(vault
            .archive(&f.workspace, "example", &["folder".into()])
            .is_err());
        assert!(f.packs().is_empty());
    }
}

#[test]
fn golden_pack_and_manifest_recover_after_pack_only_publication() {
    const ABC_ID: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
    const RAW_RECORD: &[u8] = b"\x03\x00\x00\x00\x03\x00\x00\x00\x00abc";
    const MANIFEST: &str = concat!(
        r#"{"version":1,"project":"example","entries":{"file":{"kind":"file","size":3,"chunks":["#,
        "\"6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85\"",
        "]}}}"
    );

    let f = Fixture::new();
    Vault::init(&f.repository).unwrap();
    // Simulate process loss after a complete pack was published and before
    // its manifest was written. Also leave an incomplete staging artifact.
    let mut pack = b"UVPACK01".to_vec();
    pack.extend_from_slice(blake3::Hash::from_hex(ABC_ID).unwrap().as_bytes());
    pack.extend_from_slice(RAW_RECORD);
    let golden = f.repository.join("packs/golden.bin");
    fs::write(&golden, &pack).unwrap();
    fs::write(f.repository.join("staging/interrupted"), b"UVP").unwrap();

    let vault = Vault::open(&f.repository).unwrap();
    fs::write(f.workspace.join("file"), b"abc").unwrap();
    let revision = vault
        .archive(&f.workspace, "example", &["file".into()])
        .unwrap();
    assert_eq!(f.packs(), [golden]);
    let manifest = f
        .repository
        .join("manifests")
        .join(format!("{revision}.json"));
    assert_eq!(fs::read_to_string(manifest).unwrap(), MANIFEST);
    assert_eq!(
        revision,
        blake3::hash(MANIFEST.as_bytes()).to_hex().as_str()
    );
    vault.verify(&revision).unwrap();
    assert_eq!(
        fs::read(vault.restore(&revision, &f.output).unwrap().join("file")).unwrap(),
        b"abc"
    );
}

#[test]
fn rejects_content_addressed_manifest_with_unsafe_path() {
    let f = Fixture::new();
    let vault = Vault::init(&f.repository).unwrap();
    let bytes = br#"{"version":1,"project":"example","entries":{"../outside":{"kind":"file","size":0,"chunks":[]}}}"#;
    let revision = blake3::hash(bytes).to_hex().to_string();
    fs::write(
        f.repository
            .join("manifests")
            .join(format!("{revision}.json")),
        bytes,
    )
    .unwrap();
    assert!(vault.verify(&revision).is_err());
    assert!(vault.restore(&revision, &f.output).is_err());
    assert_eq!(fs::read_dir(&f.output).unwrap().count(), 0);
}
