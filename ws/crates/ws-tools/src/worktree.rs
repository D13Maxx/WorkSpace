//! A private copy of the project for each helper agent: a git worktree on its
//! own branch, kept inside `.git` so it never shows among the project's files.
//! Its work reaches the user's files only when they merge it.

use crate::git::run_without_hooks as run;
use serde::Serialize;
use std::path::Path;

/// Commits made here are the app's, not the user's: git refuses to commit
/// without a name, and the user may have none set.
const IDENTITY: [&str; 4] = [
    "-c",
    "user.name=Workspace",
    "-c",
    "user.email=workspace@localhost",
];

/// A diff longer than this is cut, so one rewritten file cannot flood the pane.
const MAX_DIFF_CHARS: usize = 400_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Where the helper works: the worktree's copy of the open folder.
    pub folder: String,
    /// The worktree's top folder, where its work is committed.
    pub top: String,
    pub branch: String,
    /// The snapshot of the project it started from.
    pub base: String,
}

/// One changed file; the counts are `None` for a binary file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub path: String,
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

fn git(root: &str, args: &[&str]) -> Result<String, String> {
    run(root, args, None, &[]).map(|s| s.trim().to_owned())
}

/// Make a worktree for helper `id`, starting from the project as it is now,
/// uncommitted and new files included. `None` when `root` is not in a git
/// repository (or git is missing): the helper then works in the project.
///
/// # Errors
/// Git fails partway, for example the branch already exists.
pub fn create(root: &str, id: &str) -> Result<Option<Worktree>, String> {
    let Some(at) = place(root, id)? else {
        return Ok(None);
    };
    let base = snapshot(&at.repo)?;
    git(
        &at.repo,
        &["worktree", "add", "-q", "-b", &at.branch, &at.top, &base],
    )?;
    let wt = at.into_worktree(base);
    // Git keeps no empty folders, so an open folder with nothing in it yet, or
    // only ignored files, is not in the copy.
    std::fs::create_dir_all(&wt.folder).map_err(|e| e.to_string())?;
    Ok(Some(wt))
}

/// The worktree [`create`] made for helper `id`, from `base`, if it is still
/// there: a run Workspace closed on picks its copy up again. `None` once it
/// is gone, or outside git.
///
/// # Errors
/// Git fails.
pub fn reopen(root: &str, id: &str, base: &str) -> Result<Option<Worktree>, String> {
    let Some(at) = place(root, id)? else {
        return Ok(None);
    };
    if !Path::new(&at.top).is_dir() || !exists(&at.repo, &at.branch) {
        return Ok(None);
    }
    Ok(Some(at.into_worktree(base.to_owned())))
}

/// Where helper `id`'s worktree goes.
struct Place {
    /// The repository's top folder.
    repo: String,
    /// The open folder's place in the repository, as "sub/dir/" or "".
    prefix: String,
    /// The worktree's top folder.
    top: String,
    branch: String,
}

impl Place {
    fn into_worktree(self, base: String) -> Worktree {
        let folder = Path::new(&self.top)
            .join(&self.prefix)
            .to_string_lossy()
            .into_owned();
        Worktree {
            folder,
            top: self.top,
            branch: self.branch,
            base,
        }
    }
}

