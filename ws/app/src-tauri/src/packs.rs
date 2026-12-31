//! Language packs: what each language needs, whether it is on this computer,
//! and installing what is missing: with winget on Windows, with apt (through
//! pkexec's password prompt) on Ubuntu and Debian. Settings → Languages and the
//! chooser window both use these; the Windows installer opens the chooser
//! (`--choose-languages`), and on Linux Workspace offers it at first launch.
//!
//! A program installed here is on the PATH that new programs get, not on the
//! one Workspace started with: the packs re-read PATH as they go, and the
//! rest of the app sees the new tools after a restart.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _};
use tokio::io::{AsyncBufReadExt as _, BufReader};

/// The flag the installer starts Workspace with to show only the chooser.
pub const CHOOSE_FLAG: &str = "--choose-languages";

/// How to tell whether a part is here.
enum Probe {
    /// Any of these programs.
    Program(&'static [&'static str]),
    /// A module the found Python can import.
    PythonModule(&'static str),
    /// A component rustup lists as installed (its proxy is always on PATH).
    RustupComponent(&'static str),
    /// Microsoft's C++ build tools, which Rust's default toolchain links with.
    #[cfg(windows)]
    MsvcTools,
    /// A gdb new enough to debug with.
    Gdb,
    /// Eclipse's jdtls, unpacked where the Java pack puts it.
    Jdtls,
}

/// One install step: a program and its arguments. `winget`, `sh` and the like
/// are found on the refreshed PATH when the step runs.
type Step = (&'static str, &'static [&'static str]);

struct Part {
    name: &'static str,
    probe: Probe,
    steps: &'static [Step],
}

struct Pack {
    id: &'static str,
    name: &'static str,
    about: &'static str,
    parts: &'static [Part],
}

/// What `winget!` passes before the package id; the test holds every step to it.
#[cfg(test)]
const WINGET: &[&str] = &[
    "install",
    "--exact",
    "--silent",
    "--accept-package-agreements",
    "--accept-source-agreements",
    "--disable-interactivity",
    "--id",
];

#[cfg(windows)]
macro_rules! winget {
    ($id:literal) => {
        (
            "winget",
            &[
                "install",
                "--exact",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
                "--id",
                $id,
            ],
        )
    };
}

/// Python, by the names it goes by; Linux has only `python3`.
const PYTHON: &[&str] = &["python", "python3", "py"];

/// Eclipse's jdtls, unpacked where `bridge::jdtls_home` looks; no installer has it.
#[cfg(windows)]
const JDTLS: Step = (
    "powershell",
    &[
        "-NoProfile",
        "-Command",
        "$ErrorActionPreference = 'Stop'; $d = \"$env:LOCALAPPDATA\\Programs\\jdtls\"; $f = \"$env:TEMP\\jdtls.tar.gz\"; curl.exe -fsSL -o $f https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz; if ($LASTEXITCODE) { exit 1 }; if (Test-Path $d) { Remove-Item -Recurse -Force $d }; New-Item -ItemType Directory -Force $d | Out-Null; & \"$env:SystemRoot\\System32\\tar.exe\" -xzf $f -C $d; if ($LASTEXITCODE) { exit 1 }; Remove-Item $f",
    ],
);

/// Kotlin's compiler, from its GitHub release, with its bin on the user's PATH.
/// shortcut: pinned to Kotlin 2.5.0; bump the version here for a newer compiler.
#[cfg(windows)]
const KOTLINC: Step = (
    "powershell",
    &[
        "-NoProfile",
        "-Command",
        "$ErrorActionPreference = 'Stop'; $p = \"$env:LOCALAPPDATA\\Programs\"; $f = \"$env:TEMP\\kotlinc.zip\"; curl.exe -fsSL -o $f https://github.com/JetBrains/kotlin/releases/download/v2.5.0/kotlin-compiler-2.5.0.zip; if ($LASTEXITCODE) { exit 1 }; if (Test-Path \"$p\\kotlinc\") { Remove-Item -Recurse -Force \"$p\\kotlinc\" }; New-Item -ItemType Directory -Force $p | Out-Null; & \"$env:SystemRoot\\System32\\tar.exe\" -xf $f -C $p; if ($LASTEXITCODE) { exit 1 }; Remove-Item $f; $b = \"$p\\kotlinc\\bin\"; $u = [Environment]::GetEnvironmentVariable('Path', 'User'); if (-not $u) { $u = '' }; if (($u -split ';') -notcontains $b) { [Environment]::SetEnvironmentVariable('Path', ($u.TrimEnd(';') + ';' + $b).TrimStart(';'), 'User') }",
    ],
);

#[cfg(windows)]
const PACKS: &[Pack] = &[
    Pack {
        id: "core",
        name: "Core",
        about: "Git for agent teams' copies and the Changes panel; Node.js for Reverse Engineer Anything, knowledge graphs and running JavaScript.",
        parts: &[
            Part {
                name: "Git",
                probe: Probe::Program(&["git"]),
                steps: &[winget!("Git.Git")],
            },
            Part {
                name: "Node.js",
                probe: Probe::Program(&["node"]),
                steps: &[winget!("OpenJS.NodeJS.LTS")],
            },
        ],
    },
    Pack {
        id: "python",
        name: "Python",
        about: "Run, debug and edit Python with a language server.",
        parts: &[
            Part {
                name: "Python",
                probe: Probe::Program(PYTHON),
                steps: &[winget!("Python.Python.3.14")],
            },
            Part {
                name: "debugpy (debugger)",
                probe: Probe::PythonModule("debugpy"),
                steps: &[("python", &["-m", "pip", "install", "--user", "debugpy"])],
            },
            Part {
                name: "Pyright (language server)",
                probe: Probe::Program(&["pyright-langserver"]),
                steps: &[("npm", &["install", "--global", "pyright"])],
            },
        ],
    },
    Pack {
        id: "typescript",
        name: "JavaScript and TypeScript",
        about: "A language server for .js and .ts files. Running them needs only Core's Node.js.",
        parts: &[Part {
            name: "TypeScript language server",
            probe: Probe::Program(&["typescript-language-server"]),
            steps: &[(
                "npm",
                &[
                    "install",
                    "--global",
                    "typescript",
                    "typescript-language-server",
                ],
            )],
        }],
    },
    Pack {
        id: "c",
        name: "C and C++",
        about: "Compile, run and debug C and C++ with GCC and GDB; clangd for the editor.",
        parts: &[
            Part {
                name: "GCC and GDB",
                probe: Probe::Gdb,
                steps: &[winget!("BrechtSanders.WinLibs.POSIX.UCRT")],
            },
            Part {
                name: "clangd (LLVM)",
                probe: Probe::Program(&["clangd"]),
                steps: &[winget!("LLVM.LLVM")],
            },
        ],
    },
    Pack {
        id: "rust",
        name: "Rust",
        about: "Build, run and debug Rust. Microsoft's C++ build tools are a large download and ask for admin rights.",
        parts: &[
            Part {
                name: "C++ build tools (Microsoft)",
                probe: Probe::MsvcTools,
                steps: &[(
                    "winget",
                    &[
                        "install",
                        "--exact",
                        "--silent",
                        "--accept-package-agreements",
                        "--accept-source-agreements",
                        "--disable-interactivity",
                        "--id",
                        "Microsoft.VisualStudio.2022.BuildTools",
                        "--override",
                        "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended",
                    ],
                )],
            },
            Part {
                name: "Rust (rustup)",
                probe: Probe::Program(&["cargo"]),
                steps: &[
                    winget!("Rustlang.Rustup"),
                    ("rustup", &["default", "stable"]),
                ],
            },
            Part {
                name: "rust-analyzer",
                probe: Probe::RustupComponent("rust-analyzer"),
                steps: &[("rustup", &["component", "add", "rust-analyzer"])],
            },
            Part {
                name: "lldb-dap (LLVM debugger)",
                probe: Probe::Program(crate::bridge::LLDB_DAP),
                steps: &[winget!("LLVM.LLVM")],
            },
        ],
    },
    Pack {
        id: "go",
        name: "Go",
        about: "Go and gopls, for editing Go files.",
        parts: &[
            Part {
                name: "Go",
                probe: Probe::Program(&["go"]),
                steps: &[winget!("GoLang.Go")],
            },
            Part {
                name: "gopls (language server)",
                probe: Probe::Program(&["gopls"]),
                steps: &[("go", &["install", "golang.org/x/tools/gopls@latest"])],
            },
        ],
    },
    Pack {
        id: "java",
        name: "Java",
        about: "Run Java files and edit them with Eclipse's language server (jdtls), a 50 MB download.",
        parts: &[
            Part {
                name: "Java (OpenJDK 21)",
                probe: Probe::Program(&["javac"]),
                steps: &[winget!("Microsoft.OpenJDK.21")],
            },
            Part {
                name: "jdtls (language server)",
                probe: Probe::Jdtls,
                steps: &[JDTLS],
            },
        ],
    },
    Pack {
        id: "kotlin",
        name: "Kotlin",
        about: "Compile and run Kotlin files. Kotlin's own language server is still a preview, so none is installed; add one under Add a language.",
        parts: &[
            Part {
                name: "Java (OpenJDK 21)",
                probe: Probe::Program(&["javac"]),
                steps: &[winget!("Microsoft.OpenJDK.21")],
            },
            Part {
                name: "Kotlin compiler",
                probe: Probe::Program(&["kotlinc"]),
                steps: &[KOTLINC],
            },
        ],
    },
    Pack {
        id: "ruby",
        name: "Ruby",
        about: "Run Ruby files and edit them with ruby-lsp.",
        parts: &[
            Part {
                name: "Ruby (with DevKit)",
                probe: Probe::Program(&["ruby"]),
                steps: &[winget!("RubyInstallerTeam.RubyWithDevKit.3.4")],
            },
            Part {
                name: "ruby-lsp (language server)",
                probe: Probe::Program(&["ruby-lsp"]),
                steps: &[("gem", &["install", "ruby-lsp"])],
            },
        ],
    },
    Pack {
        id: "php",
        name: "PHP",
        about: "Run PHP files and edit them with Intelephense, which needs Core's Node.js.",
        parts: &[
            Part {
                name: "PHP",
                probe: Probe::Program(&["php"]),
                steps: &[winget!("PHP.PHP.8.4")],
            },
            Part {
                name: "Intelephense (language server)",
                probe: Probe::Program(&["intelephense"]),
                steps: &[("npm", &["install", "--global", "intelephense"])],
            },
        ],
    },
    Pack {
        id: "latex",
        name: "LaTeX",
        about: "Build .tex files into PDFs with MiKTeX.",
        parts: &[Part {
            name: "MiKTeX",
            probe: Probe::Program(&["pdflatex", "tectonic"]),
            steps: &[winget!("MiKTeX.MiKTeX")],
        }],
    },
];

/// Update apt's lists and install `$pkgs` as root, after one password prompt.
#[cfg(not(windows))]
macro_rules! apt {
    ($pkgs:literal) => {
        (
            "pkexec",
            &[
                "sh",
                "-c",
                concat!(
                    "apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q ",
                    $pkgs
                ),
            ],
        )
    };
}

/// npm packages for this user only, in ~/.local (its bin is searched; see
/// `ws_tools::search_path`): a global install would need root.
#[cfg(not(windows))]
macro_rules! npm_user {
    ($pkgs:literal) => {
        (
            "sh",
            &[
                "-c",
                concat!("npm install --global --prefix \"$HOME/.local\" ", $pkgs),
            ],
        )
    };
}

/// Eclipse's jdtls, unpacked where `bridge::jdtls_home` looks; apt has none.
#[cfg(not(windows))]
const JDTLS: Step = (
    "sh",
    &[
        "-c",
        "set -e; d=\"$HOME/.local/share/jdtls\"; f=$(mktemp); curl -fsSL -o \"$f\" https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz || wget -qO \"$f\" https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz; rm -rf \"$d\"; mkdir -p \"$d\"; tar -xzf \"$f\" -C \"$d\"; rm -f \"$f\"",
    ],
);

/// Kotlin's compiler, from its GitHub release, linked into ~/.local/bin; the
/// JDK's jar unpacks it, so unzip is not needed.
/// shortcut: pinned to Kotlin 2.5.0; bump the version here for a newer compiler.
#[cfg(not(windows))]
const KOTLINC: Step = (
    "sh",
    &[
        "-c",
        "set -e; d=\"$HOME/.local/share\"; u=https://github.com/JetBrains/kotlin/releases/download/v2.5.0/kotlin-compiler-2.5.0.zip; f=$(mktemp); curl -fsSL -o \"$f\" \"$u\" || wget -qO \"$f\" \"$u\"; rm -rf \"$d/kotlinc\"; mkdir -p \"$d\" \"$HOME/.local/bin\"; cd \"$d\"; jar xf \"$f\"; rm -f \"$f\"; chmod +x kotlinc/bin/*; ln -sf \"$d/kotlinc/bin/kotlinc\" \"$d/kotlinc/bin/kotlin\" \"$HOME/.local/bin/\"",
    ],
);

#[cfg(not(windows))]
const PACKS: &[Pack] = &[
    Pack {
        id: "core",
        name: "Core",
        about: "Git for agent teams' copies and the Changes panel; Node.js for Reverse Engineer Anything, knowledge graphs and running JavaScript.",
        parts: &[
            Part {
                name: "Git",
                probe: Probe::Program(&["git"]),
                steps: &[apt!("git")],
            },
            Part {
                name: "Node.js and npm",
                probe: Probe::Program(&["npm"]),
                steps: &[apt!("nodejs npm")],
            },
        ],
    },
    Pack {
        id: "python",
        name: "Python",
        about: "Run, debug and edit Python with a language server.",
        parts: &[
            Part {
                name: "Python and debugpy",
                probe: Probe::PythonModule("debugpy"),
                steps: &[apt!("python3 python3-debugpy")],
            },
            Part {
                name: "Pyright (language server)",
                probe: Probe::Program(&["pyright-langserver"]),
                steps: &[npm_user!("pyright")],
            },
        ],
    },
    Pack {
        id: "typescript",
        name: "JavaScript and TypeScript",
        about: "A language server for .js and .ts files. Running them needs only Core's Node.js.",
        parts: &[Part {
            name: "TypeScript language server",
            probe: Probe::Program(&["typescript-language-server"]),
            steps: &[npm_user!("typescript typescript-language-server")],
        }],
    },
    Pack {
        id: "c",
        name: "C and C++",
        about: "Compile, run and debug C and C++ with GCC and GDB; clangd for the editor. Debugging needs gdb 15, which Ubuntu has from 24.04.",
        parts: &[
            Part {
                name: "GCC and GDB",
                probe: Probe::Gdb,
                steps: &[apt!("gcc g++ gdb")],
            },
            Part {
                name: "clangd",
                probe: Probe::Program(&["clangd"]),
                steps: &[apt!("clangd")],
            },
        ],
    },
    Pack {
        id: "rust",
        name: "Rust",
        about: "Build, run and debug Rust. rustup installs it for you alone, in ~/.cargo.",
        parts: &[
            Part {
                name: "C linker (build-essential)",
                probe: Probe::Program(&["cc"]),
                steps: &[apt!("build-essential curl")],
            },
            Part {
                name: "Rust (rustup)",
                probe: Probe::Program(&["cargo"]),
                steps: &[(
                    "sh",
                    &[
                        "-c",
                        "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y",
                    ],
                )],
            },
            Part {
                name: "rust-analyzer",
                probe: Probe::RustupComponent("rust-analyzer"),
                steps: &[("rustup", &["component", "add", "rust-analyzer"])],
            },
            Part {
                name: "lldb-dap (LLVM debugger)",
                probe: Probe::Program(crate::bridge::LLDB_DAP),
                steps: &[apt!("lldb")],
            },
        ],
    },
    Pack {
        id: "go",
        name: "Go",
        about: "Go and gopls, for editing Go files.",
        parts: &[
            Part {
                name: "Go",
                probe: Probe::Program(&["go"]),
                steps: &[apt!("golang-go")],
            },
            Part {
                name: "gopls (language server)",
                probe: Probe::Program(&["gopls"]),
                // Into ~/.local/bin, which Workspace searches, not ~/go/bin.
                steps: &[(
                    "sh",
                    &[
                        "-c",
                        "GOBIN=\"$HOME/.local/bin\" go install golang.org/x/tools/gopls@latest",
                    ],
                )],
            },
        ],
    },
    Pack {
        id: "java",
        name: "Java",
        about: "Run Java files and edit them with Eclipse's language server (jdtls), a 50 MB download.",
        parts: &[
            Part {
                name: "Java (OpenJDK 21)",
                probe: Probe::Program(&["javac"]),
                steps: &[apt!("openjdk-21-jdk-headless")],
            },
            Part {
                name: "jdtls (language server)",
                probe: Probe::Jdtls,
                steps: &[JDTLS],
            },
        ],
    },
    Pack {
        id: "kotlin",
        name: "Kotlin",
        about: "Compile and run Kotlin files. Kotlin's own language server is still a preview, so none is installed; add one under Add a language.",
        parts: &[
            Part {
                name: "Java (OpenJDK 21)",
                probe: Probe::Program(&["javac"]),
                steps: &[apt!("openjdk-21-jdk-headless")],
            },
            Part {
                name: "Kotlin compiler",
                probe: Probe::Program(&["kotlinc"]),
                steps: &[KOTLINC],
            },
        ],
    },
    Pack {
        id: "ruby",
        name: "Ruby",
        about: "Run Ruby files and edit them with ruby-lsp.",
        parts: &[
            Part {
                name: "Ruby",
                probe: Probe::Program(&["ruby"]),
                steps: &[apt!("ruby-full build-essential")],
            },
            Part {
                name: "ruby-lsp (language server)",
                probe: Probe::Program(&["ruby-lsp"]),
                steps: &[(
                    "sh",
                    &[
                        "-c",
                        "gem install --user-install --bindir \"$HOME/.local/bin\" ruby-lsp",
                    ],
                )],
            },
        ],
    },
    Pack {
        id: "php",
        name: "PHP",
        about: "Run PHP files and edit them with Intelephense, which needs Core's Node.js.",
        parts: &[
            Part {
                name: "PHP",
                probe: Probe::Program(&["php"]),
                steps: &[apt!("php-cli")],
            },
            Part {
                name: "Intelephense (language server)",
                probe: Probe::Program(&["intelephense"]),
                steps: &[npm_user!("intelephense")],
            },
        ],
    },
    Pack {
        id: "latex",
        name: "LaTeX",
        about: "Build .tex files into PDFs with TeX Live.",
        parts: &[Part {
            name: "TeX Live",
            probe: Probe::Program(&["pdflatex", "tectonic"]),
            steps: &[apt!("texlive-latex-base texlive-latex-recommended")],
        }],
    },
];

/// Where to look for programs: PATH as the system has it now, then the
/// folders installers use without always adding them to PATH.
#[derive(Debug, Clone)]
struct Search {
    path: String,
}

impl Search {
    /// PATH as it is now, read from the registry on Windows so tools installed
    /// since Workspace started are found; elsewhere the process's own, with
    /// the user's own bin folders.
    async fn now() -> Self {
        let own = std::env::var("PATH").unwrap_or_default();
        if !cfg!(windows) {
            let path = ws_tools::search_path().map(|p| p.to_string_lossy().into_owned());
            return Self {
                path: path.unwrap_or(own),
            };
        }
        let read = no_window(Path::new("powershell"))
            .args([
                "-NoProfile",
                "-Command",
                "[Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')",
            ])
            .stdin(Stdio::null())
            .output()
            .await;
        let fresh = match read {
            Ok(out) if out.status.success() => {
                String::from_utf8_lossy(&out.stdout).trim().to_owned()
            }
            _ => String::new(),
        };
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&fresh)
            .chain(std::env::split_paths(&own))
            .chain(extra_dirs())
            .filter(|d| !d.as_os_str().is_empty())
            // The Store's stand-ins for python open the Store instead of running.
            .filter(|d| {
                !d.to_string_lossy()
                    .to_lowercase()
                    .contains(r"microsoft\windowsapps")
            })
            .collect();
        dirs.dedup();
        Self {
            path: std::env::join_paths(dirs)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(own),
        }
    }

    fn find(&self, names: &[&str]) -> Option<PathBuf> {
        let exts: &[&str] = if cfg!(windows) {
            &[".exe", ".cmd", ".bat"]
        } else {
            &[""]
        };
        names
            .iter()
            .find_map(|name| {
                std::env::split_paths(&self.path).find_map(|dir| {
                    exts.iter()
                        .map(|ext| dir.join(format!("{name}{ext}")))
                        .find(|p| p.is_file())
                })
            })
            .or_else(|| names.contains(&"winget").then(winget_alias).flatten())
    }

    fn command(&self, program: &Path) -> tokio::process::Command {
        let mut cmd = no_window(program);
        cmd.env("PATH", &self.path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }

    async fn quietly_succeeds(&self, program: &Path, args: &[&str]) -> Option<String> {
        let out = self.command(program).args(args).output().await.ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    async fn has(&self, probe: &Probe) -> bool {
        match probe {
            Probe::Program(names) => self.find(names).is_some(),
            Probe::Gdb => crate::bridge::newest_gdb(std::ffi::OsStr::new(&self.path)).is_some(),
            Probe::Jdtls => crate::bridge::jdtls_home().is_some(),
            Probe::PythonModule(module) => match self.find(PYTHON) {
                Some(python) => self
                    .quietly_succeeds(&python, &["-c", &format!("import {module}")])
                    .await
                    .is_some(),
                None => false,
            },
            Probe::RustupComponent(component) => match self.find(&["rustup"]) {
                Some(rustup) => self
                    .quietly_succeeds(&rustup, &["component", "list", "--installed"])
                    .await
                    .is_some_and(|list| list.lines().any(|l| l.starts_with(component))),
                None => false,
            },
            #[cfg(windows)]
            Probe::MsvcTools => {
                let Some(base) = std::env::var_os("ProgramFiles(x86)") else {
                    return false;
                };
                let vswhere =
                    Path::new(&base).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
                vswhere.is_file()
                    && self
                        .quietly_succeeds(
                            &vswhere,
                            &[
                                "-products",
                                "*",
                                "-requires",
                                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                                "-property",
                                "installationPath",
                            ],
                        )
                        .await
                        .is_some_and(|p| !p.trim().is_empty())
            }
        }
    }
}

/// winget lives only as an app alias in WindowsApps, a folder the search
/// skips (its python is a Store stand-in), and an alias is a link that
/// `is_file` cannot follow: look for the link itself.
fn winget_alias() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let alias =
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\winget.exe");
    std::fs::symlink_metadata(&alias).is_ok().then_some(alias)
}

/// A command that opens no console window of its own, which a GUI app's
/// children otherwise each flash up on Windows.
fn no_window(program: &Path) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// Folders tools install into without always adding them to PATH.
fn extra_dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut dirs = Vec::new();
    if let Some(pf) = env("ProgramFiles") {
        for d in [r"LLVM\bin", r"Git\cmd", "nodejs", r"Go\bin"] {
            dirs.push(pf.join(d));
        }
    }
    if let Some(home) = env("USERPROFILE") {
        dirs.push(home.join(r".cargo\bin"));
        dirs.push(home.join(r"go\bin"));
    }
    if let Some(roaming) = env("APPDATA") {
        dirs.push(roaming.join("npm"));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        dirs.push(local.join(r"Programs\MiKTeX\miktex\bin\x64"));
    }
    dirs
}

#[derive(Debug, Serialize)]
pub struct PartStatus {
    pub name: String,
    pub present: bool,
}

#[derive(Debug, Serialize)]
pub struct PackStatus {
    pub id: String,
    pub name: String,
    pub about: String,
    pub parts: Vec<PartStatus>,
    /// One the user added (see `CustomLanguage`), which they can remove.
    pub custom: bool,
}

#[derive(Debug, Serialize)]
pub struct Packs {
    pub packs: Vec<PackStatus>,
    /// Whether Workspace can install them here (winget, on Windows).
    pub can_install: bool,
}

/// Every pack, and which of its parts are here.
#[tauri::command]
pub async fn language_packs(app: AppHandle) -> Packs {
    let search = Search::now().await;
    let mut packs = Vec::with_capacity(PACKS.len());
    for pack in PACKS {
        let mut parts = Vec::with_capacity(pack.parts.len());
        for part in pack.parts {
            parts.push(PartStatus {
                name: part.name.to_owned(),
                present: search.has(&part.probe).await,
            });
        }
        packs.push(PackStatus {
            id: pack.id.to_owned(),
            name: pack.name.to_owned(),
            about: pack.about.to_owned(),
            parts,
            custom: false,
        });
    }
    for lang in read_custom(&app) {
        let present = custom_present(&search, &lang);
        let mut about = format!(".{} files", lang.extensions.join(", ."));
        if !lang.server.is_empty() {
            about.push_str(&format!("; language server: {}", lang.server));
        }
        packs.push(PackStatus {
            parts: vec![PartStatus {
                name: lang.name.clone(),
                present,
            }],
            id: lang.id,
            name: lang.name,
            about,
            custom: true,
        });
    }
    Packs {
        packs,
        can_install: can_install(&search),
    }
}

/// winget on Windows; elsewhere apt, run as root through pkexec's prompt.
fn can_install(search: &Search) -> bool {
    if cfg!(windows) {
        search.find(&["winget"]).is_some()
    } else {
        search.find(&["pkexec"]).is_some() && search.find(&["apt-get"]).is_some()
    }
}

/// A line of an install's output, for the UI.
#[derive(Debug, Clone, Serialize)]
struct Progress {
    pack: String,
    line: String,
}

/// winget redraws progress bars with carriage returns: keep what reads as text.
fn readable(raw: &str) -> Option<String> {
    let last = raw.rsplit('\r').find(|s| !s.trim().is_empty())?.trim();
    let text = last.chars().filter(|c| c.is_alphanumeric()).count();
    (text >= 3).then(|| last.to_owned())
}

/// Install a pack's missing parts in order, telling the UI as it goes
/// (`language-pack-progress`). Parts already here are skipped. A language the
/// user added runs its own commands, once, unless its program is here.
///
/// # Errors
/// Installing is not possible here, the pack is unknown, or a step fails.
#[tauri::command]
pub async fn install_language_pack(app: AppHandle, id: String) -> Result<(), String> {
    let say = |line: String| {
        let _ = app.emit(
            "language-pack-progress",
            Progress {
                pack: id.clone(),
                line,
            },
        );
    };
    if let Some(lang) = read_custom(&app).into_iter().find(|l| l.id == id) {
        let search = Search::now().await;
        if custom_present(&search, &lang) {
            return Ok(());
        }
        if lang.install.is_empty() {
            return Err(format!(
                "{} has no install commands: install it yourself, then restart Workspace",
                lang.name
            ));
        }
        let shell: (&str, &str) = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        let exe = search
            .find(&[shell.0])
            .ok_or_else(|| format!("{} was not found to run the commands", shell.0))?;
        say(format!("Installing {}…", lang.name));
        for line in &lang.install {
            run_step(&search, &exe, shell.0, &[shell.1, line], &lang.name, &say).await?;
        }
        say(format!("{} installed.", lang.name));
        return Ok(());
    }
    if !can_install(&Search::now().await) {
        return Err(
            "Workspace installs languages with winget on Windows and apt on Ubuntu and Debian; use your package manager here"
                .to_owned(),
        );
    }
    let pack = PACKS
        .iter()
        .find(|p| p.id == id)
        .ok_or("no such language pack")?;
    for part in pack.parts {
        // Read again each time: the last step may have put this part's tools on PATH.
        let search = Search::now().await;
        if search.has(&part.probe).await {
            continue;
        }
        say(format!("Installing {}…", part.name));
        for (program, args) in part.steps {
            let found = if *program == "python" {
                search.find(PYTHON)
            } else {
                search.find(&[program])
            };
            let Some(exe) = found else {
                return Err(format!(
                    "{} needs {program}, which is not installed: install the pack it belongs to first",
                    part.name
                ));
            };
            run_step(&search, &exe, program, args, part.name, &say).await?;
        }
        say(format!("{} installed.", part.name));
    }
    Ok(())
}

/// Run one install step, passing its output to `say` line by line.
async fn run_step(
    search: &Search,
    exe: &Path,
    program: &str,
    args: &[&str],
    part: &str,
    say: &impl Fn(String),
) -> Result<(), String> {
    let mut child = search
        .command(exe)
        .args(args)
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{program} gave no output to read"));
    };
    let mut out = BufReader::new(out).lines();
    let mut err = BufReader::new(err).lines();
    let (mut out_done, mut err_done) = (false, false);
    while !(out_done && err_done) {
        tokio::select! {
            line = out.next_line(), if !out_done => match line {
                Ok(Some(l)) => { if let Some(l) = readable(&l) { say(l); } }
                _ => out_done = true,
            },
            line = err.next_line(), if !err_done => match line {
                Ok(Some(l)) => { if let Some(l) = readable(&l) { say(l); } }
                _ => err_done = true,
            },
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    // winget's "already installed" and "no newer version" are fine.
    let fine = status.success()
        || (program == "winget" && matches!(status.code(), Some(-1_978_335_189 | -1_978_335_135)));
    // pkexec's codes when its password prompt is closed or refused.
    if program == "pkexec" && matches!(status.code(), Some(126 | 127)) {
        return Err(format!(
            "{part} was not installed: the password prompt was closed"
        ));
    }
    if fine {
        Ok(())
    } else {
        Err(format!(
            "installing {part} failed: {program} exited with {}",
            status
                .code()
                .map_or_else(|| "no code".to_owned(), |c| format!("code {c}"))
        ))
    }
}

/// A language the user added in Settings → Languages: the commands that
/// install it and the language server for its files. Kept in languages.json.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomLanguage {
    pub id: String,
    pub name: String,
    /// File types, without the dot, lowercase.
    pub extensions: Vec<String>,
    /// Shell command lines (cmd on Windows, sh elsewhere), run in order.
    pub install: Vec<String>,
    /// A program whose presence means it is installed.
    pub check: String,
    /// The language server's command line; empty for none.
    pub server: String,
}

fn custom_file(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|d| d.join("languages.json"))
}

fn read_custom(app: &AppHandle) -> Vec<CustomLanguage> {
    custom_file(app)
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_custom(app: &AppHandle, list: &[CustomLanguage]) -> Result<(), String> {
    let file = custom_file(app).ok_or("no folder for Workspace's settings")?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    std::fs::write(file, text).map_err(|e| e.to_string())
}

/// Installed: its check program, or failing that its server, is found.
fn custom_present(search: &Search, lang: &CustomLanguage) -> bool {
    let program = if lang.check.is_empty() {
        lang.server.split_whitespace().next().unwrap_or_default()
    } else {
        lang.check.as_str()
    };
    !program.is_empty() && search.find(&[program]).is_some()
}

/// A language as typed, tidied and checked; its id comes from its name.
fn checked(lang: CustomLanguage) -> Result<CustomLanguage, String> {
    let name = lang.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 40 {
        return Err("Give the language a name of up to 40 characters.".to_owned());
    }
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        return Err("The name needs a letter or a digit.".to_owned());
    }
    let mut extensions: Vec<String> = Vec::new();
    for ext in &lang.extensions {
        let ext = ext.trim().trim_start_matches('.').to_lowercase();
        if ext.is_empty() {
            continue;
        }
        if ext.len() > 12 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(format!(
                "\"{ext}\" is not a file type: use letters and digits, like rb or ex."
            ));
        }
        if !extensions.contains(&ext) {
            extensions.push(ext);
        }
    }
    if extensions.is_empty() {
        return Err("Add at least one file type, like ex.".to_owned());
    }
    let install: Vec<String> = lang
        .install
        .iter()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    let check = lang.check.trim().to_owned();
    if check.split_whitespace().count() > 1 {
        return Err("The program to check for is one name, like elixir.".to_owned());
    }
    let server = lang.server.split_whitespace().collect::<Vec<_>>().join(" ");
    if check.is_empty() && server.is_empty() {
        return Err("Say which program to check for, or a language server, so Workspace can tell it is installed.".to_owned());
    }
    Ok(CustomLanguage {
        id: format!("custom-{slug}"),
        name,
        extensions,
        install,
        check,
        server,
    })
}

