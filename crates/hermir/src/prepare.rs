//! Making a copy ready to play: the answers to its first-run questions, and its firmware
//! placed or installed. Every step is idempotent and reported; nothing is assumed.
//!
//! First-run answers are permanent, like clicking through the wizard once. They are not a
//! session override and there is nothing to revert.
use std::path::{Path, PathBuf};

use crate::channel::flatpak::Runner;
pub use crate::config::ini::{get as ini_get, set as ini_set};
use crate::config::write_atomic;
use crate::model::{
    Entry, Exe, FirmwareFile, FirmwareInstall, FirmwareKey, FirmwareNeed, FirmwareStatus, FirstRun,
    Install, Os, PrepareStep, Prepared, StepOutcome,
};

/// Answers `install`'s first-run questions for `os`, then places `firmware` for `platform`:
/// copies into the emulator's firmware folder, or hands the matching file to its installer.
/// `firmware` is what the consumer's source holds for the platform, companions included.
pub fn prepare(
    entry: &Entry,
    os: Os,
    install: &Install,
    platform: Option<&str>,
    firmware: &[PathBuf],
    runner: &dyn Runner,
) -> Prepared {
    let mut steps = Vec::new();
    let Some(root) = install.config_root.as_deref() else {
        steps.push(PrepareStep {
            kind: "config_root".into(),
            target: PathBuf::new(),
            outcome: StepOutcome::Failed,
            note: Some("the catalog does not know where this copy keeps its config".into()),
        });
        return Prepared {
            emulator: entry.id.clone(),
            steps,
        };
    };
    if entry.launch.in_data_folder {
        let made = match root.is_dir() {
            true => Ok(StepOutcome::Present),
            false => std::fs::create_dir_all(root).map(|()| StepOutcome::Applied),
        };
        steps.push(match made {
            Ok(outcome) => step("data_folder", root, outcome, None),
            Err(e) => step(
                "data_folder",
                root,
                StepOutcome::Failed,
                Some(e.to_string()),
            ),
        });
    }
    for answer in entry.first_run.get(os).into_iter().flatten() {
        steps.push(first_run(entry, os, root, install, answer, runner));
    }
    if let (Some(fw), Some(platform)) = (&entry.firmware, platform)
        && let Some(need) = fw.platforms.get(platform)
    {
        let archive = |f: &PathBuf| {
            fw.unpack
                .as_ref()
                .is_some_and(|u| name_matches(f, &u.any_of))
        };
        if let Some(dir) = &fw.dir {
            let dir = if dir == "." {
                root.to_path_buf()
            } else {
                root.join(dir)
            };
            if fw.keys.is_empty() {
                for file in firmware.iter().filter(|f| !archive(f)) {
                    steps.push(match known_dump(need, file) {
                        Some(false) => step(
                            "firmware",
                            &dir.join(file.file_name().unwrap_or_default()),
                            StepOutcome::Failed,
                            Some("not a dump this emulator is known to start with".into()),
                        ),
                        _ => place(file, &dir),
                    });
                }
                if !need.optional && !any_match(&dir, &need.any_of) {
                    steps.push(missing(&dir, need.note.as_deref()));
                }
            } else {
                steps.extend(keys(root, &dir, &fw.keys, firmware));
            }
        }
        if let Some(u) = &fw.unpack
            && let Some(file) = firmware.iter().find(|f| archive(f))
        {
            steps.push(unpack(file, &root.join(&u.into), &u.present));
        }
        if let Some(inst) = &fw.install {
            let file = firmware.iter().find(|f| name_matches(f, &need.any_of));
            steps.push(run_installer(
                install,
                root,
                inst.done.get(os),
                inst,
                file,
                need.note.as_deref(),
                runner,
            ));
        }
    }
    Prepared {
        emulator: entry.id.clone(),
        steps,
    }
}

fn step(kind: &str, target: &Path, outcome: StepOutcome, note: Option<String>) -> PrepareStep {
    PrepareStep {
        kind: kind.into(),
        target: target.to_path_buf(),
        outcome,
        note,
    }
}

