use std::ffi::OsStr;
use std::io;
use std::path::Path;

use universal_vault::Vault;

fn main() {
    if let Err(error) = run() {
        eprintln!("universal-vault: {error}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        #[cfg(target_os = "linux")]
        [cmd, vault, root, project, state, policy @ ..] if cmd == "bind" && policy.len() <= 1 => {
            universal_vault::working::bind(Path::new(vault),Path::new(root),utf8(project)?,Path::new(state),policy.first().map(Path::new))?;
        }
        #[cfg(target_os = "linux")]
        [cmd,state] if matches!(utf8(cmd)?, "sync" | "status" | "evict-plan" | "recover") => {
            println!("{}",universal_vault::working::run(utf8(cmd)?,Path::new(state),None)?);
        }
        #[cfg(target_os = "linux")]
        [cmd,state,revision] if cmd=="hydrate" || cmd=="bind-base" => {
            println!("{}",universal_vault::working::run(utf8(cmd)?,Path::new(state),Some(utf8(revision)?))?);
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
            "usage:\n  init-indexed VAULT | index-refresh VAULT LEVEL [CACHE_DIR] | scrub VAULT LEVEL [CACHE_DIR]\n  Linux working copies: bind VAULT ROOT PROJECT STATE [POLICY.json] | bind-base STATE REVISION | sync STATE | status STATE | hydrate STATE REVISION | evict-plan STATE | recover STATE\n  universal-vault init-strict VAULT\n  universal-vault workspace-add VAULT ID ROOT LEVEL\n  universal-vault project-add VAULT WORKSPACE PROJECT inherit|LEVEL PATH...\n  universal-vault init VAULT\n  universal-vault archive VAULT WORKSPACE PROJECT PATH...\n  universal-vault verify VAULT REVISION\n  universal-vault restore VAULT REVISION OUTPUT_PARENT",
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