/// The languages the user added, for the editor to know their file types.
#[tauri::command]
pub fn custom_languages(app: AppHandle) -> Vec<CustomLanguage> {
    read_custom(&app)
}

/// Add (or replace, by name) a language, after the user confirms in a system
/// dialog the commands it will run: the page alone cannot make Workspace run
/// a program.
///
/// # Errors
/// The language is not valid, the user said no, or it could not be saved.
#[tauri::command]
pub async fn add_language(app: AppHandle, language: CustomLanguage) -> Result<(), String> {
    use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
    let lang = checked(language)?;
    let mut text = format!(
        "Add {} for .{} files?",
        lang.name,
        lang.extensions.join(", .")
    );
    if !lang.install.is_empty() {
        text.push_str("\n\nInstalling it runs:\n");
        for line in &lang.install {
            text.push_str(&format!("  {line}\n"));
        }
    }
    if !lang.server.is_empty() {
        text.push_str(&format!(
            "\nIts language server starts with:\n  {}\n",
            lang.server
        ));
    }
    text.push_str("\nOnly add commands you trust: they run with your permissions.");
    let ask = app.clone();
    let yes = tauri::async_runtime::spawn_blocking(move || {
        ask.dialog()
            .message(text)
            .title("Add a language")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Add it".to_owned(),
                "Cancel".to_owned(),
            ))
            .blocking_show()
    })
    .await
    .unwrap_or(false);
    if !yes {
        return Err("Not added.".to_owned());
    }
    let mut list = read_custom(&app);
    list.retain(|l| l.id != lang.id);
    list.push(lang);
    write_custom(&app, &list)
}