fn first_run(
    entry: &Entry,
    os: Os,
    root: &Path,
    install: &Install,
    answer: &FirstRun,
    runner: &dyn Runner,
) -> PrepareStep {
    match answer {
        FirstRun::Copy { copy, to } => {
            let dest = crate::saves::resolve(root, to);
            if dest.is_file() {
                return step("first_run", &dest, StepOutcome::Present, None);
            }
            let program = match &install.exe {
                Exe::Path(exe) => Some(exe.parent().unwrap_or(Path::new(".")).to_path_buf()),
                // A Flatpak's command is in /app/bin, which the host sees under its files.
                Exe::FlatpakRun(id) => {
                    crate::channel::flatpak::files(runner, id).map(|f| f.join("bin"))
                }
            };
            let Some(program) = program else {
                return step(
                    "first_run",
                    &dest,
                    StepOutcome::Failed,
                    Some("no program folder to copy from".into()),
                );
            };
            let src = program.join(copy);
            let copied = dest
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::copy(&src, &dest));
            match copied {
                Ok(_) => step("first_run", &dest, StepOutcome::Applied, None),
                Err(e) => step(
                    "first_run",
                    &dest,
                    StepOutcome::Failed,
                    Some(format!("copy {}: {e}", src.display())),
                ),
            }
        }
        FirstRun::Ini {
            ini,
            section,
            key,
            value,
            when_unset,
        } => {
            let path = root.join(ini);
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => {
                    return step("first_run", &path, StepOutcome::Failed, Some(e.to_string()));
                }
            };
            if *when_unset && ini_get(&text, section, key).is_some_and(|v| !v.is_empty()) {
                return step("first_run", &path, StepOutcome::Present, None);
            }
            let value = &fill(value, "{root}", &root.to_string_lossy());
            match ini_set(&text, section, key, value) {
                Err(why) => step("first_run", &path, StepOutcome::Failed, Some(why)),
                Ok(None) => step("first_run", &path, StepOutcome::Present, None),
                Ok(Some(next)) => match write_atomic(&path, next.as_bytes()) {
                    Ok(()) => step(
                        "first_run",
                        &path,
                        StepOutcome::Applied,
                        Some(format!("[{section}] {key} = {value}")),
                    ),
                    Err(e) => step("first_run", &path, StepOutcome::Failed, Some(e.to_string())),
                },
            }
        }
        FirstRun::Seed { seed, content } => {
            let path = root.join(seed);
            if path.exists() {
                return step("first_run", &path, StepOutcome::Present, None);
            }
            match write_atomic(&path, content.as_bytes()) {
                Ok(()) => step("first_run", &path, StepOutcome::Applied, None),
                Err(e) => step("first_run", &path, StepOutcome::Failed, Some(e.to_string())),
            }
        }
        FirstRun::Dir { dir } => {
            let path = root.join(dir);
            if path.is_dir() {
                return step("first_run", &path, StepOutcome::Present, None);
            }
            match std::fs::create_dir_all(&path) {
                Ok(()) => step("first_run", &path, StepOutcome::Applied, None),
                Err(e) => step("first_run", &path, StepOutcome::Failed, Some(e.to_string())),
            }
        }
        FirstRun::Defaults {
            defaults,
            set,
            when,
        } => match crate::config::defaults(entry, os, root, defaults, set, when) {
            Err(why) => step(
                "first_run",
                &root.join(defaults),
                StepOutcome::Failed,
                Some(why),
            ),
            Ok((path, None)) => step("first_run", &path, StepOutcome::Present, None),
            Ok((path, Some(text))) => match write_atomic(&path, text.as_bytes()) {
                Ok(()) => {
                    let keys: Vec<String> = set
                        .iter()
                        .map(|kv| format!("{}/{} = {}", kv.section, kv.key, kv.value))
                        .collect();
                    step(
                        "first_run",
                        &path,
                        StepOutcome::Applied,
                        Some(keys.join(", ")),
                    )
                }
                Err(e) => step("first_run", &path, StepOutcome::Failed, Some(e.to_string())),
            },
        },
    }
}

/// Whether `file` is a good dump by the need's hashes: `None` when it lists none for that name.
fn known_dump(need: &FirmwareNeed, file: &Path) -> Option<bool> {
    let name = file.file_name()?.to_string_lossy().to_ascii_lowercase();
    let good = need
        .md5
        .iter()
        .find(|(n, _)| n.to_ascii_lowercase() == name)?
        .1;
    let (_, md5) = crate::units::md5_file(file).ok()?;
    Some(good.iter().any(|g| g.eq_ignore_ascii_case(&md5)))
}

