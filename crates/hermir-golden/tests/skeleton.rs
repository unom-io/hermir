//! RetroArch's Flatpak and the config file it starts from, `fixtures/retroarch/skeleton.cfg`.
//! RetroArch reads that only while it has no config file of its own.
use std::path::{Path, PathBuf};

use hermir::{
    Exe, Hermir, Install, InstallKind, Options, Os, Output, Patch, PrepareStep, Runner,
    StepOutcome, Video,
};
use hermir_golden::check::Home;

const SKELETON: &str = include_str!("../../../fixtures/retroarch/skeleton.cfg");
const APP: &str = "org.libretro.RetroArch";

/// `flatpak info --show-location` answered with a deployment.
struct Flatpak(PathBuf);

impl Runner for Flatpak {
    fn run(&self, program: &str, args: &[&str]) -> hermir::Result<Output> {
        assert_eq!(program, "flatpak");
        assert_eq!(args, ["info", "--show-location", APP]);
        Ok(Output {
            ok: true,
            stdout: format!("{}\n", self.0.display()),
            stderr: String::new(),
        })
    }
}

/// A home with RetroArch's Flatpak on it, no config file yet, and what the Flatpak ships.
struct Machine {
    _tmp: tempfile::TempDir,
    h: Hermir,
    copy: Install,
}

impl Machine {
    /// `ships`: the deployment has its skeleton and the folders that names.
    fn new(ships: bool) -> Machine {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let deployed = tmp.path().join("deploy");
        if ships {
            write(&deployed.join("files/etc/retroarch.cfg"), SKELETON);
            for (_, dir) in shipped() {
                let dir = dir.strip_prefix("/app/").unwrap();
                write(&deployed.join("files").join(dir).join("a-file"), "");
            }
            let shipped = deployed.join("files/share/libretro");
            write(&shipped.join("info/snes9x_libretro.info"), "");
            write(&shipped.join("overlays/gamepads/flat/retropad.cfg"), "");
        }
        let root = home.join(".var/app").join(APP).join("config/retroarch");
        let h = Hermir::open(Options {
            prefix: Some(tmp.path().join("prefix")),
            os: Some(Os::Linux),
            env: Some(Box::new(Home(home, Os::Linux))),
            runner: Box::new(Flatpak(deployed)),
            ..Default::default()
        })
        .unwrap();
        let exe = Exe::FlatpakRun(APP.into());
        let copy = Install::new("retroarch", InstallKind::Flatpak, exe, Some(root));
        Machine { _tmp: tmp, h, copy }
    }

    fn root(&self) -> &Path {
        self.copy.config_root.as_deref().unwrap()
    }

    fn cfg(&self) -> PathBuf {
        self.root().join("retroarch.cfg")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.cfg()).unwrap()
    }

    /// Fullscreen on: one key, which the skeleton does not have.
    fn apply(&self) {
        let ra = self.h.emulator("retroarch").unwrap();
        let done = ra.apply(&self.copy, &fullscreen()).unwrap();
        assert!(!done.failed(), "{done:?}");
    }

    fn revert(&self) -> Vec<PrepareStep> {
        self.h.emulator("retroarch").unwrap().revert(false).unwrap()
    }
}