fn place(root: &str, id: &str) -> Result<Option<Place>, String> {
    let Ok(repo) = git(root, &["rev-parse", "--show-toplevel"]) else {
        return Ok(None);
    };
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let common = git(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let top = Path::new(&common).join("ws-worktrees").join(&name);
    Ok(Some(Place {
        repo,
        prefix,
        top: top.to_string_lossy().into_owned(),
        branch: format!("ws/{name}"),
    }))
}

/// A commit of the working files as they are, without touching the user's
/// index or branch: through a throwaway index file.
fn snapshot(top: &str) -> Result<String, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let index = std::env::temp_dir().join(format!("ws-index-{}-{stamp}", std::process::id()));
    let index_path = index.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index_path.as_str())];
    let head = git(top, &["rev-parse", "--verify", "-q", "HEAD"]).ok();
    let tree = (|| {
        if head.is_some() {
            run(top, &["read-tree", "HEAD"], None, &env)?;
        }
        // Respects .gitignore, so build output and dependencies stay out.
        run(top, &["add", "-A"], None, &env)?;
        run(top, &["write-tree"], None, &env).map(|t| t.trim().to_owned())
    })();
    let _ = std::fs::remove_file(&index);
    let tree = tree?;
    if let Some(head) = &head {
        if git(top, &["rev-parse", "HEAD^{tree}"]).is_ok_and(|t| t == tree) {
            return Ok(head.clone());
        }
    }
    let mut args: Vec<&str> = IDENTITY.to_vec();
    args.extend([
        "commit-tree",
        &tree,
        "-m",
        "Workspace: the project when a helper started",
    ]);
    if let Some(head) = &head {
        args.extend(["-p", head]);
    }
    git(top, &args)
}

/// What tools leave behind when they run, never a helper's work: left out of
/// its commit even in a project with no `.gitignore` for them. Only folders
/// and files no one writes by hand, so `build/` or `dist/` are not here.
const JUNK: [&str; 10] = [
    ":(exclude,glob)**/__pycache__/**",
    ":(exclude,glob)**/*.pyc",
    ":(exclude,glob)**/*.pyo",
    ":(exclude,glob)**/.pytest_cache/**",
    ":(exclude,glob)**/.mypy_cache/**",
    ":(exclude,glob)**/.ruff_cache/**",
    ":(exclude,glob)**/node_modules/**",
    ":(exclude,glob)**/.DS_Store",
    ":(exclude,glob)**/Thumbs.db",
    ":(exclude,glob)**/*.tsbuildinfo",
];

/// What builds and tools write into ignored files and folders. Anything else
/// git ignores may be the helper's work: notes in `docs/`, say, or a `.env`.
const OUTPUT: [&str; 19] = [
    // Virtual environments, caches, a tool's own notes.
    ":(exclude,glob)**/.*/**",
    ":(exclude,glob)**/target/**",
    ":(exclude,glob)**/dist/**",
    ":(exclude,glob)**/build/**",
    ":(exclude,glob)**/out/**",
    ":(exclude,glob)**/obj/**",
    ":(exclude,glob)**/bin/**",
    ":(exclude,glob)**/coverage/**",
    ":(exclude,glob)**/vendor/**",
    ":(exclude,glob)**/venv/**",
    ":(exclude,glob)**/env/**",
    ":(exclude,glob)**/*.log",
    ":(exclude,glob)**/*.o",
    ":(exclude,glob)**/*.obj",
    ":(exclude,glob)**/*.class",
    ":(exclude,glob)**/*.exe",
    ":(exclude,glob)**/*.dll",
    ":(exclude,glob)**/*.so",
    ":(exclude,glob)**/*.pdb",
];

/// The ignored files the helper wrote, less [`JUNK`] and [`OUTPUT`]. The
/// worktree started without any, and no commit takes them.
fn ignored_work(top: &str) -> Result<Vec<String>, String> {
    let mut args = vec![
        "ls-files",
        "-z",
        "-o",
        "-i",
        "--exclude-standard",
        "--",
        ".",
    ];
    args.extend(JUNK);
    args.extend(OUTPUT);
    let out = run(top, &args, None, &[])?;
    Ok(out
        .split('\0')
        // Not a link, which could lead to a file outside the worktree.
        .filter(|p| {
            !p.is_empty()
                && Path::new(top)
                    .join(p)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
        })
        .map(str::to_owned)
        .collect())
}

