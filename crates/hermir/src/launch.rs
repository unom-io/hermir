//! A copy started with a game: the catalog's launch template rendered into a [`LaunchSpec`]
//! the consumer runs its own way. hermir builds the command and never runs it (the CLI's `run`
//! does, for convenience). Every argument stays one argument; nothing is joined into a shell
//! string.
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::model::{Entry, Exe, Install, Knob, LaunchRequest, LaunchSpec, Os};

/// One argument of a template.
#[derive(Debug, PartialEq)]
pub(crate) enum Arg<'a> {
    Literal(&'a str),
    File,
    Fullscreen(&'a str),
    Platform,
    Core,
}

/// `arg` as the template grammar reads it, or why it is not one.
pub(crate) fn parse(arg: &str) -> Result<Arg<'_>, String> {
    let Some(inner) = arg.strip_prefix('{').and_then(|r| r.strip_suffix('}')) else {
        if arg.contains(['{', '}']) {
            return Err(format!(
                "{arg:?}: a placeholder is a whole argument of its own"
            ));
        }
        return Ok(Arg::Literal(arg));
    };
    match inner {
        "file" => Ok(Arg::File),
        "platform" => Ok(Arg::Platform),
        "core" => Ok(Arg::Core),
        _ => match inner.split_once(':') {
            // Everything after the first colon: Flycast's `window:fullscreen=yes` keeps its own.
            Some(("fullscreen", flag)) if !flag.is_empty() => Ok(Arg::Fullscreen(flag)),
            _ => Err(format!("{arg:?} is not a placeholder hermir knows")),
        },
    }
}

/// The command that starts `install` with `req`.
pub(crate) fn launch(
    entry: &Entry,
    os: Os,
    install: &Install,
    req: &LaunchRequest,
    profile: Option<&std::path::Path>,
) -> Result<LaunchSpec, String> {
    let fullscreen = req
        .fullscreen
        .or_else(|| req.patch.as_ref()?.video?.fullscreen)
        .unwrap_or(false);
    let file = match &req.file {
        Some(f) => Some(
            f.to_str()
                .ok_or_else(|| format!("{}: the path is not UTF-8", f.display()))?,
        ),
        None => None,
    };
    let mut args = Vec::new();
    let mut missing_core = None;
    // The profile's flag first: the emulator reads its settings from there.
    if let Some(dir) = profile {
        let p = entry
            .profile
            .as_ref()
            .ok_or_else(|| format!("{} has no profiles", entry.id))?;
        let dir = dir
            .to_str()
            .ok_or_else(|| format!("{}: the path is not UTF-8", dir.display()))?;
        args.extend(p.args.iter().map(|a| a.replace("{profile}", dir)));
    }
    for a in &entry.launch.args {
        match parse(a)? {
            Arg::Fullscreen(flag) => {
                if fullscreen {
                    args.push(flag.to_string());
                }
            }
            // Without a game only the fullscreen flags stay: the emulator opens on its own.
            _ if file.is_none() => {}
            Arg::Literal(l) => args.push(l.to_string()),
            Arg::File => args.push(file.unwrap_or_default().to_string()),
            Arg::Platform => args.push(
                req.platform
                    .clone()
                    .ok_or("the launch needs the game's platform")?,
            ),
            Arg::Core => {
                let (name, path) = core(entry, os, install, req)?;
                missing_core = (!path.is_file()).then_some(name);
                args.push(path.to_string_lossy().into_owned());
            }
        }
    }
    let mut sandbox = Vec::new();
    let mut env = BTreeMap::new();
    // A Flatpak reads only what it was granted: the game's folder, and the folders it scans
    // for add-ons, for this run.
    if let (Exe::FlatpakRun(_), Some(f)) = (&install.exe, &req.file)
        && let Some(dir) = f.parent().filter(|d| !d.as_os_str().is_empty())
    {
        sandbox.push(format!("--filesystem={}", dir.display()));
    }
    if let Exe::FlatpakRun(_) = &install.exe {
        for dir in crate::content::scanned_dirs(entry, os, install) {
            sandbox.push(format!("--filesystem={dir}:ro"));
        }
        // X11 stays withheld while the app may use Wayland, whatever its fallback-x11 says.
        if entry.launch.x11 {
            sandbox.extend(["--socket=x11".to_string(), "--nosocket=wayland".to_string()]);
        }
    }
    // The sound to a device on Linux whatever the emulator's settings say: Pulse, and
    // PipeWire's Pulse server, play a client's streams to PULSE_SINK. A Flatpak gets it inside.
    if os == Os::Linux
        && let Some(sink) = req
            .patch
            .as_ref()
            .and_then(|p| p.audio.as_ref()?.device.as_deref())
            .filter(|d| *d != "default")
    {
        match install.exe {
            Exe::FlatpakRun(_) => sandbox.push(format!("--env=PULSE_SINK={sink}")),
            _ => {
                env.insert("PULSE_SINK".to_string(), sink.to_string());
            }
        }
    }
    // Off Windows every adapter binds a pad's buttons by position; SDL 2 reports a Nintendo
    // pad's by label unless told. A streamed or exec'd window can lack focus, which stops
    // SDL's pad events otherwise.
    if os != Os::Windows {
        for (k, v) in [
            ("SDL_GAMECONTROLLER_USE_BUTTON_LABELS", "0"),
            ("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1"),
        ] {
            match install.exe {
                Exe::FlatpakRun(_) => sandbox.push(format!("--env={k}={v}")),
                _ => {
                    env.insert(k.to_string(), v.to_string());
                }
            }
        }
    }
    // A Mac copy starts in its own folder: Supermodel's Mac build reads everything relative to
    // it, and shadPS4 looks there for its portable folder.
    let cwd = match &install.exe {
        _ if entry.launch.in_data_folder => install.config_root.clone(),
        Exe::Path(p) if os == Os::Macos => crate::detect::dir_of(os, p),
        _ => None,
    };
    Ok(LaunchSpec {
        exe: install.exe.clone(),
        args,
        env,
        cwd,
        sandbox,
        missing_core,
    })
}