/// What `platform` needs on this copy and whether it is there: each matching file, hashed and
/// checked. `None` when the emulator needs no firmware for it.
pub fn status(entry: &Entry, os: Os, install: &Install, platform: &str) -> Option<FirmwareStatus> {
    let fw = entry.firmware.as_ref()?;
    let need = fw.platforms.get(platform)?;
    let root = install.config_root.as_deref();
    let dir = root
        .zip(fw.dir.as_ref())
        .map(|(r, d)| if d == "." { r.to_path_buf() } else { r.join(d) });
    let mut found = Vec::new();
    if let Some(dir) = &dir
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && name_matches(p, &need.any_of))
            .collect();
        files.sort();
        for path in files {
            let Ok((_, md5)) = crate::units::md5_file(&path) else {
                continue;
            };
            found.push(FirmwareFile {
                known: known_dump(need, &path),
                path,
                md5,
            });
        }
    }
    // An installer leaves its own mark; that is the firmware being there.
    let installed = root
        .zip(fw.install.as_ref().and_then(|i| i.done.get(os)))
        .is_some_and(|(r, done)| r.join(done).is_file());
    let ok = need.optional || installed || found.iter().any(|f| f.known != Some(false));
    Some(FirmwareStatus {
        platform: platform.to_string(),
        need: need.clone(),
        dir,
        found,
        ok,
    })
}

/// Copies `file` into `dir` unless a file of that name and size is there.
fn place(file: &Path, dir: &Path) -> PrepareStep {
    let Some(name) = file.file_name() else {
        return step(
            "firmware",
            file,
            StepOutcome::Failed,
            Some("not a file".into()),
        );
    };
    let dest = dir.join(name);
    let src_len = match std::fs::metadata(file) {
        Ok(m) if m.is_file() => m.len(),
        Ok(_) => {
            return step(
                "firmware",
                &dest,
                StepOutcome::Failed,
                Some("not a file".into()),
            );
        }
        Err(e) => return step("firmware", &dest, StepOutcome::Failed, Some(e.to_string())),
    };
    if std::fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() == src_len) {
        return step("firmware", &dest, StepOutcome::Present, None);
    }
    let copied = std::fs::create_dir_all(dir).and_then(|()| {
        let tmp = dest.with_extension("hermir-part");
        std::fs::copy(file, &tmp)?;
        std::fs::rename(&tmp, &dest)
    });
    match copied {
        Ok(()) => step("firmware", &dest, StepOutcome::Applied, None),
        Err(e) => step("firmware", &dest, StepOutcome::Failed, Some(e.to_string())),
    }
}

/// Each key's file copied into `dir` and the key pointed at it, in order, each file taken by
/// one key at most. A key that already names a file that is there is the player's choice, and
/// stays.
fn keys(root: &Path, dir: &Path, keys: &[FirmwareKey], firmware: &[PathBuf]) -> Vec<PrepareStep> {
    let mut steps = Vec::new();
    let mut taken: Vec<&PathBuf> = Vec::new();
    for k in keys {
        let path = root.join(&k.ini);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                steps.push(step(
                    "firmware_key",
                    &path,
                    StepOutcome::Failed,
                    Some(e.to_string()),
                ));
                continue;
            }
        };
        let named = ini_get(&text, &k.section, &k.key)
            .map(|v| v.trim().trim_matches(['\'', '"']).to_string())
            .filter(|v| !v.is_empty() && Path::new(v).is_file());
        if let Some(at) = named {
            steps.push(step(
                "firmware_key",
                Path::new(&at),
                StepOutcome::Present,
                Some(format!("[{}] {}", k.section, k.key)),
            ));
            continue;
        }
        let Some(file) = firmware
            .iter()
            .find(|f| !taken.contains(f) && name_matches(f, &k.any_of))
        else {
            if !k.optional {
                steps.push(step(
                    "firmware_key",
                    &path,
                    StepOutcome::Failed,
                    Some(format!("missing: {}", k.note.as_deref().unwrap_or(&k.key))),
                ));
            }
            continue;
        };
        taken.push(file);
        let placed = place(file, dir);
        if placed.outcome == StepOutcome::Failed {
            steps.push(placed);
            continue;
        }
        let value = fill(&k.value, "{path}", &placed.target.to_string_lossy());
        let written = match ini_set(&text, &k.section, &k.key, &value) {
            Err(why) => step("firmware_key", &path, StepOutcome::Failed, Some(why)),
            Ok(None) => step("firmware_key", &path, StepOutcome::Present, None),
            Ok(Some(next)) => match write_atomic(&path, next.as_bytes()) {
                Ok(()) => step(
                    "firmware_key",
                    &path,
                    StepOutcome::Applied,
                    Some(format!("[{}] {} = {value}", k.section, k.key)),
                ),
                Err(e) => step(
                    "firmware_key",
                    &path,
                    StepOutcome::Failed,
                    Some(e.to_string()),
                ),
            },
        };
        steps.push(placed);
        steps.push(written);
    }
    steps
}

