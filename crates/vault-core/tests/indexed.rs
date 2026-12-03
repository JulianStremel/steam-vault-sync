use serde_json::Value;
use std::{fs, path::Path};
use universal_vault::Vault;

fn report(v: &Vault, cache: &Path, scrub: bool) -> Value {
    serde_json::from_str(&v.index_report(1, Some(cache), scrub).unwrap()).unwrap()
}

#[test]
fn checkpoint_refresh_scrub_and_stale_generation() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let work = tmp.path().join("work");
    let cache = tmp.path().join("cache");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&cache).unwrap();
    let v = Vault::init_indexed(&repo).unwrap();
    v.add_workspace("w", &work, 1).unwrap();
    v.add_project("p", "w", None, &["file".into()]).unwrap();
    let head = repo.join("indexes/HEAD");
    let mut revisions = Vec::new();
    for n in 0..15 {
        fs::write(work.join("file"), format!("revision {n}")).unwrap();
        revisions.push(v.archive(&work, "p", &["file".into()]).unwrap());
    }
    let old = fs::read(&head).unwrap();
    let cold = report(&v, &cache, false);
    let warm = report(&v, &cache, false);
    assert_eq!(cold["payload_bytes_read"], 0);
    assert_eq!(warm["payload_bytes_read"], 0);
    assert_eq!(warm["pack_opens"], 15);
    assert_eq!(warm["index_bytes_read"], old.len());
    assert!(cold["index_bytes_read"].as_u64() > warm["index_bytes_read"].as_u64());
    for n in 15..17 {
        fs::write(work.join("file"), format!("revision {n}")).unwrap();
        revisions.push(v.archive(&work, "p", &["file".into()]).unwrap());
    }
    let latest = fs::read(&head).unwrap();
    let fields: Value = serde_json::from_slice(&latest[32..]).unwrap();
    let domain = fields["domains"]
        .as_object()
        .unwrap()
        .values()
        .find(|d| d["generation"] == 17)
        .unwrap();
    assert_eq!(domain["deltas"].as_array().unwrap().len(), 1);
    let delta = report(&v, &cache, false);
    assert_eq!(delta["domain_generation"], 17);
    assert_eq!(delta["payload_bytes_read"], 0);
    assert!(delta["index_bytes_read"].as_u64() < cold["index_bytes_read"].as_u64());
    let full = report(&v, &cache, true);
    assert!(full["payload_bytes_read"].as_u64().unwrap() > 0);
    fs::write(&head, &old).unwrap();
    assert!(v.index_report(1, Some(&cache), false).is_err());
    fs::write(&head, latest).unwrap();
    let outputs = tmp.path().join("out");
    fs::create_dir(&outputs).unwrap();
    for (n, id) in revisions.iter().enumerate() {
        let dest = v.restore(id, &outputs).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("file")).unwrap(),
            format!("revision {n}")
        );
    }
}

#[test]
fn missing_relocated_damaged_and_unsupported_objects() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let work = tmp.path().join("work");
    fs::create_dir(&work).unwrap();
    let v = Vault::init_indexed(&repo).unwrap();
    v.add_workspace("w", &work, 1).unwrap();
    v.add_project("p", "w", None, &["x".into()]).unwrap();
    fs::write(work.join("x"), b"abc").unwrap();
    let rev = v.archive(&work, "p", &["x".into()]).unwrap();
    let head = fs::read(repo.join("indexes/HEAD")).unwrap();
    let fields: Value = serde_json::from_slice(&head[32..]).unwrap();
    let (domain, data) = fields["domains"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, d)| d["generation"] == 1)
        .unwrap();
    let table = repo
        .join("indexes")
        .join(data["deltas"][0].as_str().unwrap());
    let original = fs::read(&table).unwrap();
    let cache = tmp.path().join("cache");
    fs::create_dir(&cache).unwrap();
    report(&v, &cache, false);
    fs::remove_file(&table).unwrap();
    assert!(v.index_report(1, Some(&cache), false).is_err());
    fs::write(&table, vec![0; original.len()]).unwrap();
    assert!(v.index_report(1, Some(&cache), true).is_err());
    fs::write(&table, b"invalid index").unwrap();
    assert!(v.verify(&rev).is_err());
    fs::write(&table, &original).unwrap();
    let record: Value = serde_json::from_slice(&original).unwrap();
    let pack = repo
        .join("domains")
        .join(domain)
        .join(format!("{}.bin", record["pack"].as_str().unwrap()));
    let other = pack.with_extension("relocated");
    fs::rename(&pack, &other).unwrap();
    assert!(v.index_report(1, None, false).is_err());
    fs::rename(other, &pack).unwrap();
    let mut bytes = fs::read(&pack).unwrap();
    bytes[81] ^= 1;
    fs::write(&pack, bytes).unwrap();
    assert!(v.index_report(1, None, false).is_ok()); // metadata-only open cannot diagnose bit rot
    assert!(v.index_report(1, None, true).is_err());
    assert!(v.verify(&rev).is_err());
    let marker = repo.join("vault.json");
    let b = fs::read_to_string(&marker).unwrap();
    fs::write(marker, b.replace("domain-index-v1", "unknown-feature")).unwrap();
    assert!(Vault::open(&repo).is_err());
}
