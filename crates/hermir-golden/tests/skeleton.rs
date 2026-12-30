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