fn missing(dir: &Path, note: Option<&str>) -> PrepareStep {
    step(
        "firmware",
        dir,
        StepOutcome::Failed,
        Some(format!("missing: {}", note.unwrap_or("firmware"))),
    )
}

/// `template` with `name` replaced by `with`. A TOML literal string (`'…'`) cannot hold a `'`,
/// so a path with one (`C:\Users\O'Brien`) makes it a basic string, escaped.
fn fill(template: &str, name: &str, with: &str) -> String {
    match template
        .strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
    {
        Some(inner) if with.contains('\'') => {
            let raw = inner.replace(name, with);
            format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
        }
        _ => template.replace(name, with),
    }
}

fn any_match(dir: &Path, patterns: &[String]) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            patterns.iter().any(|p| glob(p, &n))
        })
    })
}

fn name_matches(file: &Path, patterns: &[String]) -> bool {
    file.file_name()
        .is_some_and(|n| patterns.iter().any(|p| glob(p, &n.to_string_lossy())))
}

/// Unpacks `archive` into `into` unless something matching `present` is there already.
fn unpack(archive: &Path, into: &Path, present: &str) -> PrepareStep {
    let present = [present.to_owned()];
    if any_match(into, &present) {
        return step("firmware_unpack", into, StepOutcome::Present, None);
    }
    let staging = into.with_extension("hermir-part");
    let _ = std::fs::remove_dir_all(&staging);
    let moved = crate::channel::extract::extract_files(archive, &staging)
        .map_err(|e| e.to_string())
        .and_then(|()| move_into(&staging, into).map_err(|e| e.to_string()));
    let _ = std::fs::remove_dir_all(&staging);
    match moved {
        Ok(()) if any_match(into, &present) => {
            step("firmware_unpack", into, StepOutcome::Applied, None)
        }
        Ok(()) => step(
            "firmware_unpack",
            into,
            StepOutcome::Failed,
            Some(format!("{} holds no {}", archive.display(), present[0])),
        ),
        Err(why) => step("firmware_unpack", into, StepOutcome::Failed, Some(why)),
    }
}

fn move_into(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        std::fs::rename(e.path(), to.join(e.file_name()))?;
    }
    Ok(())
}

/// Runs the emulator's installer on `file` once; `done` existing afterwards is the verdict.
fn run_installer(
    install: &Install,
    root: &Path,
    done: Option<&str>,
    inst: &FirmwareInstall,
    file: Option<&PathBuf>,
    note: Option<&str>,
    runner: &dyn Runner,
) -> PrepareStep {
    let Some(done) = done.map(|d| root.join(d)) else {
        let why = "the catalog names no installed-firmware file on this OS".into();
        return step("firmware_install", root, StepOutcome::Skipped, Some(why));
    };
    if done.is_file() {
        return step("firmware_install", &done, StepOutcome::Present, None);
    }
    let Some(file) = file else {
        return missing(&done, note);
    };
    let file_arg = file.to_string_lossy().into_owned();
    let rendered: Vec<String> = inst
        .args
        .iter()
        .map(|a| a.replace("{file}", &file_arg))
        .collect();
    let (program, mut args) = match &install.exe {
        // The sandbox sees only the folder the file sits in, read-only.
        Exe::FlatpakRun(id) => {
            let dir = file
                .parent()
                .unwrap_or(Path::new("/"))
                .to_string_lossy()
                .into_owned();
            (
                "flatpak".to_string(),
                vec![
                    "run".to_string(),
                    format!("--filesystem={dir}:ro"),
                    id.clone(),
                ],
            )
        }
        Exe::Path(p) => (p.to_string_lossy().into_owned(), Vec::new()),
    };
    args.extend(rendered);
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    // ponytail: no timeout; RPCS3 finishes in seconds. Bound it if an installer ever hangs.
    let out = runner.run(&program, &argv);
    if done.is_file() {
        return step("firmware_install", &done, StepOutcome::Applied, None);
    }
    let last = |s: &str| {
        s.lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim().to_string())
    };
    let why = match out {
        Ok(o) => last(&o.stderr)
            .or_else(|| last(&o.stdout))
            .unwrap_or_else(|| "the installer wrote nothing".into()),
        Err(e) => e.to_string(),
    };
    step("firmware_install", &done, StepOutcome::Failed, Some(why))
}