fn fullscreen() -> Patch {
    Patch {
        video: Some(Video {
            fullscreen: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn write(at: &Path, text: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

/// Each key the skeleton gives a folder, and the folder.
fn shipped() -> Vec<(&'static str, &'static str)> {
    let set = SKELETON.lines().filter_map(|l| l.split_once(" = "));
    set.map(|(key, value)| (key, value.trim_matches('"')))
        .filter(|(_, value)| value.starts_with("/app/"))
        .collect()
}

#[test]
fn a_config_hermir_makes_starts_from_what_the_flatpak_ships() {
    let m = Machine::new(true);
    m.apply();
    assert_eq!(m.text(), format!("{SKELETON}video_fullscreen = \"true\"\n"));
    // The session over, there is no file again, and RetroArch makes its own the same way.
    assert_eq!(m.revert()[0].outcome, StepOutcome::Applied);
    assert!(!m.root().exists());
    assert!(m.revert().is_empty());
}

#[test]
fn a_profile_made_before_the_first_start_has_the_shipped_folders_too() {
    let m = Machine::new(true);
    let ra = m.h.emulator("retroarch").unwrap();
    let profile = ra.profile(&m.copy, "stream").unwrap();
    profile.apply(&fullscreen()).unwrap();
    let text = std::fs::read_to_string(profile.dir().join("retroarch.cfg")).unwrap();
    assert!(text.starts_with(SKELETON), "{text}");
    assert!(!m.cfg().exists());
}

#[test]
fn a_flatpak_that_ships_no_skeleton_gets_the_keys_alone() {
    let m = Machine::new(false);
    m.apply();
    assert_eq!(m.text(), "video_fullscreen = \"true\"\n");
    m.revert();
    assert!(!m.cfg().exists());
}

/// Each key of the skeleton that RetroArch 1.22.2 saves, and the folder under the config root it
/// saves there when it started without the skeleton (`frontend/drivers/platform_unix.c`).
const BUILT_IN: [(&str, &str); 9] = [
    ("assets_directory", "assets"),
    ("content_database_path", "database/rdb"),
    ("cheat_database_path", "cheats"),
    ("libretro_info_path", "cores"),
    ("joypad_autoconfig_dir", "autoconfig"),
    ("video_filter_dir", "filters/video"),
    ("audio_filter_dir", "filters/audio"),
    ("video_shader_dir", "shaders"),
    ("overlay_directory", "overlays"),
];

/// `text` with `key` holding `value`, by a reader that is not hermir's.
fn with(text: &str, key: &str, value: &str) -> String {
    let start = format!("{key} = ");
    assert_eq!(text.lines().filter(|l| l.starts_with(&start)).count(), 1);
    let line = |l: &str| match l.starts_with(&start) {
        true => format!("{start}\"{value}\"\n"),
        false => format!("{l}\n"),
    };
    text.lines().map(line).collect()
}

/// What RetroArch wrote on its first start with the skeleton, from the newest Linux fixture.
fn saved_by_retroarch() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let all = hermir_golden::fixture::discover(&root).unwrap();
    let mut ours = all.iter().rev();
    let fx = ours.find(|f| f.meta.emulator == "retroarch" && f.meta.os == Os::Linux);
    std::fs::read_to_string(fx.unwrap().dir.join("before/retroarch.cfg")).unwrap()
}

/// The same file saved by a RetroArch that started without the skeleton, and the folders it
/// makes at every start.
fn made_without_the_skeleton(m: &Machine) -> String {
    let mut text = saved_by_retroarch();
    for (key, dir) in BUILT_IN {
        text = with(
            &text,
            key,
            &format!("~/.var/app/{APP}/config/retroarch/{dir}"),
        );
        std::fs::create_dir_all(m.root().join(dir)).unwrap();
    }
    std::fs::create_dir_all(m.root().join("overlays/keyboards")).unwrap();
    write(&m.cfg(), &text);
    text
}

fn prepare(m: &Machine) -> Vec<StepOutcome> {
    let ra = m.h.emulator("retroarch").unwrap();
    let done = ra.prepare(&m.copy, None, &[]).unwrap();
    done.steps.iter().map(|s| s.outcome).collect()
}

#[test]
fn a_config_made_without_the_skeleton_gets_the_shipped_folders_back() {
    let m = Machine::new(true);
    made_without_the_skeleton(&m);
    assert_eq!(prepare(&m), [StepOutcome::Applied]);
    // Every folder as RetroArch saves it after a start from the skeleton, and nothing else.
    let restored = m.text();
    assert_eq!(restored, saved_by_retroarch());
    assert_eq!(prepare(&m), [StepOutcome::Present]);
    // A session on top of it goes, the folders stay.
    m.apply();
    assert_ne!(m.text(), restored);
    m.revert();
    assert_eq!(m.text(), restored);
}

#[test]
fn a_folder_the_player_filled_or_keeps_elsewhere_is_left_alone() {
    let m = Machine::new(true);
    let text = made_without_the_skeleton(&m);
    write(&m.root().join("shaders/mine/crt.slangp"), "");
    let elsewhere = "/run/media/not-connected/overlays";
    let text = with(&text, "overlay_directory", elsewhere);
    let text = with(&text, "assets_directory", "default");
    write(&m.cfg(), &text);
    prepare(&m);
    let mut want = text.clone();
    for (key, dir) in shipped() {
        let theirs = ["video_shader_dir", "overlay_directory", "assets_directory"];
        if !theirs.contains(&key) && BUILT_IN.iter().any(|(k, _)| *k == key) {
            want = with(&want, key, dir);
        }
    }
    assert_eq!(m.text(), want);
}

/// Without the skeleton RetroArch looks for core info in the cores folder, where cores are.
#[test]
fn core_info_leaves_the_cores_folder_to_the_cores() {
    let m = Machine::new(true);
    made_without_the_skeleton(&m);
    write(&m.root().join("cores/snes9x_libretro.so"), "");
    assert_eq!(prepare(&m), [StepOutcome::Applied]);
    let cores = format!("libretro_directory = \"~/.var/app/{APP}/config/retroarch/cores\"\n");
    assert!(m.text().contains(&cores));
    let info = "libretro_info_path = \"/app/share/libretro/info\"\n";
    assert!(m.text().contains(info));
    assert_eq!(m.text(), saved_by_retroarch());
}

#[test]
fn a_core_info_folder_of_its_own_with_a_file_stays() {
    let m = Machine::new(true);
    let text = made_without_the_skeleton(&m);
    let theirs = format!("~/.var/app/{APP}/config/retroarch/info");
    write(&m.cfg(), &with(&text, "libretro_info_path", &theirs));
    write(&m.root().join("info/mine_libretro.txt"), "");
    prepare(&m);
    let want = with(&saved_by_retroarch(), "libretro_info_path", &theirs);
    assert_eq!(m.text(), want);
}

/// Two keys on one folder say nothing about whose files are in it; their kind does.
#[test]
fn a_shared_folder_stays_while_it_holds_what_the_shipped_one_does() {
    let m = Machine::new(true);
    let text = made_without_the_skeleton(&m);
    let folder = |dir: &str| format!("~/.var/app/{APP}/config/retroarch/{dir}");
    let keyboards = |text: &str| with(text, "osk_overlay_directory", &folder("overlays"));
    write(&m.cfg(), &keyboards(&text));
    write(&m.root().join("overlays/mine.cfg"), "");
    write(&m.root().join("cores/snes9x_libretro.so"), "");
    write(&m.root().join("cores/mine_libretro.info"), "");
    prepare(&m);
    let want = keyboards(&saved_by_retroarch());
    let want = with(&want, "overlay_directory", &folder("overlays"));
    let want = with(&want, "libretro_info_path", &folder("cores"));
    assert_eq!(m.text(), want);
}

#[test]
fn a_config_is_left_as_it_is_without_a_skeleton_to_restore_from() {
    let m = Machine::new(false);
    let text = made_without_the_skeleton(&m);
    assert!(prepare(&m).is_empty());
    assert_eq!(m.text(), text);
}

/// RetroArch saves the whole file at exit, hermir's keys included, so the revert leaves it.
#[test]
fn what_retroarch_saves_during_the_first_session_keeps_the_shipped_folders() {
    let m = Machine::new(true);
    m.apply();
    let saved = format!("{}config_save_on_exit = \"true\"\n", m.text());
    write(&m.cfg(), &saved);
    assert_eq!(m.revert()[0].outcome, StepOutcome::Conflict);
    assert!(m.text().starts_with(SKELETON));
    assert_eq!(prepare(&m), [StepOutcome::Present]);
}

/// A link to a drive that is not connected: the folder is there again when the drive is.
#[cfg(unix)]
#[test]
fn a_link_whose_target_is_gone_is_the_players() {
    let m = Machine::new(true);
    made_without_the_skeleton(&m);
    std::fs::remove_dir(m.root().join("autoconfig")).unwrap();
    std::os::unix::fs::symlink("/run/media/gone", m.root().join("autoconfig")).unwrap();
    prepare(&m);
    let key = "joypad_autoconfig_dir";
    let theirs = format!("~/.var/app/{APP}/config/retroarch/autoconfig");
    assert_eq!(m.text(), with(&saved_by_retroarch(), key, &theirs));
}
