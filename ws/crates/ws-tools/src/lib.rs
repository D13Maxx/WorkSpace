//! The agent's own tools for the folder open in Workspace, shared by the app
//! and the command-line agent.

pub mod files;
pub mod git;
pub mod index;
pub mod workspace;
pub mod worktree;

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// The first of `names` on PATH (see `search_path`).
pub fn find(names: &[&str]) -> Option<PathBuf> {
    let path = search_path()?;
    names
        .iter()
        .find_map(|name| find_all(name, &path).into_iter().next())
}

/// PATH, and on Linux and macOS then ~/.local/bin and ~/.cargo/bin: tools
/// installed there reach a desktop session's PATH only at the next login.
pub fn search_path() -> Option<OsString> {
    let path = std::env::var_os("PATH")?;
    let home = match std::env::var_os("HOME") {
        Some(home) if !cfg!(windows) => PathBuf::from(home),
        _ => return Some(path),
    };
    let dirs = std::env::split_paths(&path)
        .chain([home.join(".local/bin"), home.join(".cargo/bin")])
        .collect::<Vec<_>>();
    std::env::join_paths(dirs).ok().or(Some(path))
}

/// Every `name` program on `path`, in PATH order.
pub fn find_all(name: &str, path: &OsStr) -> Vec<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_owned())
            .split(';')
            .map(str::to_owned)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(path)
        .flat_map(|dir| {
            exts.iter()
                .map(|ext| dir.join(format!("{name}{ext}")))
                .collect::<Vec<_>>()
        })
        .filter(|p| p.is_file())
        .collect()
}

/// A link to the folder `to`, for tests of what a link must not reach.
#[cfg(test)]
pub(crate) fn link_folder(at: &std::path::Path, to: &std::path::Path) {
    // A junction on Windows: the usual link there, and it needs no admin rights.
    #[cfg(windows)]
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(at)
        .arg(to)
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(to, at).is_ok();
    assert!(made, "could not create the link");
}

/// A git hook at `at` that leaves a file named `ran` where it runs, for tests
/// that it does not.
#[cfg(test)]
pub(crate) fn write_hook(at: &std::path::Path) {
    let written = at
        .parent()
        .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        && std::fs::write(at, "#!/bin/sh\necho > ran\n").is_ok();
    #[cfg(unix)]
    let written = written
        && std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .is_ok();
    assert!(written, "could not write the hook");
}