/// `*` as any run of characters, case-insensitive: enough for firmware names and a folder
/// named with its version.
pub fn glob(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.to_ascii_lowercase(), name.to_ascii_lowercase());
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return p == n;
    }
    let mut rest = n.as_str();
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            let Some(r) = rest.strip_prefix(part) else {
                return false;
            };
            rest = r;
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            let Some(at) = rest.find(part) else {
                return false;
            };
            rest = &rest[at + part.len()..];
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::channel::flatpak::fake::FakeRunner;
    use crate::model::InstallKind;

    #[test]
    fn a_path_with_an_apostrophe_stays_one_toml_string() {
        let v = fill("'{root}/saves'", "{root}", r"C:\Users\O'Brien\melonDS");
        assert_eq!(v, r#""C:\\Users\\O'Brien\\melonDS/saves""#);
        let text = ini_set("", "Instance0", "SaveFilePath", &v)
            .unwrap()
            .unwrap();
        assert!(text.contains(&format!("SaveFilePath = {v}")));
        assert_eq!(
            fill("'{root}/saves'", "{root}", "/home/u"),
            "'/home/u/saves'"
        );
    }

    #[test]
    fn globs_match_firmware_names() {
        assert!(glob("*.bin", "SCPH39001.BIN"));
        assert!(glob("scph*.bin", "scph5501.bin"));
        assert!(!glob("scph*.bin", "rom1.bin"));
        assert!(glob("PS3UPDAT.PUP", "ps3updat.pup"));
        assert!(!glob("*.bin", "bios.bin.part"));
    }

    fn install_at(id: &str, root: &Path, exe: Exe) -> Install {
        Install {
            emulator: id.into(),
            kind: InstallKind::Flatpak,
            exe,
            version: None,
            config_root: Some(root.to_path_buf()),
        }
    }

    fn cemu(root: &Path) -> Install {
        install_at("cemu", root, Exe::FlatpakRun("info.cemu.Cemu".into()))
    }

    fn cemu_settings(graphic: &str, audio: &str, tv: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<content>\n    <check_update>false</check_update>\n    \
             <Graphic>\n        <api>{graphic}</api>\n        <VSync>1</VSync>\n    </Graphic>\n    \
             <Audio>\n        <api>{audio}</api>\n        <delay>2</delay>\n        \
             <TVDevice>{tv}</TVDevice>\n    </Audio>\n</content>\n"
        )
    }

    fn cemu_prepare(os: Os, root: &Path) -> Prepared {
        let c = Catalog::embedded().unwrap();
        prepare(
            c.get("cemu").unwrap(),
            os,
            &cemu(root),
            None,
            &[],
            &FakeRunner::default(),
        )
    }

    #[test]
    fn cemu_starts_on_vulkan_and_cubeb_on_every_os() {
        for os in [Os::Linux, Os::Windows, Os::Macos] {
            let root = tempfile::tempdir().unwrap();
            let p = cemu_prepare(os, root.path());
            let outcomes: Vec<_> = p.steps.iter().map(|s| s.outcome).collect();
            assert_eq!(
                outcomes,
                [StepOutcome::Applied, StepOutcome::Present],
                "{os}: {p:?}"
            );
            let text = std::fs::read_to_string(root.path().join("settings.xml")).unwrap();
            for want in [
                "<api>1</api>",
                "<api>3</api>",
                "<TVDevice>default</TVDevice>",
            ] {
                assert!(text.contains(want), "{os}: {text}");
            }
            // The macOS preview notice waits for a click, which no pad can give.
            let notice = text.contains("<macos_disclaimer>true</macos_disclaimer>");
            assert_eq!(notice, os == Os::Macos, "{os}: {text}");
            let again = cemu_prepare(os, root.path());
            assert!(
                again
                    .steps
                    .iter()
                    .all(|s| s.outcome == StepOutcome::Present),
                "{again:?}"
            );
        }
    }

    #[test]
    fn cemu_settings_nobody_saved_are_healed() {
        // What Cemu writes at exit after loading a bare `<content/>`: OpenGL, DirectSound, TV off.
        let broken = cemu_settings("0", "0", "");
        let healed = cemu_settings("1", "3", "default");
        for (os, before, after) in [
            (Os::Linux, broken.as_str(), healed.as_str()),
            (Os::Macos, broken.as_str(), healed.as_str()),
            (Os::Windows, broken.as_str(), healed.as_str()),
            (
                Os::Windows,
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<content/>\n",
                "",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("settings.xml");
            std::fs::write(&file, before).unwrap();
            let p = cemu_prepare(os, root.path());
            let text = std::fs::read_to_string(&file).unwrap();
            if after.is_empty() {
                for want in [
                    "<api>1</api>",
                    "<api>3</api>",
                    "<TVDevice>default</TVDevice>",
                ] {
                    assert!(text.contains(want), "{os}: {text}");
                }
            } else {
                assert_eq!(text, after, "{os}: {p:?}");
            }
        }
    }

    #[test]
    fn cemu_keeps_what_a_player_chose() {
        // Saved from Cemu's own dialog: Cubeb, the TV off, OpenGL.
        let theirs = cemu_settings("0", "3", "");
        for os in [Os::Linux, Os::Windows, Os::Macos] {
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("settings.xml");
            std::fs::write(&file, &theirs).unwrap();
            let p = cemu_prepare(os, root.path());
            assert!(
                p.steps.iter().all(|s| s.outcome == StepOutcome::Present),
                "{p:?}"
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs, "{os}");
        }
        // DirectSound is a real choice on Windows: with a TV output picked, the file is theirs.
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("settings.xml");
        let theirs = cemu_settings("0", "0", "default");
        std::fs::write(&file, &theirs).unwrap();
        cemu_prepare(Os::Windows, root.path());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
    }

    #[test]
    fn a_flatpak_copies_what_it_ships_into_its_config_and_data() {
        let c = Catalog::embedded().unwrap();
        let home = tempfile::tempdir().unwrap();
        let app = tempfile::tempdir().unwrap();
        for f in [
            "Config/Games.xml",
            "Config/Music.xml",
            "Assets/p1crosshair.bmp",
            "Assets/p2crosshair.bmp",
        ] {
            let p = app.path().join("files/bin").join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, f).unwrap();
        }
        let root = home.path().join("config/supermodel");
        let flatpak = Exe::FlatpakRun("com.supermodel3.Supermodel".into());
        let copy = install_at("supermodel", &root, flatpak);
        let runner = FakeRunner {
            location: Some(format!("{}\n", app.path().display())),
            ..Default::default()
        };
        let entry = c.get("supermodel").unwrap();
        let run = || prepare(entry, Os::Linux, &copy, Some("model3"), &[], &runner);
        let p = run();
        assert!(
            p.steps.iter().all(|s| s.outcome == StepOutcome::Applied),
            "{p:?}"
        );
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap();
        assert_eq!(read(root.join("Config/Games.xml")), "Config/Games.xml");
        let data = home.path().join("data/supermodel/Assets/p2crosshair.bmp");
        assert_eq!(read(data), "Assets/p2crosshair.bmp");
        let p = run();
        assert!(
            p.steps.iter().all(|s| s.outcome == StepOutcome::Present),
            "{p:?}"
        );
    }

    #[test]
    fn xemu_gets_each_file_where_its_settings_point() {
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let file = |n: &str| {
            let p = src.path().join(n);
            std::fs::write(&p, n).unwrap();
            p
        };
        // In any order: the boot ROM is told from the BIOS by its name.
        let given = [
            file("xbox_hdd.qcow2"),
            file("Complex_4627.bin"),
            file("mcpx_1.0.bin"),
        ];
        let copy = install_at("xemu", root.path(), Exe::FlatpakRun("app.xemu.xemu".into()));
        let run = || {
            prepare(
                c.get("xemu").unwrap(),
                Os::Linux,
                &copy,
                Some("xbox"),
                &given,
                &FakeRunner::default(),
            )
        };
        let p = run();
        assert!(
            p.steps.iter().all(|s| s.outcome == StepOutcome::Applied),
            "{p:?}"
        );
        let toml = std::fs::read_to_string(root.path().join("xemu.toml")).unwrap();
        let at = |n: &str| root.path().join("firmware").join(n);
        for (key, n) in [
            ("bootrom_path", "mcpx_1.0.bin"),
            ("flashrom_path", "Complex_4627.bin"),
            ("hdd_path", "xbox_hdd.qcow2"),
        ] {
            assert!(
                toml.contains(&format!("{key} = '{}'\n", at(n).display())),
                "{toml}"
            );
            assert!(at(n).is_file());
        }
        // Again: everything is there.
        let p = run();
        assert!(
            p.steps.iter().all(|s| s.outcome == StepOutcome::Present),
            "{p:?}"
        );
        // A disk the player chose stays theirs.
        let theirs = file("mine.qcow2");
        let text = toml.replace(
            &format!("hdd_path = '{}'", at("xbox_hdd.qcow2").display()),
            &format!("hdd_path = '{}'", theirs.display()),
        );
        std::fs::write(root.path().join("xemu.toml"), text).unwrap();
        run();
        let toml = std::fs::read_to_string(root.path().join("xemu.toml")).unwrap();
        assert!(toml.contains(&format!("hdd_path = '{}'", theirs.display())));
        // Nothing given, nothing set: each missing file is named.
        let empty = tempfile::tempdir().unwrap();
        let bare = install_at(
            "xemu",
            empty.path(),
            Exe::FlatpakRun("app.xemu.xemu".into()),
        );
        let p = prepare(
            c.get("xemu").unwrap(),
            Os::Linux,
            &bare,
            Some("xbox"),
            &[],
            &FakeRunner::default(),
        );
        let missing: Vec<_> = p
            .steps
            .iter()
            .filter(|s| s.outcome == StepOutcome::Failed)
            .collect();
        assert_eq!(missing.len(), 3, "{p:?}");
        assert!(missing[0].note.as_deref().unwrap().contains("MCPX"));
    }

    #[test]
    fn a_fresh_pcsx2_gets_its_wizard_answered_and_its_bios() {
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let bios = src.path().join("scph39001.bin");
        std::fs::write(&bios, b"bios").unwrap();
        let inst = install_at(
            "pcsx2",
            root.path(),
            Exe::FlatpakRun("net.pcsx2.PCSX2".into()),
        );
        let e = c.get("pcsx2").unwrap();
        let first = prepare(
            e,
            Os::Linux,
            &inst,
            Some("ps2"),
            std::slice::from_ref(&bios),
            &FakeRunner::default(),
        );
        assert!(
            first
                .steps
                .iter()
                .all(|s| s.outcome == StepOutcome::Applied),
            "{first:?}"
        );
        // Seeded with the settings version first: without it PCSX2 offers to reset everything.
        let ini = std::fs::read_to_string(root.path().join("inis/PCSX2.ini")).unwrap();
        assert_eq!(
            ini,
            "[UI]\nSettingsVersion = 1\nSetupWizardIncomplete = false\n"
        );
        assert!(root.path().join("bios/scph39001.bin").is_file());
        let again = prepare(
            e,
            Os::Linux,
            &inst,
            Some("ps2"),
            &[bios],
            &FakeRunner::default(),
        );
        assert!(
            again
                .steps
                .iter()
                .all(|s| s.outcome == StepOutcome::Present),
            "{again:?}"
        );
    }

    #[test]
    fn a_platform_without_its_firmware_says_what_is_missing() {
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let inst = install_at(
            "pcsx2",
            root.path(),
            Exe::FlatpakRun("net.pcsx2.PCSX2".into()),
        );
        let p = prepare(
            c.get("pcsx2").unwrap(),
            Os::Linux,
            &inst,
            Some("ps2"),
            &[],
            &FakeRunner::default(),
        );
        let miss = p.steps.iter().find(|s| s.kind == "firmware").unwrap();
        assert_eq!(miss.outcome, StepOutcome::Failed);
        assert!(miss.note.as_deref().unwrap().starts_with("missing:"));
    }

    #[test]
    fn melonds_saves_go_to_its_config_unless_the_user_chose() {
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let inst = install_at(
            "melonds",
            root.path(),
            Exe::FlatpakRun("net.kuribo64.melonDS".into()),
        );
        let e = c.get("melonds").unwrap();
        prepare(
            e,
            Os::Linux,
            &inst,
            Some("nds"),
            &[],
            &FakeRunner::default(),
        );
        let toml = std::fs::read_to_string(root.path().join("melonDS.toml")).unwrap();
        let saves = format!("SaveFilePath = '{}/saves'", root.path().display());
        assert!(toml.contains(&saves), "{toml}");
        assert!(root.path().join("saves").is_dir() && root.path().join("states").is_dir());
        let mine = "[Instance0]\nSaveFilePath = \"/mine\"\nSavestatePath = \"\"\n";
        std::fs::write(root.path().join("melonDS.toml"), mine).unwrap();
        prepare(
            e,
            Os::Linux,
            &inst,
            Some("nds"),
            &[],
            &FakeRunner::default(),
        );
        let toml = std::fs::read_to_string(root.path().join("melonDS.toml")).unwrap();
        assert!(toml.contains("SaveFilePath = \"/mine\""), "{toml}");
        assert!(
            toml.contains("/states'"),
            "an empty one is still answered: {toml}"
        );
    }

    #[test]
    fn optional_firmware_missing_is_no_failure() {
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let inst = install_at(
            "flycast",
            root.path(),
            Exe::FlatpakRun("org.flycast.Flycast".into()),
        );
        let p = prepare(
            c.get("flycast").unwrap(),
            Os::Linux,
            &inst,
            Some("dc"),
            &[],
            &FakeRunner::default(),
        );
        assert!(
            p.steps.iter().all(|s| s.outcome != StepOutcome::Failed),
            "{p:?}"
        );
    }

    #[test]
    fn eden_gets_its_keys_and_firmware_unpacked_once() {
        use std::io::Write;
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let keys = src.path().join("prod.keys");
        std::fs::write(&keys, b"master_key_00 = 00").unwrap();
        let fw = src.path().join("Firmware 16.1.0.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&fw).unwrap());
        for n in ["a.nca", "b.nca"] {
            w.start_file(n, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(n.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        let inst = install_at(
            "eden",
            root.path(),
            Exe::FlatpakRun("dev.eden_emu.eden".into()),
        );
        let e = c.get("eden").unwrap();
        let files = [keys, fw];
        let run = || {
            prepare(
                e,
                Os::Linux,
                &inst,
                Some("switch"),
                &files,
                &FakeRunner::default(),
            )
        };
        let first = run();
        assert!(
            first
                .steps
                .iter()
                .all(|s| s.outcome == StepOutcome::Applied),
            "{first:?}"
        );
        let reg = root.path().join("nand/system/Contents/registered");
        assert!(reg.join("a.nca").is_file() && reg.join("b.nca").is_file());
        assert!(root.path().join("keys/prod.keys").is_file());
        assert!(!root.path().join("keys/Firmware 16.1.0.zip").exists());
        // Firmware already there, the player's own included, is never unpacked over.
        std::fs::remove_file(reg.join("b.nca")).unwrap();
        assert!(
            run()
                .steps
                .iter()
                .all(|s| s.outcome == StepOutcome::Present),
            "{:?}",
            run()
        );
        assert!(!reg.join("b.nca").exists());
    }

    #[test]
    fn rpcs3_firmware_goes_through_its_installer_in_the_flatpak_sandbox() {
        let c = Catalog::embedded().unwrap();
        let root = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let pup = src.path().join("PS3UPDAT.PUP");
        std::fs::write(&pup, b"pup").unwrap();
        let inst = install_at(
            "rpcs3",
            root.path(),
            Exe::FlatpakRun("net.rpcs3.RPCS3".into()),
        );
        let runner = FakeRunner::default();
        let p = prepare(
            c.get("rpcs3").unwrap(),
            Os::Linux,
            &inst,
            Some("ps3"),
            std::slice::from_ref(&pup),
            &runner,
        );
        let ran = runner.calls.lock().unwrap();
        let call = ran
            .iter()
            .find(|c| c.iter().any(|a| a == "--installfw"))
            .expect("installer ran")
            .join(" ");
        assert!(call.starts_with("flatpak run --filesystem="), "{call}");
        assert!(
            call.contains(":ro net.rpcs3.RPCS3 --headless --installfw"),
            "{call}"
        );
        // The fake writes nothing, so the done file is the verdict: failed, with a reason.
        let s = p
            .steps
            .iter()
            .find(|s| s.kind == "firmware_install")
            .unwrap();
        assert_eq!(s.outcome, StepOutcome::Failed);
        std::fs::create_dir_all(root.path().join("dev_flash/vsh/etc")).unwrap();
        std::fs::write(root.path().join("dev_flash/vsh/etc/version.txt"), b"4.90").unwrap();
        let p = prepare(
            c.get("rpcs3").unwrap(),
            Os::Linux,
            &inst,
            Some("ps3"),
            &[pup],
            &runner,
        );
        let s = p
            .steps
            .iter()
            .find(|s| s.kind == "firmware_install")
            .unwrap();
        assert_eq!(s.outcome, StepOutcome::Present);
    }
}
