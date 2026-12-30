//! Flatpak is the Linux channel: `flatpak` does the fetching, hermir asks it. Behind a
//! `Runner`, so the argv is tested and the CLI runs the real thing.
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{Error, Result};
use crate::model::FlatpakInstallation;

/// How a [`Runner`]'s program went.
pub struct Output {
    /// Whether it exited with success.
    pub ok: bool,
    /// What it wrote to stdout; empty when the runner can't capture it.
    pub stdout: String,
    /// What it wrote to stderr; empty when the runner can't capture it. Shown when a step fails.
    pub stderr: String,
}

/// How hermir runs a program (`flatpak`, an emulator's own firmware installer): [`Process`]
/// runs it, a test answers instead.
pub trait Runner: Send + Sync {
    /// Runs `program` with `args`, no shell, and says how it went.
    fn run(&self, program: &str, args: &[&str]) -> Result<Output>;
}

/// Runs processes.
pub struct Process;

impl Runner for Process {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        let out = Command::new(program)
            .args(args)
            .output()
            .map_err(|e| Error::Place {
                what: program.into(),
                why: if e.kind() == std::io::ErrorKind::NotFound {
                    "not installed".into()
                } else {
                    e.to_string()
                },
            })?;
        Ok(Output {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

const FLATHUB: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";

fn check(what: &str, out: Output) -> Result<Output> {
    if out.ok {
        Ok(out)
    } else {
        let why = out
            .stderr
            .lines()
            .last()
            .unwrap_or("failed")
            .trim()
            .to_string();
        Err(Error::Place {
            what: what.into(),
            why,
        })
    }
}

fn flag(at: FlatpakInstallation) -> &'static str {
    match at {
        FlatpakInstallation::User => "--user",
        FlatpakInstallation::System => "--system",
    }
}

/// `flatpak install` into `at`, with the Flathub remote added there if it is missing.
pub fn install(runner: &dyn Runner, id: &str, at: FlatpakInstallation) -> Result<()> {
    check(
        "flatpak remote-add",
        runner.run(
            "flatpak",
            &[
                "remote-add",
                flag(at),
                "--if-not-exists",
                "flathub",
                FLATHUB,
            ],
        )?,
    )?;
    check(
        &format!("flatpak install {id}"),
        runner.run(
            "flatpak",
            &["install", flag(at), "-y", "--noninteractive", "flathub", id],
        )?,
    )?;
    Ok(())
}

pub fn update(runner: &dyn Runner, id: &str, at: FlatpakInstallation) -> Result<()> {
    check(
        &format!("flatpak update {id}"),
        runner.run(
            "flatpak",
            &["update", flag(at), "-y", "--noninteractive", id],
        )?,
    )?;
    Ok(())
}

/// `flatpak uninstall` from `at`; with `purge`, the app's data in `~/.var/app/<id>` too. An app
/// that is already gone, say through a software centre, counts as removed.
pub fn remove(runner: &dyn Runner, id: &str, at: FlatpakInstallation, purge: bool) -> Result<()> {
    let mut args = vec!["uninstall", flag(at), "-y", "--noninteractive"];
    if purge {
        args.push("--delete-data");
    }
    args.push(id);
    let out = runner.run("flatpak", &args)?;
    if !out.ok && !runner.run("flatpak", &["info", flag(at), id])?.ok {
        return Ok(());
    }
    check(&format!("flatpak uninstall {id}"), out)?;
    Ok(())
}

/// The version of `id` in `at`, when it is installed there and has one. Read from
/// `flatpak list`, whose columns have no labels: `flatpak info` translates its own.
pub fn version(runner: &dyn Runner, id: &str, at: FlatpakInstallation) -> Option<String> {
    let columns = "--columns=application,version";
    let out = runner
        .run("flatpak", &["list", flag(at), "--app", columns])
        .ok()?;
    if !out.ok {
        return None;
    }
    let mut rows = out.stdout.lines().filter_map(|l| l.split_once('\t'));
    rows.find(|(app, _)| app.trim() == id)
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The host folder that is `/app` inside `id`'s sandbox, in whichever installation has it.
pub fn files(runner: &dyn Runner, id: &str) -> Option<PathBuf> {
    let out = runner
        .run("flatpak", &["info", "--show-location", id])
        .ok()?;
    let at = out.stdout.trim();
    (out.ok && !at.is_empty()).then(|| Path::new(at).join("files"))
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// Records every argv; answers ok, with canned stdout for `info` and `info --show-location`.
    #[derive(Default)]
    pub struct FakeRunner {
        pub calls: Mutex<Vec<Vec<String>>>,
        pub version: Option<String>,
        pub location: Option<String>,
        pub fail_install: bool,
        pub fail_uninstall: bool,
        /// No app is installed: `uninstall` and `info` fail.
        pub gone: bool,
    }

    impl Runner for FakeRunner {
        fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
            let mut argv = vec![program.to_string()];
            argv.extend(args.iter().map(|s| s.to_string()));
            self.calls.lock().unwrap().push(argv);
            if args.first() == Some(&"install") && self.fail_install {
                return Ok(Output {
                    ok: false,
                    stdout: String::new(),
                    stderr: "error: No remote refs found".into(),
                });
            }
            if self.gone || self.fail_uninstall && args.first() == Some(&"uninstall") {
                return Ok(Output {
                    ok: false,
                    stdout: String::new(),
                    stderr: "error: No installed refs found".into(),
                });
            }
            let stdout = if args.get(1) == Some(&"--show-location") {
                self.location.clone().unwrap_or_default()
            } else if args.first() == Some(&"list") {
                let v = self.version.as_deref().unwrap_or_default();
                format!("org.other.App\t9\nnet.pcsx2.PCSX2\t{v}\n")
            } else {
                String::new()
            };
            Ok(Output {
                ok: true,
                stdout,
                stderr: String::new(),
            })
        }
    }

    /// Shared, so a test reads the calls after `Options` took the runner.
    impl Runner for std::sync::Arc<FakeRunner> {
        fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
            self.as_ref().run(program, args)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeRunner;
    use super::*;

    const USER: FlatpakInstallation = FlatpakInstallation::User;

    #[test]
    fn install_adds_the_remote_then_installs() {
        let r = FakeRunner::default();
        install(&r, "net.pcsx2.PCSX2", USER).unwrap();
        let calls = r.calls.lock().unwrap();
        assert_eq!(calls[0][1..4], ["remote-add", "--user", "--if-not-exists"]);
        assert_eq!(
            calls[1],
            [
                "flatpak",
                "install",
                "--user",
                "-y",
                "--noninteractive",
                "flathub",
                "net.pcsx2.PCSX2"
            ]
        );
    }

    #[test]
    fn the_system_installation_is_named_in_every_call() {
        let r = FakeRunner::default();
        let at = FlatpakInstallation::System;
        install(&r, "net.pcsx2.PCSX2", at).unwrap();
        update(&r, "net.pcsx2.PCSX2", at).unwrap();
        version(&r, "net.pcsx2.PCSX2", at);
        remove(&r, "net.pcsx2.PCSX2", at, false).unwrap();
        let calls = r.calls.lock().unwrap();
        let verbs: Vec<_> = calls.iter().map(|c| c[1].as_str()).collect();
        assert_eq!(
            verbs,
            ["remote-add", "install", "update", "list", "uninstall"]
        );
        for c in calls.iter() {
            assert_eq!(c[2], "--system", "{c:?}");
            assert!(!c.iter().any(|a| a == "--user"), "{c:?}");
        }
    }

    #[test]
    fn a_purge_deletes_the_data_too() {
        let r = FakeRunner::default();
        remove(&r, "info.cemu.Cemu", USER, false).unwrap();
        remove(&r, "info.cemu.Cemu", USER, true).unwrap();
        let calls = r.calls.lock().unwrap();
        assert_eq!(
            calls[0],
            [
                "flatpak",
                "uninstall",
                "--user",
                "-y",
                "--noninteractive",
                "info.cemu.Cemu"
            ]
        );
        assert_eq!(
            calls[1],
            [
                "flatpak",
                "uninstall",
                "--user",
                "-y",
                "--noninteractive",
                "--delete-data",
                "info.cemu.Cemu"
            ]
        );
    }

    #[test]
    fn an_app_that_is_already_gone_counts_as_removed() {
        let gone = FakeRunner {
            gone: true,
            ..Default::default()
        };
        remove(&gone, "org.ppsspp.PPSSPP", USER, true).unwrap();
        let stays = FakeRunner {
            fail_uninstall: true,
            ..Default::default()
        };
        let e = remove(&stays, "org.ppsspp.PPSSPP", USER, true).unwrap_err();
        assert!(e.to_string().contains("No installed refs"));
    }

    #[test]
    fn failure_surfaces_the_last_stderr_line() {
        let r = FakeRunner {
            fail_install: true,
            ..Default::default()
        };
        let e = install(&r, "x", USER).unwrap_err();
        assert!(e.to_string().contains("No remote refs"));
    }

    #[test]
    fn version_is_the_rows_own() {
        let r = FakeRunner {
            version: Some("2.8.2".into()),
            ..Default::default()
        };
        let app = "net.pcsx2.PCSX2";
        assert_eq!(version(&r, app, USER).as_deref(), Some("2.8.2"));
        assert_eq!(version(&r, "net.pcsx2", USER), None);
        assert_eq!(version(&FakeRunner::default(), app, USER), None);
    }
}
