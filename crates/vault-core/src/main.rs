use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::Path;

use universal_vault::Vault;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = if args.first().is_some_and(|arg| arg == "--progress-json") {
        universal_vault::progress::observe(
            || run(&args[1..]),
            |sample| {
                if let Ok(json) = serde_json::to_string(&sample) {
                    let _ = writeln!(io::stderr().lock(), "{json}");
                }
            },
        )
    } else {
        run(&args)
    };
    if let Err(error) = result {
        eprintln!("universal-vault: {error}");
        std::process::exit(1);
    }
}

fn run(args: &[std::ffi::OsString]) -> io::Result<()> {
    match args {
        #[cfg(any(target_os = "linux", windows))]
        [cmd, vault, root, project, state, policy @ ..] if cmd == "bind" && policy.len() <= 1 => {
            universal_vault::working::bind(Path::new(vault),Path::new(root),utf8(project)?,Path::new(state),policy.first().map(Path::new))?;
        }
        #[cfg(any(target_os = "linux", windows))]
        [cmd,state] if matches!(utf8(cmd)?, "sync" | "status" | "evict-plan" | "recover" | "abort-sync") => {
            println!("{}",universal_vault::working::run(utf8(cmd)?,Path::new(state),None)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [cmd,state,revision] if cmd=="hydrate" || cmd=="bind-base" => {
            println!("{}",universal_vault::working::run(utf8(cmd)?,Path::new(state),Some(utf8(revision)?))?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [cmd, state, revision] if cmd == "hydrate-plan" => {
            let plan = universal_vault::working::preview_hydration(Path::new(state), utf8(revision)?)?;
            println!("{}", serde_json::to_string(&plan)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [cmd, state] if cmd == "inspect-copy" => {
            println!("{}", serde_json::to_string(&universal_vault::working::inspect(Path::new(state))?)?);
        }
        [cmd, vault] if cmd == "catalog" => {
            println!("{}", serde_json::to_string(&Vault::open(Path::new(vault))?.project_catalog()?)?);
        }
        [cmd, vault, revision] if cmd == "record-logical-mapping" => {
            let identity = Vault::open(Path::new(vault))?.record_logical_mapping(utf8(revision)?)?;
            println!("{}", serde_json::to_string(&identity)?);
        }
        [cmd, vault, logical, physical] if cmd == "resolve-logical-mapping" => {
            let identity = Vault::open(Path::new(vault))?.resolve_logical_mapping(utf8(logical)?, utf8(physical)?)?;
            println!("{}", serde_json::to_string(&identity)?);
        }
        [cmd, vault, revision] if cmd == "logical-snapshot-id" => {
            let identity = Vault::open(Path::new(vault))?.logical_snapshot_identity(utf8(revision)?)?;
            println!("{}", serde_json::to_string(&identity)?);
        }
        [cmd, vault, revision] if cmd == "inspect-revision" => {
            let info = Vault::open(Path::new(vault))?.inspect_revision(utf8(revision)?)?;
            println!("{}", serde_json::to_string(&info)?);
        }
        [cmd, vault, from, to, after @ ..] if cmd == "compare" && after.len() <= 1 => {
            let after = after.first().map(|value| utf8(value)).transpose()?;
            let diff = Vault::open(Path::new(vault))?.compare_revisions(utf8(from)?, utf8(to)?, after)?;
            println!("{}", serde_json::to_string(&diff)?);
        }
        [cmd, vault, name, revision] if cmd == "snapshot-name" => {
            let snapshot = Vault::open(Path::new(vault))?.name_snapshot(utf8(name)?, utf8(revision)?)?;
            println!("{}", serde_json::to_string(&snapshot)?);
        }
        [cmd, vault, after @ ..] if cmd == "snapshots" && after.len() <= 1 => {
            let after = after.first().map(|value| utf8(value)).transpose()?;
            println!("{}", serde_json::to_string(&Vault::open(Path::new(vault))?.named_snapshots(after)?)?);
        }
        [cmd, vault] if cmd=="init-indexed"=>{ Vault::init_indexed(Path::new(vault))?; }
        [cmd,vault,level,cache @ ..] if (cmd=="index-refresh" || cmd=="scrub") && cache.len()<=1 =>{
            println!("{}",Vault::open(Path::new(vault))?.index_report(parse_level(level)?,cache.first().map(Path::new),cmd=="scrub")?);
        }
        [cmd, vault] if cmd == "init-strict" => {
            Vault::init_strict(Path::new(vault))?;
        }
        [cmd, vault, id, root, level] if cmd == "workspace-add" => {
            Vault::open(Path::new(vault))?.add_workspace(utf8(id)?, Path::new(root), parse_level(level)?)?;
        }
        [cmd, vault, workspace, project, level, paths @ ..] if cmd == "project-add" => {
            let level = if level == "inherit" {None} else {Some(parse_level(level)?)};
            let paths = paths.iter().map(|path| utf8(path).map(String::from)).collect::<io::Result<Vec<_>>>()?;
            Vault::open(Path::new(vault))?.add_project(utf8(project)?, utf8(workspace)?, level, &paths)?;
        }
        [cmd, vault] if cmd == "init" => {
            Vault::init(Path::new(vault))?;
        }
        [cmd, vault, workspace, project, paths @ ..] if cmd == "archive" && !paths.is_empty() => {
            let vault = Vault::open(Path::new(vault))?;
            let paths = paths.iter().map(|path| utf8(path).map(String::from)).collect::<io::Result<Vec<_>>>()?;
            println!("{}", vault.archive(Path::new(workspace), utf8(project)?, &paths)?);
        }
        [cmd, vault, revision] if cmd == "verify" => {
            Vault::open(Path::new(vault))?.verify(utf8(revision)?)?;
        }
        [cmd, vault, revision, parent] if cmd == "restore" => {
            let output = Vault::open(Path::new(vault))?.restore(utf8(revision)?, Path::new(parent))?;
            println!("{}", output.display());
        }
        _ => return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage:\n  catalog VAULT | inspect-copy STATE\n  inspect-revision VAULT REVISION | logical-snapshot-id VAULT REVISION | record-logical-mapping VAULT REVISION | resolve-logical-mapping VAULT LOGICAL PHYSICAL | compare VAULT FROM TO [AFTER_PATH]\n  snapshot-name VAULT NAME REVISION | snapshots VAULT [AFTER_ID]\n  init-indexed VAULT | index-refresh VAULT LEVEL [CACHE_DIR] | scrub VAULT LEVEL [CACHE_DIR]\n  Working copies (Windows requires v3 and local NTFS workspace/state; repository may be SMB 3 UNC): bind VAULT ROOT PROJECT STATE [POLICY.json] | bind-base STATE REVISION | sync STATE | status STATE | hydrate STATE REVISION | hydrate-plan STATE REVISION | evict-plan STATE | recover STATE | abort-sync STATE\n  universal-vault init-strict VAULT\n  universal-vault workspace-add VAULT ID ROOT LEVEL\n  universal-vault project-add VAULT WORKSPACE PROJECT inherit|LEVEL PATH...\n  universal-vault init VAULT\n  universal-vault archive VAULT WORKSPACE PROJECT PATH...\n  universal-vault verify VAULT REVISION\n  universal-vault restore VAULT REVISION OUTPUT_PARENT",
        )),
    }
    Ok(())
}

fn utf8(value: &OsStr) -> io::Result<&str> {
    value
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected UTF-8 argument"))
}

fn parse_level(value: &OsStr) -> io::Result<i32> {
    utf8(value)?.parse().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected compression level 1 or 9",
        )
    })
}