/// RetroArch's core for the request, named, or the platform's default from the catalog, and the
/// path RetroArch loads it from (`<config root>/cores/<core>_libretro.<so|dll|dylib>`), whether
/// or not it is there.
fn core(
    entry: &Entry,
    os: Os,
    install: &Install,
    req: &LaunchRequest,
) -> Result<(String, PathBuf), String> {
    let name = match (&req.core, &req.platform) {
        (Some(c), _) => c.clone(),
        (None, Some(p)) => entry
            .launch
            .cores
            .get(p)
            .cloned()
            .ok_or_else(|| format!("{} has no default core for {p}; name one", entry.id))?,
        (None, None) => return Err("the launch needs a core, or the game's platform".into()),
    };
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("{name:?} is not a core name"));
    }
    let root = install
        .config_root
        .as_deref()
        .ok_or("RetroArch's config root is unknown")?;
    let ext = match os {
        Os::Windows => "dll",
        Os::Macos => "dylib",
        Os::Linux => "so",
    };
    let path = root.join("cores").join(format!("{name}_libretro.{ext}"));
    Ok((name, path))
}

/// What the catalog's launch data must hold: arguments the grammar reads, `{core}` only with
/// cores to choose from, and a launch-only knob only where the template has its flag.
pub(crate) fn validate(entry: &Entry) -> Result<(), String> {
    let mut has_fullscreen = false;
    for a in &entry.launch.args {
        match parse(a)? {
            Arg::Fullscreen(_) => has_fullscreen = true,
            Arg::Core if entry.launch.cores.is_empty() => {
                return Err("{core} needs `cores` to choose from".into());
            }
            _ => {}
        }
    }
    if let Some(p) = &entry.profile {
        if !p.args.iter().any(|a| a.contains("{profile}")) {
            return Err("profile.args never name {profile}".into());
        }
        if let Some(a) = p
            .args
            .iter()
            .find(|a| a.replace("{profile}", "").contains(['{', '}']))
        {
            return Err(format!(
                "profile.args: {a:?} holds a placeholder other than {{profile}}"
            ));
        }
        let names = entry.config.as_ref().map(|c| &c.files);
        for (name, rel) in &p.files {
            if !names.is_some_and(|f| f.contains_key(name)) {
                return Err(format!(
                    "profile.files names {name}, which config.files does not"
                ));
            }
            if rel.is_empty()
                || !crate::channel::extract::is_safe_relative(std::path::Path::new(rel))
            {
                return Err(format!(
                    "profile.files: {rel} is not a path under the profile"
                ));
            }
        }
    }
    for (knob, k) in entry.config.iter().flat_map(|c| &c.knobs) {
        if let Knob::Launch { .. } = k {
            if knob != "video.fullscreen" {
                return Err(format!(
                    "{knob} cannot be set at launch; only video.fullscreen"
                ));
            }
            if !has_fullscreen {
                return Err(format!(
                    "{knob} is set at launch, and the template has no {{fullscreen:…}}"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::model::{InstallKind, Patch, Video};
    use std::path::Path;

    fn flatpak(id: &str, app: &str, root: &Path) -> Install {
        Install {
            emulator: id.into(),
            kind: InstallKind::Flatpak,
            exe: Exe::FlatpakRun(app.into()),
            version: None,
            config_root: Some(root.to_path_buf()),
        }
    }

    fn game(path: &str, fullscreen: Option<bool>) -> LaunchRequest {
        LaunchRequest {
            file: Some(PathBuf::from(path)),
            fullscreen,
            ..Default::default()
        }
    }

    #[test]
    fn a_device_asked_for_reaches_the_sound_server_on_linux() {
        let c = Catalog::embedded().unwrap();
        let entry = c.get("dolphin").unwrap();
        let root = Path::new("/r");
        let req = LaunchRequest {
            patch: Some(Patch {
                audio: Some(crate::model::Audio {
                    device: Some("hermir_sink".into()),
                    latency_ms: None,
                }),
                ..Default::default()
            }),
            ..LaunchRequest::default()
        };
        let copy = flatpak("dolphin", "org.DolphinEmu.dolphin-emu", root);
        let spec = launch(entry, Os::Linux, &copy, &req, None).unwrap();
        assert!(
            spec.sandbox
                .contains(&"--env=PULSE_SINK=hermir_sink".to_string())
        );
        assert!(spec.env.is_empty());
        let native = Install {
            exe: Exe::Path("/usr/bin/dolphin-emu".into()),
            kind: InstallKind::Native,
            ..copy.clone()
        };
        let spec = launch(entry, Os::Linux, &native, &req, None).unwrap();
        assert_eq!(
            spec.env.get("PULSE_SINK").map(String::as_str),
            Some("hermir_sink")
        );
        let spec = launch(entry, Os::Windows, &native, &req, None).unwrap();
        assert!(spec.env.is_empty());
    }

    /// A Mac copy starts in the folder holding its app, with SDL's pad hints and no Pulse sink.
    #[test]
    fn a_mac_copy_starts_beside_its_app() {
        let c = Catalog::embedded().unwrap();
        let entry = c.get("supermodel").unwrap();
        let copy = Install {
            emulator: "supermodel".into(),
            kind: InstallKind::Managed,
            exe: Exe::Path("/p/supermodel/app/supermodel".into()),
            version: None,
            config_root: Some("/p/supermodel/app".into()),
        };
        let spec = launch(entry, Os::Macos, &copy, &game("/g/a.zip", None), None).unwrap();
        assert_eq!(spec.cwd.as_deref(), Some(Path::new("/p/supermodel/app")));
        assert_eq!(
            spec.env
                .get("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS")
                .map(String::as_str),
            Some("1")
        );
        let app = Install {
            exe: Exe::Path("/Applications/Dolphin.app/Contents/MacOS/Dolphin".into()),
            ..copy
        };
        let spec = launch(
            c.get("dolphin").unwrap(),
            Os::Macos,
            &app,
            &LaunchRequest::default(),
            None,
        );
        assert_eq!(
            spec.unwrap().cwd.as_deref(),
            Some(Path::new("/Applications"))
        );
    }

    /// KytyPS5 writes its saves and shader cache into the folder it starts in: its data folder,
    /// not the copy's. The touchpad is on Back as well as on a real touchpad, and the game hears 4K.
    #[test]
    fn a_ps5_game_starts_kytyps5_in_its_data_folder_with_the_touchpad_on_back() {
        let c = Catalog::embedded().unwrap();
        let kyty = Install {
            emulator: "kytyps5".into(),
            kind: InstallKind::Managed,
            exe: Exe::Path("/p/kytyps5/app/kyty_emulator".into()),
            version: None,
            config_root: Some("/home/u/.local/share/KytyPS5".into()),
        };
        let eboot = "/roms/ps5/ASTRO BOT [PPSA01234]/eboot.bin";
        let req = LaunchRequest {
            fullscreen: Some(true),
            ..game(eboot, None)
        };
        let spec = launch(c.get("kytyps5").unwrap(), Os::Linux, &kyty, &req, None).unwrap();
        let data = Path::new("/home/u/.local/share/KytyPS5");
        assert_eq!(spec.cwd.as_deref(), Some(data));
        assert_eq!(
            spec.args[..6],
            [
                "--fullscreen",
                "--screen-width",
                "3840",
                "--screen-height",
                "2160",
                "--shader-cache"
            ]
        );
        assert_eq!(spec.args[spec.args.len() - 2..], ["--game", eboot]);
        let keymap: Vec<&str> = (spec.args.windows(2))
            .filter(|w| w[0] == "--keymap")
            .map(|w| w[1].as_str())
            .collect();
        assert!(keymap.contains(&"Pad:TouchPad=Touchpad"), "{keymap:?}");
        assert!(keymap.contains(&"Pad:TouchPadRight=Back"), "{keymap:?}");
        // One Pad: entry drops all of KytyPS5's defaults: every button is spelled out.
        assert_eq!(keymap.len(), 17, "{keymap:?}");
        let windowed = launch(
            c.get("kytyps5").unwrap(),
            Os::Linux,
            &kyty,
            &game(eboot, None),
            None,
        );
        assert_eq!(windowed.unwrap().args[0], "--screen-width");
    }

    #[test]
    fn the_grammar_reads_whole_placeholders_only() {
        assert_eq!(parse("-batch"), Ok(Arg::Literal("-batch")));
        assert_eq!(parse("{file}"), Ok(Arg::File));
        assert_eq!(
            parse("{fullscreen:window:fullscreen=yes}"),
            Ok(Arg::Fullscreen("window:fullscreen=yes"))
        );
        assert!(parse("--rom={file}").is_err());
        assert!(parse("{fullscreen}").is_err());
        assert!(parse("{nope}").is_err());
    }

    #[test]
    fn every_entry_renders_for_a_game_and_for_none() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        for e in c.entries() {
            validate(e).unwrap_or_else(|why| panic!("{}: {why}", e.id));
            let copy = flatpak(&e.id, "x.y.Z", tmp.path());
            let req = LaunchRequest {
                file: Some(PathBuf::from("/games/a game.iso")),
                platform: e.platforms.first().cloned(),
                fullscreen: Some(true),
                ..Default::default()
            };
            let spec = launch(e, Os::Linux, &copy, &req, None).unwrap();
            assert!(
                spec.args.iter().any(|a| a == "/games/a game.iso"),
                "{}: {:?}",
                e.id,
                spec.args
            );
            // The temp dir holds no core.
            assert_eq!(spec.missing_core.is_some(), e.id == "retroarch", "{}", e.id);
            let alone = launch(e, Os::Linux, &copy, &LaunchRequest::default(), None).unwrap();
            assert!(alone.args.is_empty(), "{}: {:?}", e.id, alone.args);
        }
    }

    #[test]
    fn a_flatpak_eden_reads_the_folders_it_scans_for_add_ons() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data/eden");
        let ini = crate::config::resolve(&root, "{config}/qt-config.ini");
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        std::fs::write(
            &ini,
            "[UI]\nPaths\\external_content_dirs\\1\\path=\"/games, all/Zelda/update\"\nPaths\\external_content_dirs\\size=1\n",
        )
        .unwrap();
        let copy = flatpak("eden", "dev.eden_emu.eden", &root);
        let req = game("/games/Zelda/base/Zelda.nsp", None);
        let spec = launch(c.get("eden").unwrap(), Os::Linux, &copy, &req, None).unwrap();
        assert!(
            spec.sandbox
                .contains(&"--filesystem=/games, all/Zelda/update:ro".to_string()),
            "{:?}",
            spec.sandbox
        );
    }

    #[test]
    fn a_glx_flatpak_runs_on_x11_and_never_on_wayland() {
        let c = Catalog::embedded().unwrap();
        let e = c.get("supermodel").unwrap();
        let copy = flatpak("supermodel", "com.supermodel3.Supermodel", Path::new("/r"));
        let spec = launch(
            e,
            Os::Linux,
            &copy,
            &game("/roms/model3/scud.zip", None),
            None,
        )
        .unwrap();
        let x11 = ["--socket=x11", "--nosocket=wayland"].map(String::from);
        assert!(
            x11.iter().all(|a| spec.sandbox.contains(a)),
            "{:?}",
            spec.sandbox
        );
        // Opened without a game too.
        let spec = launch(e, Os::Linux, &copy, &LaunchRequest::default(), None).unwrap();
        assert!(
            x11.iter().all(|a| spec.sandbox.contains(a)),
            "{:?}",
            spec.sandbox
        );
        // A copy outside a sandbox already reaches X11.
        let native = Install {
            exe: Exe::Path("/usr/bin/supermodel".into()),
            kind: InstallKind::Native,
            ..copy
        };
        let spec = launch(
            e,
            Os::Linux,
            &native,
            &game("/roms/model3/scud.zip", None),
            None,
        )
        .unwrap();
        assert!(
            !spec.sandbox.iter().any(|a| a.contains("x11")),
            "{:?}",
            spec.sandbox
        );
    }

    #[test]
    fn pcsx2_starts_the_game_in_batch_mode_and_fullscreen_when_asked() {
        let c = Catalog::embedded().unwrap();
        let e = c.get("pcsx2").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let copy = flatpak("pcsx2", "net.pcsx2.PCSX2", tmp.path());
        let spec = launch(
            e,
            Os::Linux,
            &copy,
            &game("/roms/ps2/Game.iso", Some(true)),
            None,
        )
        .unwrap();
        assert_eq!(
            spec.args,
            [
                "-batch",
                "-nogui",
                "-fullscreen",
                "--",
                "/roms/ps2/Game.iso"
            ]
        );
        // SDL is told to report pads by position and to read them without focus.
        let sdl = [
            "--env=SDL_GAMECONTROLLER_USE_BUTTON_LABELS=0",
            "--env=SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1",
        ];
        assert_eq!(spec.sandbox, ["--filesystem=/roms/ps2", sdl[0], sdl[1]]);
        assert_eq!(
            spec.argv(),
            [
                "flatpak",
                "run",
                "--filesystem=/roms/ps2",
                sdl[0],
                sdl[1],
                "net.pcsx2.PCSX2",
                "-batch",
                "-nogui",
                "-fullscreen",
                "--",
                "/roms/ps2/Game.iso"
            ]
        );
        // Fullscreen from the session's patch when the request does not say.
        let req = LaunchRequest {
            patch: Some(Patch {
                video: Some(Video {
                    fullscreen: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..game("/roms/ps2/Game.iso", None)
        };
        let spec = launch(e, Os::Linux, &copy, &req, None).unwrap();
        assert!(!spec.args.iter().any(|a| a == "-fullscreen"));
    }

    #[test]
    fn retroarch_loads_the_platforms_core_or_the_one_named() {
        let c = Catalog::embedded().unwrap();
        let e = c.get("retroarch").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cores = tmp.path().join("cores");
        std::fs::create_dir_all(&cores).unwrap();
        std::fs::write(cores.join("snes9x_libretro.so"), b"").unwrap();
        std::fs::write(cores.join("bsnes_libretro.so"), b"").unwrap();
        let copy = flatpak("retroarch", "org.libretro.RetroArch", tmp.path());
        let req = LaunchRequest {
            platform: Some("snes".into()),
            ..game("/roms/snes/Game.sfc", None)
        };
        let spec = launch(e, Os::Linux, &copy, &req, None).unwrap();
        let core = cores.join("snes9x_libretro.so");
        assert_eq!(
            spec.args,
            ["-L", core.to_str().unwrap(), "/roms/snes/Game.sfc"]
        );
        assert_eq!(spec.missing_core, None);
        let named = LaunchRequest {
            core: Some("bsnes".into()),
            ..req.clone()
        };
        let spec = launch(e, Os::Linux, &copy, &named, None).unwrap();
        assert!(spec.args[1].ends_with("bsnes_libretro.so"));
        let missing = LaunchRequest {
            core: Some("mesen".into()),
            ..req
        };
        let spec = launch(e, Os::Linux, &copy, &missing, None).unwrap();
        assert_eq!(spec.missing_core.as_deref(), Some("mesen"));
        assert!(std::path::Path::new(&spec.args[1]).ends_with("cores/mesen_libretro.so"));
        let no_platform = game("/roms/snes/Game.sfc", None);
        assert!(launch(e, Os::Linux, &copy, &no_platform, None).is_err());
    }

    #[test]
    fn a_path_copy_gets_no_sandbox_grant() {
        let c = Catalog::embedded().unwrap();
        let e = c.get("dolphin").unwrap();
        let copy = Install {
            emulator: "dolphin".into(),
            kind: InstallKind::Managed,
            exe: Exe::Path(PathBuf::from("C:\\hermir\\dolphin\\app\\Dolphin.exe")),
            version: None,
            config_root: None,
        };
        let spec = launch(
            e,
            Os::Windows,
            &copy,
            &game("D:\\Games\\Metroid.rvz", None),
            None,
        )
        .unwrap();
        assert!(spec.sandbox.is_empty());
        assert_eq!(spec.argv()[0], "C:\\hermir\\dolphin\\app\\Dolphin.exe");
    }
}