/// Forget a language the user added. What it installed stays installed.
///
/// # Errors
/// The list could not be saved.
#[tauri::command]
pub fn remove_language(app: AppHandle, id: String) -> Result<(), String> {
    let mut list = read_custom(&app);
    list.retain(|l| l.id != id);
    write_custom(&app, &list)
}

/// The language server a user-added language sets for `.ext` files in
/// `root`; None when no added language with a server covers the type.
pub fn custom_server(
    app: &AppHandle,
    root: &Path,
    ext: &str,
) -> Option<Result<std::process::Command, String>> {
    let lang = read_custom(app)
        .into_iter()
        .find(|l| !l.server.is_empty() && l.extensions.iter().any(|e| e == ext))?;
    // shortcut: split on spaces, so no argument can hold one; quote-aware parsing if a server needs it.
    let mut words = lang.server.split_whitespace();
    let program = words.next()?;
    let Some(exe) = ws_tools::find(&[program]) else {
        return Some(Err(format!(
            "{program}, the language server for {}, is not installed; install it in Settings → Languages, then restart Workspace",
            lang.name
        )));
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(words).current_dir(crate::bridge::plain(root));
    Some(Ok(cmd))
}

/// Linux packages have no setup window to choose languages in: open the
/// chooser at the first launch, once.
#[cfg(not(windows))]
pub fn offer_once(app: &AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    let marker = dir.join("languages-offered");
    if marker.exists() || std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if std::fs::write(&marker, "").is_ok() {
        if let Err(e) = open_chooser(app, false) {
            tracing::warn!("could not open the language chooser: {e}");
        }
    }
}

/// Set when this run of Workspace is only the installer's chooser.
static CHOOSER_ONLY: AtomicBool = AtomicBool::new(false);

/// Whether closing the chooser should quit: it was all this run showed.
pub fn chooser_only() -> bool {
    CHOOSER_ONLY.load(Ordering::Relaxed)
}

/// The window the installer opens. `alone` when this run is only the
/// chooser; otherwise setup found Workspace open and it shows there too.
pub fn open_chooser(app: &AppHandle, alone: bool) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("languages") {
        return window.set_focus();
    }
    if alone {
        CHOOSER_ONLY.store(true, Ordering::Relaxed);
    }
    tauri::WebviewWindowBuilder::new(
        app,
        "languages",
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("Choose languages — Workspace setup")
    .theme(Some(tauri::Theme::Dark))
    .inner_size(720.0, 760.0)
    .min_inner_size(560.0, 480.0)
    .initialization_script("window.__WORKSPACE_LANGUAGES__ = true;")
    .build()
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    // Tests may unwrap: a panic is the failure report.
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn every_pack_has_a_unique_id_and_parts_that_install() {
        let mut ids: Vec<_> = PACKS.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PACKS.len());
        for part in PACKS.iter().flat_map(|p| p.parts) {
            assert!(
                !part.steps.is_empty(),
                "{} has no way to install",
                part.name
            );
            for (program, args) in part.steps {
                if *program == "winget" {
                    assert!(args.starts_with(WINGET), "{}: winget flags", part.name);
                    assert!(args.len() > WINGET.len(), "{}: a package id", part.name);
                }
                if *program == "pkexec" {
                    let script = args.last().copied().unwrap_or_default();
                    assert!(
                        script.contains("apt-get install -y -q ") && !script.ends_with("-q "),
                        "{}: apt packages",
                        part.name
                    );
                }
            }
        }
        assert_eq!(
            PACKS[0].id, "core",
            "core comes first: the others use its Node.js"
        );
    }

    #[test]
    fn winget_is_found_as_its_app_alias() {
        // Only where Windows put the alias, as it does with App Installer.
        if let Some(alias) = winget_alias() {
            let search = Search {
                path: String::new(),
            };
            assert_eq!(search.find(&["winget"]), Some(alias));
            assert!(can_install(&search));
        }
    }

    #[test]
    fn an_added_language_is_tidied_and_checked() {
        let lang = |name: &str, exts: &[&str], check: &str, server: &str| CustomLanguage {
            id: "ignored".to_owned(),
            name: name.to_owned(),
            extensions: exts.iter().map(|e| (*e).to_owned()).collect(),
            install: vec!["  winget install Elixir  ".to_owned(), "   ".to_owned()],
            check: check.to_owned(),
            server: server.to_owned(),
        };
        let ok = checked(lang(
            " Elixir & Erlang ",
            &[".EX", "exs", "ex", " "],
            "elixir",
            "elixir-ls   --stdio",
        ))
        .unwrap();
        assert_eq!(ok.id, "custom-elixir-erlang");
        assert_eq!(ok.name, "Elixir & Erlang");
        assert_eq!(ok.extensions, ["ex", "exs"]);
        assert_eq!(ok.install, ["winget install Elixir"]);
        assert_eq!(ok.server, "elixir-ls --stdio");
        assert!(checked(lang("", &["ex"], "elixir", "")).is_err(), "a name");
        assert!(
            checked(lang("Elixir", &[], "elixir", "")).is_err(),
            "a file type"
        );
        assert!(
            checked(lang("Elixir", &["e x"], "elixir", "")).is_err(),
            "a plain file type"
        );
        assert!(
            checked(lang("Elixir", &["ex"], "", "")).is_err(),
            "something to check"
        );
        assert!(
            checked(lang("Elixir", &["ex"], "a b", "")).is_err(),
            "one program"
        );
        assert!(
            checked(lang("!!!", &["ex"], "elixir", "")).is_err(),
            "a usable id"
        );
    }

    #[test]
    fn progress_bars_are_dropped_and_text_is_kept() {
        assert_eq!(
            readable("  ██████▒▒▒  12 MB / 30 MB"),
            Some("██████▒▒▒  12 MB / 30 MB".to_owned())
        );
        assert_eq!(readable("\r   - \r   \\ "), None);
        assert_eq!(
            readable("Found Git [Git.Git] Version 2.56.1"),
            Some("Found Git [Git.Git] Version 2.56.1".to_owned())
        );
        assert_eq!(
            readable("old\rSuccessfully installed"),
            Some("Successfully installed".to_owned())
        );
    }
}
