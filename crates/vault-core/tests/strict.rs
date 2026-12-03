use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use universal_vault::Vault;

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

fn children(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect()
}

#[test]
fn strict_cli_roundtrips_in_both_write_orders() {
    for reverse in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("vault");
        let work = tmp.path().join("source");
        let output = tmp.path().join("out");
        fs::create_dir(&work).unwrap();
        fs::create_dir(&output).unwrap();
        cli(&[Path::new("init-strict"), &repo]);
        cli(&[
            Path::new("workspace-add"),
            &repo,
            Path::new("w"),
            &work,
            Path::new("1"),
        ]);
        let payload = vec![b'x'; 200_000];
        let mut revisions = Vec::new();
        let mut projects = [("a", "inherit"), ("b", "inherit"), ("c", "9"), ("d", "9")];
        if reverse {
            projects.reverse();
        }
        for (project, level) in projects {
            let path = Path::new(project);
            fs::create_dir(work.join(path)).unwrap();
            fs::write(work.join(path).join("compressed"), &payload).unwrap();
            fs::write(work.join(path).join("raw"), b"x").unwrap();
            cli(&[
                Path::new("project-add"),
                &repo,
                Path::new("w"),
                path,
                Path::new(level),
                path,
            ]);
            let revision = cli(&[Path::new("archive"), &repo, &work, path, path]);
            let manifest: serde_json::Value = serde_json::from_slice(
                &fs::read(repo.join("manifests").join(format!("{revision}.json"))).unwrap(),
            )
            .unwrap();
            let expected_id = match level {
                "inherit" => "f38c1a04ae3a71a9c1766db8078cf2b05393584fc027c4aaded008b6dda92a3a",
                "9" => "c04293538bf24e3374c16d00662146f0986964a9e56ccaec18168e489ca52f6e",
                _ => unreachable!(),
            };
            assert_eq!(manifest["domain"], expected_id);
            revisions.push((revision, project, payload.clone()));
        }
        let domains = children(&repo.join("domains"));
        assert_eq!(domains.len(), 2);
        let mut profile_ids = Vec::new();
        for dir in domains {
            let files = children(&dir);
            assert_eq!(files.len(), 1);
            let pack = fs::read(&files[0]).unwrap();
            assert_eq!(&pack[..8], b"UVPACK02");
            let id = blake3::Hash::from_bytes(pack[8..40].try_into().unwrap())
                .to_hex()
                .to_string();
            assert_eq!(dir.file_name().unwrap().to_str().unwrap(), id);
            profile_ids.push(id);
            let mut offset = 40;
            let mut records = Vec::new();
            while offset < pack.len() {
                let header = &pack[offset..offset + 41];
                records.push((header[..32].to_vec(), header[40]));
                offset += 41 + u32::from_le_bytes(header[36..40].try_into().unwrap()) as usize;
            }
            assert_eq!(offset, pack.len());
            assert_eq!(records.len(), 2);
            assert!(records.contains(&(blake3::hash(&payload).as_bytes().to_vec(), 1)));
            assert!(records.contains(&(blake3::hash(b"x").as_bytes().to_vec(), 0)));
        }
        assert_ne!(profile_ids[0], profile_ids[1]);
        assert_eq!(children(&repo.join("codecs")).len(), 1);
        fs::write(work.join("a/compressed"), b"new").unwrap();
        revisions.push((
            cli(&[
                Path::new("archive"),
                &repo,
                &work,
                Path::new("a"),
                Path::new("a"),
            ]),
            "a",
            b"new".to_vec(),
        ));

        // Historical resolution requires neither a workspace nor project config.
        fs::rename(repo.join("projects"), tmp.path().join("offline-config")).unwrap();
        fs::create_dir(repo.join("projects")).unwrap();
        for (revision, project, expected) in revisions {
            cli(&[Path::new("verify"), &repo, Path::new(&revision)]);
            let dest = PathBuf::from(cli(&[
                Path::new("restore"),
                &repo,
                Path::new(&revision),
                &output,
            ]));
            assert_eq!(
                fs::read(dest.join(project).join("compressed")).unwrap(),
                expected
            );
            assert_eq!(fs::read(dest.join(project).join("raw")).unwrap(), b"x");
        }
    }
}

#[test]
fn ownership_and_backend_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("vault");
    let work = tmp.path().join("workspace");
    fs::create_dir_all(work.join("dir")).unwrap();
    let v = Vault::init_strict(&repo).unwrap();
    v.add_workspace("w", &work, 1).unwrap();
    assert!(v.add_workspace("nested", &work.join("dir"), 9).is_err());
    v.add_project("p", "w", None, &["dir".into()]).unwrap();
    let old = fs::read(repo.join("projects/p")).unwrap();
    assert!(v
        .add_project("q", "w", Some(9), &["DIR/sub".into()])
        .is_err());
    assert!(v
        .add_project("p", "w", Some(9), &["alternate".into()])
        .is_err());
    assert_eq!(fs::read(repo.join("projects/p")).unwrap(), old);
    assert!(v.archive(&work, "p", &["alternate".into()]).is_err());
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(repo.join("writer.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&lock).unwrap();
    let args = [
        Path::new("archive"),
        &repo,
        &work,
        Path::new("p"),
        Path::new("dir"),
    ];
    let child = Command::new(env!("CARGO_BIN_EXE_universal-vault"))
        .args(args)
        .output()
        .unwrap();
    assert!(!child.status.success());
    assert!(children(&repo.join("manifests")).is_empty());
    fs2::FileExt::unlock(&lock).unwrap();
    drop(lock);
    let revision = cli(&args);
    Vault::open(&repo).unwrap().verify(&revision).unwrap();
}

#[test]
fn rejects_foreign_packs_unknown_definition_and_missing_decoder() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("vault");
    let work = tmp.path().join("work");
    let out = tmp.path().join("out");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&out).unwrap();
    let v = Vault::init_strict(&repo).unwrap();
    v.add_workspace("w", &work, 1).unwrap();
    v.add_project("p", "w", None, &["f".into()]).unwrap();
    fs::write(work.join("f"), b"test").unwrap();
    let revision = v.archive(&work, "p", &["f".into()]).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(repo.join(format!("manifests/{revision}.json"))).unwrap())
            .unwrap();
    let id = manifest["domain"].as_str().unwrap();
    let dir = repo.join("domains").join(id);
    let pack = children(&dir).pop().unwrap();
    let mut bytes = fs::read(&pack).unwrap();
    bytes[8] ^= 1;
    fs::write(&pack, &bytes).unwrap();
    assert!(v.verify(&revision).is_err());
    bytes[8] ^= 1;
    fs::write(&pack, bytes).unwrap();
    let profile = repo.join("profiles").join(id);
    let original = fs::read(&profile).unwrap();
    fs::write(&profile, b"unsupported").unwrap();
    assert!(v.restore(&revision, &out).is_err());
    fs::write(&profile, original).unwrap();
    fs::remove_file(repo.join("codecs/zstd-raw-v1")).unwrap();
    assert!(v.restore(&revision, &out).is_err());
    assert!(children(&out).is_empty());
}