/// Commit what the helper left in its worktree, less [`JUNK`]. Returns
/// whether it holds any work, which the helper may have committed itself or
/// put in files git ignores.
///
/// # Errors
/// Git fails.
pub fn seal(wt: &Worktree, message: &str) -> Result<bool, String> {
    let top = wt.top.as_str();
    // A helper that went on in a branch of its own: bring its work back to the
    // one the user merges, unless that would drop something from it.
    if git(top, &["rev-parse", "--abbrev-ref", "HEAD"])? != wt.branch
        && git(top, &["merge-base", "--is-ancestor", &wt.branch, "HEAD"]).is_ok()
    {
        git(top, &["checkout", "-q", "-B", &wt.branch])?;
    }
    let mut add = vec!["add", "-A", "--", "."];
    add.extend(JUNK);
    git(top, &add)?;
    // What was staged, not the status: junk left out still shows as untracked.
    if !git(top, &["diff", "--cached", "--name-only"])?.is_empty() {
        let mut args: Vec<&str> = IDENTITY.to_vec();
        args.extend(["commit", "-q", "-m", message]);
        git(top, &args)?;
    }
    Ok(!diff_names(top, &[&wt.base, "HEAD"])?.is_empty() || !ignored_work(top)?.is_empty())
}

fn exists(root: &str, branch: &str) -> bool {
    git(
        root,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// The folder of the worktree on `branch`, if there is one.
fn folder_of(top: &str, branch: &str) -> Result<Option<String>, String> {
    let list = git(top, &["worktree", "list", "--porcelain"])?;
    let want = format!("branch refs/heads/{branch}");
    // Blocks of "worktree <path>", "HEAD <id>", "branch refs/heads/<name>".
    Ok(list
        .split("\n\n")
        .find(|block| block.lines().any(|l| l == want))
        .and_then(|block| block.lines().next()?.strip_prefix("worktree "))
        .map(str::to_owned))
}

/// What the helper changed, or `None` once it has been merged or discarded.
///
/// # Errors
/// Git fails.
pub fn changes(root: &str, base: &str, branch: &str) -> Result<Option<Vec<Changed>>, String> {
    if !exists(root, branch) {
        return Ok(None);
    }
    let out = run(
        root,
        &["diff", "--numstat", "-z", "--no-renames", base, branch],
        None,
        &[],
    )?;
    // -z: "added\tremoved\tpath\0", with "-" counts for binary files.
    let mut all: Vec<Changed> = out
        .split('\0')
        .filter_map(|record| {
            let mut f = record.splitn(3, '\t');
            let (added, removed, path) = (f.next()?, f.next()?, f.next()?);
            Some(Changed {
                path: path.to_owned(),
                added: added.parse().ok(),
                removed: removed.parse().ok(),
            })
        })
        .collect();
    if let Some(folder) = folder_of(root, branch)? {
        for path in ignored_work(&folder)? {
            let text = std::fs::read_to_string(Path::new(&folder).join(&path)).ok();
            all.push(Changed {
                path,
                added: text
                    .as_ref()
                    .and_then(|t| u32::try_from(t.lines().count()).ok()),
                removed: text.map(|_| 0),
            });
        }
    }
    Ok(Some(all))
}

/// The helper's whole change, as a unified diff.
///
/// # Errors
/// Git fails.
pub fn diff(root: &str, base: &str, branch: &str) -> Result<String, String> {
    let mut text = run(root, &["diff", base, branch], None, &[])?;
    if text.len() > MAX_DIFF_CHARS {
        let mut cut = MAX_DIFF_CHARS;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n[diff cut short]");
    }
    Ok(text)
}

/// The paths `git diff` with `args` lists.
fn diff_names(root: &str, args: &[&str]) -> Result<Vec<String>, String> {
    let all = [&["diff", "--name-only", "--no-renames", "-z"], args].concat();
    let out = run(root, &all, None, &[])?;
    let names = out.split('\0').filter(|p| !p.is_empty());
    Ok(names.map(str::to_owned).collect())
}

/// Copy the ignored files the helper wrote into the project, and return the
/// ones left out because the user has their own.
fn bring_ignored(top: &str, branch: &str) -> Result<Vec<String>, String> {
    let mut left_out = Vec::new();
    let Some(folder) = folder_of(top, branch)? else {
        return Ok(left_out);
    };
    for path in ignored_work(&folder)? {
        let bytes = std::fs::read(Path::new(&folder).join(&path)).map_err(|e| e.to_string());
        let copied = bytes.and_then(|bytes| {
            let to = crate::files::resolve_for_write(top, &path)?;
            if to.exists() {
                if std::fs::read(&to).ok().as_ref() != Some(&bytes) {
                    left_out.push(path.clone());
                }
                return Ok(());
            }
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&to, bytes).map_err(|e| e.to_string())
        });
        copied.map_err(|e| {
            format!(
                "Merged, except {path}, which could not be copied: {e}. It is still in {folder}."
            )
        })?;
    }
    Ok(left_out)
}

/// Put the helper's changes into the user's files, uncommitted, then remove
/// its worktree. A clean apply first; if the user changed the same lines
/// meanwhile, a three-way merge that may leave conflict markers to resolve,
/// in the files the answer names.
///
/// # Errors
/// The changes cannot be applied even with a three-way merge; nothing is
/// changed then, and the worktree is kept.
pub fn merge(root: &str, base: &str, branch: &str) -> Result<String, String> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    // As bytes: older text files are not UTF-8.
    let hookless = ["-c", "core.hooksPath=/dev/null"];
    let args = [&hookless[..], &["diff", "--binary", base, branch]].concat();
    let patch = crate::git::run_raw(&top, &args, None, &[])?;
    let ignored = match folder_of(&top, branch)? {
        Some(folder) => !ignored_work(&folder)?.is_empty(),
        None => false,
    };
    let mut note = if patch.is_empty() && ignored {
        "Merged into your files. Git ignores them, so they do not show as changes.".to_owned()
    } else if patch.is_empty() {
        "There was nothing to merge.".to_owned()
    } else if run(&top, &["apply", "--whitespace=nowarn"], Some(&patch), &[]).is_ok() {
        "Merged into your files. Review and commit them when ready.".to_owned()
    } else {
        // A three-way merge works from git's copy of each file, and refuses
        // one whose latest changes git has not got.
        let mut both = diff_names(&top, &[base, branch])?;
        let unsaved = diff_names(&top, &[])?;
        both.retain(|p| unsaved.contains(p));
        if !both.is_empty() {
            return Err(format!(
                "Nothing was merged: you both changed some of the same lines, and your changes to {} are not committed. Commit them, then merge again.",
                both.join(", ")
            ));
        }
        let applied = run(
            &top,
            &["apply", "--3way", "--whitespace=nowarn"],
            Some(&patch),
            &[],
        );
        // With conflicts it has merged, though git calls that a failure.
        let conflicts = diff_names(&top, &["--diff-filter=U"])?;
        match applied {
            Ok(_) => {
                "Merged into your files with a three-way merge. Review and commit them when ready."
                    .to_owned()
            }
            Err(_) if !conflicts.is_empty() => format!(
                "Merged, with conflicts in {}: your lines and theirs are both there, between <<<<<<< and >>>>>>> marks. Keep what you want and delete the marks.",
                conflicts.join(", ")
            ),
            Err(e) => return Err(format!("Could not merge: {e}")),
        }
    };
    let left_out = bring_ignored(&top, branch)?;
    if !left_out.is_empty() {
        note.push_str(&format!(
            " Left out, because you have your own: {}.",
            left_out.join(", ")
        ));
    }
    discard(root, branch)?;
    Ok(note)
}

/// Remove the helper's worktree and branch.
///
/// # Errors
/// Git fails.
pub fn discard(root: &str, branch: &str) -> Result<(), String> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    if let Some(path) = folder_of(&top, branch)? {
        git(&top, &["worktree", "remove", "--force", &path])?;
    }
    if exists(&top, branch) {
        git(&top, &["branch", "-D", branch])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// A repo with `a.txt` committed; None when git is missing.
    fn repo() -> Option<tempfile::TempDir> {
        crate::find(&["git"])?;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
            &["config", "core.autocrlf", "false"],
            &["add", "."],
            &["commit", "-q", "-m", "first"],
        ] {
            git(root, args).unwrap();
        }
        Some(dir)
    }

    fn read(dir: &str, file: &str) -> String {
        std::fs::read_to_string(Path::new(dir).join(file)).unwrap()
    }

    #[test]
    fn a_helper_starts_from_the_files_as_they_are_and_its_work_merges_in() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        // Uncommitted and new files are part of what the helper sees.
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.path().join("new.txt"), "fresh\n").unwrap();

        let wt = create(root, "toolu_01:x").unwrap().unwrap();
        assert_eq!(wt.branch, "ws/toolu-01-x");
        assert_eq!(read(&wt.folder, "a.txt"), "one\ntwo\nthree\n");
        assert_eq!(read(&wt.folder, "new.txt"), "fresh\n");
        // The user's index and status are untouched by the snapshot.
        assert!(
            git(root, &["diff", "--cached", "--name-only"])
                .unwrap()
                .is_empty()
        );
        // It lives inside .git, so it is not among the project's files.
        assert!(wt.top.replace('\\', "/").contains("/.git/ws-worktrees/"));

        std::fs::write(Path::new(&wt.folder).join("a.txt"), "ONE\ntwo\nthree\n").unwrap();
        std::fs::write(Path::new(&wt.folder).join("made.txt"), "by helper\n").unwrap();
        assert!(seal(&wt, "worker: tidy").unwrap());
        // The user's files have not changed yet.
        assert_eq!(read(root, "a.txt"), "one\ntwo\nthree\n");

        let changed = changes(root, &wt.base, &wt.branch).unwrap().unwrap();
        let paths: Vec<_> = changed.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "made.txt"]);
        assert_eq!(changed[0].added, Some(1));
        assert!(diff(root, &wt.base, &wt.branch).unwrap().contains("+ONE"));

        // The user edits another line meanwhile; the merge keeps both.
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        merge(root, &wt.base, &wt.branch).unwrap();
        assert_eq!(read(root, "a.txt"), "ONE\ntwo\nthree\nfour\n");
        assert_eq!(read(root, "made.txt"), "by helper\n");
        assert_eq!(
            changes(root, &wt.base, &wt.branch).unwrap(),
            None,
            "gone once merged"
        );
        assert!(!Path::new(&wt.top).exists());
    }

    #[test]
    fn a_discarded_helper_leaves_nothing_behind() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        let wt = create(root, "d1").unwrap().unwrap();
        std::fs::write(Path::new(&wt.folder).join("a.txt"), "changed\n").unwrap();
        assert!(seal(&wt, "worker").unwrap());
        discard(root, &wt.branch).unwrap();
        assert_eq!(read(root, "a.txt"), "one\ntwo\n");
        assert!(!Path::new(&wt.top).exists());
        assert_eq!(changes(root, &wt.base, &wt.branch).unwrap(), None);
    }

    #[test]
    fn a_worktree_left_by_a_closed_run_reopens_with_its_work() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        let wt = create(root, "team-c1").unwrap().unwrap();
        std::fs::write(Path::new(&wt.folder).join("a.txt"), "half done\n").unwrap();
        let again = reopen(root, "team-c1", &wt.base).unwrap().unwrap();
        assert_eq!(again, wt);
        assert_eq!(read(&again.folder, "a.txt"), "half done\n");
        // Gone once discarded; never made for another id.
        assert_eq!(reopen(root, "team-c2", &wt.base).unwrap(), None);
        discard(root, &wt.branch).unwrap();
        assert_eq!(reopen(root, "team-c1", &wt.base).unwrap(), None);
    }

    #[test]
    fn build_junk_is_left_out_of_a_helpers_work() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        let wt = create(root, "j1").unwrap().unwrap();
        let put = |rel: &str| {
            let path = Path::new(&wt.folder).join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        for junk in [
            "__pycache__/calc.cpython-314.pyc",
            "pkg/__pycache__/m.pyc",
            "loose.pyc",
            ".pytest_cache/v/cache",
            "web/node_modules/left-pad/index.js",
        ] {
            put(junk);
        }
        assert!(!seal(&wt, "worker").unwrap(), "only junk: nothing to save");

        put("calc.py");
        assert!(seal(&wt, "worker").unwrap());
        let changed = changes(root, &wt.base, &wt.branch).unwrap().unwrap();
        let paths: Vec<_> = changed.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["calc.py"]);
    }

    #[test]
    fn a_helper_that_changed_nothing_has_nothing_to_seal() {
        let Some(dir) = repo() else { return };
        let wt = create(dir.path().to_str().unwrap(), "n1").unwrap().unwrap();
        assert!(!seal(&wt, "worker").unwrap());
    }

    /// Helpers often commit their own work, some on a branch they made.
    #[test]
    fn work_a_helper_committed_itself_is_kept() {
        for own_branch in [false, true] {
            let Some(dir) = repo() else { return };
            let root = dir.path().to_str().unwrap();
            let wt = create(root, "c1").unwrap().unwrap();
            if own_branch {
                git(&wt.top, &["checkout", "-q", "-b", "feature"]).unwrap();
            }
            std::fs::write(Path::new(&wt.folder).join("made.txt"), "done\n").unwrap();
            git(&wt.top, &["add", "."]).unwrap();
            git(&wt.top, &["commit", "-q", "-m", "my own commit"]).unwrap();

            assert!(seal(&wt, "worker").unwrap(), "it changed something");
            let changed = changes(root, &wt.base, &wt.branch).unwrap().unwrap();
            assert_eq!(changed[0].path, "made.txt");
            merge(root, &wt.base, &wt.branch).unwrap();
            assert_eq!(read(root, "made.txt"), "done\n");
            assert!(!Path::new(&wt.top).exists());
        }
    }

    /// Git leaves ignored files out of every commit, so they need their own way
    /// to the user. What builds and tools leave behind does not go along.
    #[test]
    fn ignored_files_a_helper_wrote_are_kept_and_merged() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        std::fs::write(
            dir.path().join(".gitignore"),
            "docs/\n.env\ntarget/\n.venv/\n*.log\n",
        )
        .unwrap();
        let wt = create(root, "i1").unwrap().unwrap();
        let put = |rel: &str| {
            let path = Path::new(&wt.folder).join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "theirs\n").unwrap();
        };
        for output in ["target/debug/app", ".venv/lib/x.py", "run.log"] {
            put(output);
        }
        assert!(!seal(&wt, "worker").unwrap(), "only build output");

        put("docs/plan.md");
        put(".env");
        assert!(seal(&wt, "worker").unwrap());
        let changed = changes(root, &wt.base, &wt.branch).unwrap().unwrap();
        let paths: Vec<_> = changed.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, [".env", "docs/plan.md"]);
        assert_eq!(changed[0].added, Some(1));

        // The user's own ignored file is not replaced, and the merge says so.
        std::fs::write(dir.path().join(".env"), "mine\n").unwrap();
        let said = merge(root, &wt.base, &wt.branch).unwrap();
        assert!(said.contains(".env") && !said.contains("nothing"), "{said}");
        assert_eq!(read(root, ".env"), "mine\n");
        assert_eq!(read(root, "docs/plan.md"), "theirs\n");
        assert!(!dir.path().join("target").exists());
        assert!(!Path::new(&wt.top).exists());
    }

    /// Text from before UTF-8 took over, and a helper in an empty folder.
    #[test]
    fn older_text_merges_byte_for_byte() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("old.txt"), b"caf\xe9\ntwo\n").unwrap();
        git(root, &["add", "."]).unwrap();
        git(root, &["commit", "-q", "-m", "old"]).unwrap();
        let wt = create(root, "l1").unwrap().unwrap();
        std::fs::write(
            Path::new(&wt.folder).join("old.txt"),
            b"caf\xe9\ntwo\nna\xefve\n",
        )
        .unwrap();
        assert!(seal(&wt, "worker").unwrap());
        merge(root, &wt.base, &wt.branch).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("old.txt")).unwrap(),
            b"caf\xe9\ntwo\nna\xefve\n"
        );
    }

    /// Git keeps no empty folders, so the copy has none either.
    #[test]
    fn a_helper_can_work_in_a_folder_that_is_still_empty() {
        let Some(dir) = repo() else { return };
        let sub = dir.path().join("apps/new");
        std::fs::create_dir_all(&sub).unwrap();
        let root = sub.to_str().unwrap();
        let wt = create(root, "e1").unwrap().unwrap();
        std::fs::write(Path::new(&wt.folder).join("main.txt"), "made\n").unwrap();
        assert!(seal(&wt, "worker").unwrap());
        merge(root, &wt.base, &wt.branch).unwrap();
        assert_eq!(read(root, "main.txt"), "made\n");
    }

    #[test]
    fn a_folder_outside_git_gets_no_worktree() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(create(dir.path().to_str().unwrap(), "x").unwrap(), None);
    }

    /// A program git would run on its own must not run because an agent wrote
    /// a file: its edits are not approved one by one.
    #[test]
    fn hooks_an_agent_wrote_do_not_run() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        // As husky sets it up: the hooks are among the project's own files.
        git(root, &["config", "core.hooksPath", ".husky/_"]).unwrap();
        for hook in [
            "post-checkout",
            "post-commit",
            "post-index-change",
            "prepare-commit-msg",
        ] {
            crate::write_hook(&dir.path().join(".husky/_").join(hook));
        }
        let wt = create(root, "h1").unwrap().unwrap();
        crate::files::write_text(&wt.folder, "a.txt", "changed\n").unwrap();
        assert!(seal(&wt, "worker").unwrap());
        merge(root, &wt.base, &wt.branch).unwrap();
        assert!(
            !dir.path().join("ran").exists(),
            "a hook ran in the project"
        );
        assert!(
            !read(root, "a.txt").contains("one"),
            "the work still merges"
        );
    }

    /// The user changed the same line meanwhile: the merge happens, with both
    /// versions marked, and says so.
    #[test]
    fn a_merge_with_conflicts_says_where_they_are() {
        let Some(dir) = repo() else { return };
        let root = dir.path().to_str().unwrap();
        let wt = create(root, "m1").unwrap().unwrap();
        std::fs::write(Path::new(&wt.folder).join("a.txt"), "theirs\ntwo\n").unwrap();
        std::fs::write(Path::new(&wt.folder).join("new.txt"), "fresh\n").unwrap();
        assert!(seal(&wt, "worker").unwrap());
        std::fs::write(dir.path().join("a.txt"), "mine\ntwo\n").unwrap();

        // Not committed: git has no safe copy of it, so nothing is touched.
        let refused = merge(root, &wt.base, &wt.branch).unwrap_err();
        assert!(
            refused.contains("Commit") && refused.contains("a.txt"),
            "{refused}"
        );
        assert_eq!(read(root, "a.txt"), "mine\ntwo\n");
        assert!(!dir.path().join("new.txt").exists());

        git(root, &["commit", "-q", "-am", "mine"]).unwrap();
        let said = merge(root, &wt.base, &wt.branch).unwrap();
        assert!(
            said.contains("conflict") && said.contains("a.txt"),
            "{said}"
        );
        assert!(!said.contains("new.txt"), "{said}");
        let merged = read(root, "a.txt");
        assert!(
            merged.contains("mine") && merged.contains("theirs"),
            "{merged}"
        );
        assert_eq!(read(root, "new.txt"), "fresh\n");
        assert_eq!(changes(root, &wt.base, &wt.branch).unwrap(), None);
    }
}
