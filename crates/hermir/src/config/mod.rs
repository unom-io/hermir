//! Configuring a copy: the consumer's players and settings written into the emulator's own
//! files, snapshotted first, and put back on request. Format editors patch one key of one
//! file and know nothing about emulators; the catalog says which file and key each neutral
//! knob is; adapters know an emulator's player bindings and nothing about text; the
//! transaction between them is shared. Every result says what it did, knob by knob.
pub mod adapters;
pub mod ini;
pub mod json;
mod knobs;
mod txn;
pub mod xml;
pub mod yaml;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::channel::flatpak::{self, Runner};
use crate::detect::Env;
use crate::model::{
    Applied, ConfigFile, Entry, Exe, Guard, Install, KNOBS, KeyValue, Knob, KnobChange, KnobValue,
    Os, Patch, PlayersSupport, PrepareStep, StepOutcome, Support,
};
pub(crate) use knobs::neutral_values;
pub(crate) use txn::{Edit, write_atomic};
pub use txn::{outstanding, revert};

/// One copy, as the planners see it: the OS, the config root, the catalog's named files, and
/// the files a profile keeps elsewhere.
pub(crate) struct Cx<'a> {
    pub os: Os,
    pub root: &'a Path,
    pub files: &'a BTreeMap<String, ConfigFile>,
    /// Catalog file name → where a profile keeps it instead.
    pub moved: BTreeMap<String, PathBuf>,
}

static NO_FILES: BTreeMap<String, ConfigFile> = BTreeMap::new();

impl Cx<'_> {
    /// The file the catalog calls `name`, resolved for this copy and OS.
    pub fn file(&self, name: &str) -> Result<(PathBuf, &ConfigFile), String> {
        let f = self
            .files
            .get(name)
            .ok_or_else(|| format!("the catalog names no `{name}` file"))?;
        if let Some(at) = self.moved.get(name) {
            return Ok((at.clone(), f));
        }
        let rel = f
            .path
            .get(self.os)
            .ok_or_else(|| format!("no `{name}` file on {}", self.os))?;
        Ok((resolve(self.root, rel), f))
    }
}

/// `rel` under `root`; `{config}/…` under the settings directory beside a data root.
pub(crate) fn resolve(root: &Path, rel: &str) -> PathBuf {
    match rel
        .strip_prefix("{config}/")
        .or_else(|| rel.strip_prefix("{config}\\"))
    {
        Some(rest) => settings_dir(root).join(rest),
        None => root.join(rel),
    }
}

/// The data directory that goes with a config root, `settings_dir` the other way round:
/// `~/.local/share/<x>` for `~/.config/<x>`, a Flatpak's `…/data/<x>` for its `…/config/<x>`,
/// and the root itself when it is not a config root (Windows, portable copies).
pub fn data_dir(root: &Path) -> PathBuf {
    let Some(name) = root.file_name() else {
        return root.to_path_buf();
    };
    let parent = root.parent();
    let named = |n: &str| parent.and_then(Path::file_name).is_some_and(|d| d == n);
    match parent.and_then(Path::parent) {
        Some(base) if named("config") => base.join("data").join(name),
        Some(home) if named(".config") => home.join(".local").join("share").join(name),
        _ => root.to_path_buf(),
    }
}

/// The settings directory that goes with a data root: `~/.config/<x>` for `~/.local/share/<x>`,
/// `…/config/<x>` for a Flatpak's `…/data/<x>`, and the root itself when it is not a data root.
pub fn settings_dir(root: &Path) -> PathBuf {
    let Some(name) = root.file_name() else {
        return root.to_path_buf();
    };
    let named = |p: Option<&Path>, n: &str| p.and_then(Path::file_name).is_some_and(|d| d == n);
    let up = |n: usize| root.ancestors().nth(n);
    if named(up(1), "data")
        && let Some(base) = up(2)
    {
        return base.join("config").join(name);
    }
    if named(up(1), "share")
        && named(up(2), ".local")
        && let Some(home) = up(3)
    {
        return home.join(".config").join(name);
    }
    // An SDL data root, `~/.local/share/<org>/<app>`, keeps its settings in `~/.config/<app>`.
    if named(up(2), "share")
        && named(up(3), ".local")
        && let Some(home) = up(4)
    {
        return home.join(".config").join(name);
    }
    root.to_path_buf()
}

/// What `install`'s Flatpak ships for a new `file` to start from ([`ConfigFile::skeleton`]), and
/// the host folder that is `/app` in its sandbox. `None` where it ships none, for a copy that is
/// no Flatpak, and when it cannot be read.
fn skeleton(
    file: &ConfigFile,
    install: &Install,
    runner: &dyn Runner,
) -> Option<(String, PathBuf)> {
    let rel = file.skeleton.as_ref()?;
    let Exe::FlatpakRun(id) = &install.exe else {
        return None;
    };
    let app = flatpak::files(runner, id)?;
    let text = std::fs::read_to_string(app.join(rel)).ok()?;
    Some((text, app))
}

/// Gives a file made without its [`skeleton`] the shipped folders back. The emulator filled in
/// folders of its own under the config root and saved their names. A key takes the shipped
/// folder while that is there and the key's own is under the config root and either holds no
/// file, or is the folder of a key the skeleton does not set and holds no kind of file the
/// shipped one does (RetroArch's core info key on the cores folder). Any other folder is the
/// player's choice. So is one outside the config root: a drive that is not connected looks
/// empty too. Permanent, like a first-run answer.
pub(crate) fn restore_folders(
    entry: &Entry,
    os: Os,
    install: &Install,
    env: &dyn Env,
    runner: &dyn Runner,
) -> Vec<PrepareStep> {
    let Some(root) = install.config_root.as_deref() else {
        return Vec::new();
    };
    let real_root = env.canonical(root);
    let folder = |value: &str| match value.strip_prefix("~/") {
        Some(rest) => env.home().unwrap_or_default().join(rest),
        None => PathBuf::from(value),
    };
    let in_root = |dir: &Path| dir.starts_with(root) || env.canonical(dir).starts_with(&real_root);
    let cx = cx(entry, os, root, None);
    let mut steps = Vec::new();
    for name in cx.files.keys() {
        let Ok((file, f)) = cx.file(name) else {
            continue;
        };
        // Without a file there is nothing to restore, and no reason to ask flatpak.
        if !file.is_file() {
            continue;
        }
        let Some((shipped, app)) = skeleton(f, install, runner) else {
            continue;
        };
        let Ok(mut text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let of_another_key = |text: &str, dir: &Path| {
            let lines = text.lines().filter(|l| !l.trim_start().starts_with('#'));
            let mut set = lines.filter_map(|l| l.split_once('='));
            set.any(|(key, value)| {
                folder(value.trim().trim_matches('"')) == dir
                    && ini::get(&shipped, "", key.trim()).is_none()
            })
        };
        let mut restored = Vec::new();
        for key in shipped.lines().filter_map(|l| l.split_once('=')) {
            let key = key.0.trim();
            if let Some(dir) = ini::get(&shipped, "", key)
                && let Some(ships) = dir.strip_prefix("/app/").map(|d| app.join(d))
                && ships.is_dir()
                && let Some(own) = ini::get(&text, "", key).map(|v| folder(&v))
                && in_root(&own)
                && (no_file(&own, &mut |_| true)
                    || of_another_key(&text, &own) && no_kind_shared(&own, &ships))
                && let Ok(Some(next)) = ini::set(&text, "", key, &format!("\"{dir}\""))
            {
                text = next;
                restored.push(format!("{key} = {dir}"));
            }
        }
        let (outcome, note) = if restored.is_empty() {
            (StepOutcome::Present, None)
        } else {
            match write_atomic(&file, text.as_bytes()) {
                Ok(()) => (StepOutcome::Applied, Some(restored.join(", "))),
                Err(e) => (StepOutcome::Failed, Some(e.to_string())),
            }
        };
        steps.push(PrepareStep {
            kind: "first_run".into(),
            target: file,
            outcome,
            note,
        });
    }
    steps
}

/// Whether no file in `a` has the extension of one in `b`, at any depth.
fn no_kind_shared(a: &Path, b: &Path) -> bool {
    let kind = |file: &Path| file.extension().map(|e| e.to_ascii_lowercase());
    let mut kinds = std::collections::BTreeSet::new();
    no_file(b, &mut |file| {
        kinds.insert(kind(file));
        false
    }) && no_file(a, &mut |file| kinds.contains(&kind(file)))
}

/// Whether no file in `dir`, at any depth, `counts`. A missing folder holds none, and neither do
/// folders alone: RetroArch makes its default ones at every start, `overlays/keyboards` inside
/// `overlays`. A link is a file here, and what cannot be read counts.
fn no_file(dir: &Path, counts: &mut dyn FnMut(&Path) -> bool) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.all(|e| {
            let Ok((path, kind)) = e.and_then(|e| Ok((e.path(), e.file_type()?))) else {
                return false;
            };
            match kind.is_dir() {
                true => no_file(&path, counts),
                false => !counts(&path),
            }
        }),
        Err(_) => {
            std::fs::symlink_metadata(dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }
    }
}

/// Writes `patch` into `install`'s files, every file snapshotted under `snapshots/<id>/` before
/// its first edit (see [`revert`]). One `KnobChange` per knob asked for, one step per file.
/// Writes `patch` into this copy, or into its profile at `profile` (a folder) where the
/// entry has profiles: see [`Cx::moved`].
pub fn apply(
    entry: &Entry,
    os: Os,
    install: &Install,
    profile: Option<&Path>,
    patch: &Patch,
    snapshots: &Path,
    runner: &dyn Runner,
) -> Applied {
    let Some(root) = install.config_root.as_deref() else {
        return Applied {
            emulator: entry.id.clone(),
            note: None,
            knobs: Vec::new(),
            steps: vec![PrepareStep {
                kind: "config".into(),
                target: PathBuf::new(),
                outcome: StepOutcome::Failed,
                note: Some("the catalog does not know where this copy keeps its config".into()),
            }],
        };
    };
    let cx = cx(entry, os, root, profile);
    let mut planned = knobs::plan(entry, &cx, patch);
    if let Some(players) = &patch.players {
        planned.push(adapters::plan(
            entry,
            &cx,
            players,
            patch.connected.as_deref(),
        ));
    }
    for n in &patch.native {
        let knob = format!("native:{}:{}", n.file, n.key);
        planned.push(match cx.file(&n.file) {
            Ok((path, f)) => (
                KnobChange {
                    knob,
                    support: Support::Applied,
                    note: None,
                    file: Some(path.clone()),
                },
                Edit::set(&path, f, &n.section, &n.key, &n.value),
            ),
            Err(why) => (
                KnobChange {
                    knob,
                    support: Support::Unsupported,
                    note: Some(why),
                    file: None,
                },
                Vec::new(),
            ),
        });
    }
    let mut edits: Vec<Edit> = planned
        .iter()
        .flat_map(|(_, e)| e.iter().cloned())
        .collect();
    // An emulator that finds a file never reads what its package ships for a new one.
    for name in cx.files.keys() {
        if let Ok((file, f)) = cx.file(name)
            && edits.iter().any(|e| e.file() == file)
            && !file.exists()
            && let Some((content, _)) = skeleton(f, install, runner)
        {
            edits.insert(0, Edit::Start { file, content });
        }
    }
    let steps = if edits.is_empty() {
        Vec::new()
    } else {
        txn::apply_edits(snapshots, &entry.id, &edits)
    };
    // A knob is what became of its files: one whose write failed says so, with the reason.
    let knobs = planned
        .into_iter()
        .map(|(mut change, edits)| {
            if let Some(failed) = steps.iter().find(|s| {
                s.outcome == StepOutcome::Failed && edits.iter().any(|e| e.file() == s.target)
            }) {
                change.support = Support::Failed;
                change.note = Some(match &failed.note {
                    Some(why) => format!("{}: {why}", failed.target.display()),
                    None => format!("{} could not be written", failed.target.display()),
                });
            }
            change
        })
        .collect();
    Applied {
        emulator: entry.id.clone(),
        note: None,
        knobs,
        steps,
    }
}

/// The planners' view of a copy, its profile's files moved where the profile keeps them.
fn cx<'a>(entry: &'a Entry, os: Os, root: &'a Path, profile: Option<&Path>) -> Cx<'a> {
    let files = entry.config.as_ref().map_or(&NO_FILES, |c| &c.files);
    let moved = match (profile, &entry.profile) {
        (Some(dir), Some(p)) => p
            .files
            .iter()
            .map(|(name, rel)| (name.clone(), dir.join(rel)))
            .collect(),
        _ => BTreeMap::new(),
    };
    Cx {
        os,
        root,
        files,
        moved,
    }
}

/// Makes the profile at `dir`: each file it keeps, copied from the player's own (or left to the
/// emulator's defaults when `fresh` or when the player has none). A file the profile already
/// has stays. One step per file.
pub fn seed_profile(
    entry: &Entry,
    os: Os,
    install: &Install,
    dir: &Path,
    fresh: bool,
) -> Result<Vec<PrepareStep>, String> {
    let p = entry
        .profile
        .as_ref()
        .ok_or_else(|| format!("{} has no profiles", entry.id))?;
    let root = install
        .config_root
        .as_deref()
        .ok_or("the catalog does not know where this copy keeps its config")?;
    let own = cx(entry, os, root, None);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut steps = Vec::new();
    for (name, rel) in &p.files {
        let to = dir.join(rel);
        let step = |outcome, note: Option<String>| PrepareStep {
            kind: "profile".into(),
            target: to.clone(),
            outcome,
            note,
        };
        if to.exists() {
            steps.push(step(StepOutcome::Present, None));
            continue;
        }
        let (from, _) = own.file(name)?;
        if fresh || !from.is_file() {
            steps.push(step(
                StepOutcome::Skipped,
                Some("the emulator writes its defaults here on its first start".into()),
            ));
            continue;
        }
        let copied = std::fs::read(&from).and_then(|bytes| write_atomic(&to, &bytes));
        steps.push(match copied {
            Ok(()) => step(
                StepOutcome::Applied,
                Some(format!("from {}", from.display())),
            ),
            Err(e) => step(StepOutcome::Failed, Some(e.to_string())),
        });
    }
    Ok(steps)
}

/// What this copy's files hold for each knob, back in the neutral spelling: what `apply`
/// would write, read the other way. `Err` when the catalog does not know where it keeps them.
pub fn get(
    entry: &Entry,
    os: Os,
    install: &Install,
    profile: Option<&Path>,
) -> Result<Vec<KnobValue>, String> {
    let root = install
        .config_root
        .as_deref()
        .ok_or("the catalog does not know where this copy keeps its config")?;
    Ok(knobs::read(entry, &cx(entry, os, root, profile)))
}

/// What `key` in `section` of the catalog's `file` holds in this copy, as the file spells it.
pub fn get_native(
    entry: &Entry,
    os: Os,
    install: &Install,
    file: &str,
    section: &str,
    key: &str,
) -> Result<Option<String>, String> {
    let root = install
        .config_root
        .as_deref()
        .ok_or("the catalog does not know where this copy keeps its config")?;
    let cx = cx(entry, os, root, None);
    let (path, f) = cx.file(file)?;
    txn::read(&path, f, section, key)
}

/// The file a `FirstRun::Defaults` names, and its text with the keys set: `None` when any guard
/// reads as none of its values or the file already holds the keys. A missing file reads as
/// empty, so every guard key reads `""`.
pub(crate) fn defaults(
    entry: &Entry,
    os: Os,
    root: &Path,
    file: &str,
    set: &[KeyValue],
    when: &[Guard],
) -> Result<(PathBuf, Option<String>), String> {
    let cx = cx(entry, os, root, None);
    let (path, f) = cx.file(file)?;
    for g in when {
        let now = txn::read(&path, f, &g.section, &g.key)?.unwrap_or_default();
        if !g.any_of.contains(&now) {
            return Ok((path, None));
        }
    }
    let before = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    // A byte-order mark stays where it was and never reaches the editors.
    let (bom, mut text) = match before.strip_prefix('\u{feff}') {
        Some(b) => ("\u{feff}", b.to_string()),
        None => ("", before.clone()),
    };
    for kv in set {
        for e in Edit::set(&path, f, &kv.section, &kv.key, &kv.value) {
            if let Some(next) = e.patch(&text)? {
                text = next;
            }
        }
    }
    let after = format!("{bom}{text}");
    Ok((path, (after != before).then_some(after)))
}

/// What `apply` can do for this emulator, knob by knob, from the catalog and the adapters:
/// the matrix a UI shows before asking.
pub fn support(entry: &Entry) -> Vec<KnobChange> {
    let cfg = entry.config.as_ref();
    let not_described = || Some(format!("not described for {} yet", entry.id));
    let mut out: Vec<KnobChange> = KNOBS
        .iter()
        .map(|&name| {
            let (support, note) = match cfg.and_then(|c| c.knobs.get(name)) {
                None | Some(Knob::Unsupported { .. }) if name == "audio.device" => (
                    Support::Partial,
                    Some(format!("on Linux only; {}", knobs::PULSE_SINK)),
                ),
                None => (Support::Unsupported, not_described()),
                Some(Knob::Unsupported { unsupported }) => {
                    (Support::Unsupported, Some(unsupported.clone()))
                }
                Some(Knob::Launch { note, .. }) => {
                    (Support::Applied, Some(knobs::on_launch(note.as_deref())))
                }
                Some(Knob::Bound(b)) => {
                    let mut notes: Vec<String> = b.note.iter().cloned().collect();
                    if let Some(values) = &b.values {
                        let missing: Vec<&str> = knobs::neutral_values(name)
                            .iter()
                            .copied()
                            .filter(|v| !values.contains_key(*v))
                            .collect();
                        if !missing.is_empty() {
                            let have: Vec<&str> = values.keys().map(String::as_str).collect();
                            notes.push(format!("only {}", have.join(", ")));
                        }
                    }
                    if let Some(scale) = &b.scale {
                        let (min, max) = scale.range();
                        if (min, max) != (1, 8) {
                            notes.push(format!("{min}×–{max}×"));
                        }
                    }
                    if let Some([lo, hi]) = b.range {
                        notes.push(format!("{lo}–{hi} ms"));
                    }
                    if notes.is_empty() {
                        (Support::Applied, None)
                    } else {
                        (Support::Partial, Some(notes.join("; ")))
                    }
                }
            };
            KnobChange {
                knob: name.into(),
                support,
                note,
                file: None,
            }
        })
        .collect();
    let (support, note) = match cfg.and_then(|c| c.players.as_ref()) {
        None => (Support::Unsupported, not_described()),
        Some(PlayersSupport::Automatic { automatic }) => {
            (Support::Partial, Some(automatic.clone()))
        }
        Some(PlayersSupport::Unsupported { unsupported }) => {
            (Support::Unsupported, Some(unsupported.clone()))
        }
        Some(PlayersSupport::Adapter { adapter }) if adapters::exists(adapter) => {
            (Support::Applied, None)
        }
        Some(PlayersSupport::Adapter { adapter }) => (
            Support::Unsupported,
            Some(format!("no adapter named {adapter}")),
        ),
    };
    out.push(KnobChange {
        knob: "players".into(),
        support,
        note,
        file: None,
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::channel::flatpak::fake::FakeRunner;
    use crate::model::{Aspect, InstallKind, Native, PadRef, Player, Region, Video};

    fn install(id: &str, root: &Path) -> Install {
        Install {
            emulator: id.into(),
            kind: InstallKind::Flatpak,
            exe: Exe::FlatpakRun(id.into()),
            version: None,
            config_root: Some(root.to_path_buf()),
        }
    }

    fn one() -> Vec<Player> {
        vec![Player {
            seat: 1,
            pad: PadRef::xbox360(0),
        }]
    }

    fn players(p: Vec<Player>) -> Patch {
        Patch {
            players: Some(p),
            ..Default::default()
        }
    }

    /// Fullscreen, 2×, vsync, 16:9, US.
    fn everything() -> Patch {
        Patch {
            video: Some(Video {
                fullscreen: Some(true),
                scale: Some(2),
                vsync: Some(true),
                aspect: Some(Aspect::SixteenNine),
                output: None,
            }),
            region: Some(Region::Usa),
            ..Default::default()
        }
    }

    /// A stream's screen, and the emulator's own update check off.
    fn screen(width: u32, height: u32) -> Patch {
        Patch {
            video: Some(Video {
                output: Some(crate::model::Size { width, height }),
                ..Default::default()
            }),
            update_check: Some(false),
            ..Default::default()
        }
    }

    fn run(c: &Catalog, id: &str, os: Os, root: &Path, patch: &Patch, snaps: &Path) -> Applied {
        apply(
            c.get(id).unwrap(),
            os,
            &install(id, root),
            None,
            patch,
            snaps,
            &FakeRunner::default(),
        )
    }

    fn knob<'a>(a: &'a Applied, name: &str) -> &'a KnobChange {
        a.knobs
            .iter()
            .find(|k| k.knob == name)
            .unwrap_or_else(|| panic!("no knob {name} in {a:?}"))
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    #[test]
    fn settings_dir_follows_the_xdg_and_flatpak_layouts() {
        assert_eq!(
            settings_dir(Path::new("/home/u/.local/share/eden")),
            PathBuf::from("/home/u/.config/eden")
        );
        assert_eq!(
            settings_dir(Path::new("/home/u/.var/app/dev.eden_emu.eden/data/eden")),
            PathBuf::from("/home/u/.var/app/dev.eden_emu.eden/config/eden")
        );
        assert_eq!(
            settings_dir(Path::new("/home/u/.local/share/Vita3K/Vita3K")),
            PathBuf::from("/home/u/.config/Vita3K")
        );
        assert_eq!(
            settings_dir(Path::new("/opt/shadps4/user")),
            PathBuf::from("/opt/shadps4/user")
        );
        assert_eq!(
            resolve(
                Path::new("/home/u/.local/share/eden"),
                "{config}/qt-config.ini"
            ),
            PathBuf::from("/home/u/.config/eden/qt-config.ini")
        );
        assert_eq!(
            resolve(Path::new("/r"), "inis/PCSX2.ini"),
            PathBuf::from("/r/inis/PCSX2.ini")
        );
    }

    #[test]
    fn eden_binds_the_pad_and_revert_removes_what_was_not_there() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("prefix/data/eden");
        let snaps = tmp.path().join("snaps");
        // Qt spells `key=value`; a file Eden wrote is what the adapter meets.
        let cfg = tmp.path().join("prefix/config/eden/qt-config.ini");
        let seed = "[UI]\nconfirmClose=true\n\n[Controls]\nplayer_0_type=0\n";
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(&cfg, seed).unwrap();
        let p = run(&c, "eden", Os::Linux, &root, &players(one()), &snaps);
        assert_eq!(knob(&p, "players").support, Support::Applied);
        assert!(
            p.steps.iter().all(|s| s.outcome == StepOutcome::Applied),
            "{p:?}"
        );
        let text = read(&cfg);
        assert!(text.contains(
            "player_0_button_a=\"engine:sdl,guid:030000005e0400008e02000010010000,port:0,button:1\"\n"
        ));
        assert!(text.contains("player_0_button_a\\default=false\n"));
        assert!(text.starts_with("[UI]\nconfirmClose=true\n\n[Controls]\nplayer_0_type=0\n"));
        let again = run(&c, "eden", Os::Linux, &root, &players(one()), &snaps);
        assert!(
            again
                .steps
                .iter()
                .all(|s| s.outcome == StepOutcome::Present)
        );
        let r = revert(&snaps, "eden", false);
        assert_eq!(r.len(), 1);
        assert_eq!(read(&cfg), seed);
        assert!(outstanding(&snaps).is_empty());
    }

    #[test]
    fn pcsx2_takes_players_and_video_and_revert_restores_the_file() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("PCSX2");
        let ini = root.join("inis/PCSX2.ini");
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        let before = "[UI]\nSettingsVersion = 1\n\n[Pad1]\nType = DualShock2\nCross = Keyboard/X\nAnalog = Keyboard/A\n";
        std::fs::write(&ini, before).unwrap();
        let snaps = tmp.path().join("snaps");
        let p = run(&c, "pcsx2", Os::Linux, &root, &players(one()), &snaps);
        assert_eq!(p.steps.len(), 1);
        let text = read(&ini);
        assert!(text.starts_with("[UI]\nSettingsVersion = 1\n"));
        assert!(text.contains("Cross = SDL-0/FaceSouth\n"));
        // Guide stays free for the player's pause-menu hotkey.
        assert!(text.contains("Analog = Keyboard/A\n"), "{text}");
        assert!(!text.contains("Guide"), "{text}");
        assert!(text.contains("L2 = SDL-0/+LeftTrigger\n"));
        assert!(text.contains("[InputSources]\nSDL = true\n"));

        // A second apply, with settings, shares the snapshot: one revert undoes both.
        let mut patch = everything();
        patch.video.as_mut().unwrap().scale = Some(3);
        patch.region = Some(Region::Europe);
        let a = run(&c, "pcsx2", Os::Linux, &root, &patch, &snaps);
        assert_eq!(knob(&a, "video.scale").support, Support::Applied);
        assert_eq!(knob(&a, "video.scale").file.as_deref(), Some(ini.as_path()));
        let region = knob(&a, "region");
        assert_eq!(region.support, Support::Unsupported);
        assert!(region.note.as_deref().unwrap().contains("BIOS"));
        let text = read(&ini);
        assert!(
            text.contains("[UI]\nSettingsVersion = 1\nStartFullscreen = true\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "[EmuCore/GS]\nupscale_multiplier = 3\nVsyncEnable = true\nAspectRatio = 16:9\n"
            ),
            "{text}"
        );
        assert!(!a.failed());
        assert!(
            revert(&snaps, "pcsx2", false)
                .iter()
                .all(|s| s.outcome == StepOutcome::Applied)
        );
        assert_eq!(read(&ini), before);
        assert!(outstanding(&snaps).is_empty());
    }

    #[test]
    fn retroarch_writes_top_level_keys_and_supermodel_finds_its_spaced_header() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let ra = tmp.path().join("retroarch");
        std::fs::create_dir_all(&ra).unwrap();
        std::fs::write(
            ra.join("retroarch.cfg"),
            "input_player1_joypad_index = \"3\"\nvideo_fullscreen = \"true\"\n",
        )
        .unwrap();
        let snaps = tmp.path().join("snaps");
        run(&c, "retroarch", Os::Linux, &ra, &players(one()), &snaps);
        let text = read(&ra.join("retroarch.cfg"));
        assert!(text.contains("input_player1_joypad_index = \"0\"\nvideo_fullscreen = \"true\"\n"));
        assert!(text.contains("input_joypad_driver = \"sdl2\"\n"));
        assert!(text.contains("input_player1_up_btn = \"11\"\n"));
        assert!(!text.contains('['));

        let sm = tmp.path().join("supermodel");
        std::fs::create_dir_all(sm.join("Config")).unwrap();
        std::fs::write(
            sm.join("Config/Supermodel.ini"),
            "[ Global ]\nInputStart1 = \"KEY_1,JOY1_BUTTON9\"\nNew3DEngine = 1\n",
        )
        .unwrap();
        run(&c, "supermodel", Os::Linux, &sm, &players(one()), &snaps);
        let text = read(&sm.join("Config/Supermodel.ini"));
        assert!(
            text.starts_with("[ Global ]\nInputStart1 = \"KEY_1,JOY1_BUTTON8\"\nNew3DEngine = 1\n")
        );
        assert_eq!(text.matches("Global").count(), 1);
        assert!(text.contains("InputSystem = sdlgamepad\n"));
    }

    /// A player's own way into RetroArch's menu, and Azahar's other profiles, stay theirs.
    #[test]
    fn a_players_menu_button_and_profiles_are_kept() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let ra = tmp.path().join("retroarch");
        std::fs::create_dir_all(&ra).unwrap();
        let sdl = "input_joypad_driver = \"sdl2\"\n";
        for (own, guide) in [
            (format!("{sdl}input_menu_toggle_btn = \"nul\"\n"), true),
            (format!("{sdl}input_menu_toggle_btn = \"6\"\n"), false),
            (format!("{sdl}input_enable_hotkey_btn = \"5\"\n"), false),
            ("input_menu_toggle_gamepad_combo = \"2\"\n".into(), false),
            // Guide under `udev`: the number means the right stick under `sdl2`.
            (
                "input_joypad_driver = \"udev\"\ninput_menu_toggle_btn = \"8\"\n".into(),
                true,
            ),
        ] {
            std::fs::write(ra.join("retroarch.cfg"), &own).unwrap();
            run(&c, "retroarch", Os::Linux, &ra, &players(one()), &snaps);
            let text = read(&ra.join("retroarch.cfg"));
            assert_eq!(
                text.contains("input_menu_toggle_btn = \"5\""),
                guide,
                "{own}"
            );
            assert!(guide || text.contains(own.lines().last().unwrap()), "{own}");
        }
        // A file that cannot be read fails the write, as before the read existed.
        std::fs::write(ra.join("retroarch.cfg"), [0xff, 0xfe]).unwrap();
        let p = run(&c, "retroarch", Os::Linux, &ra, &players(one()), &snaps);
        assert!(p.failed(), "{p:?}");

        let az = tmp.path().join("azahar");
        std::fs::create_dir_all(&az).unwrap();
        let own = "[Controls]\nprofile=1\nprofiles\\size=2\n";
        std::fs::write(az.join("qt-config.ini"), own).unwrap();
        run(&c, "azahar", Os::Linux, &az, &players(one()), &snaps);
        assert!(read(&az.join("qt-config.ini")).contains("profiles\\size=2\n"));
    }

    #[test]
    fn two_seats_land_in_order_everywhere_keyed_by_index() {
        let c = Catalog::embedded().unwrap();
        let two = vec![
            Player {
                seat: 1,
                pad: PadRef::xbox360(0),
            },
            Player {
                seat: 2,
                pad: PadRef::xbox360(1),
            },
        ];
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let az_cfg = tmp.path().join("azahar/qt-config.ini");
        std::fs::create_dir_all(az_cfg.parent().unwrap()).unwrap();
        std::fs::write(&az_cfg, "[Controls]\nprofile=0\n").unwrap();
        for id in [
            "dolphin",
            "cemu",
            "rpcs3",
            "duckstation",
            "azahar",
            "melonds",
            "xemu",
        ] {
            let root = tmp.path().join(id);
            let p = run(&c, id, Os::Linux, &root, &players(two.clone()), &snaps);
            assert!(
                p.steps.iter().all(|s| s.outcome != StepOutcome::Failed),
                "{id}: {p:?}"
            );
            assert_ne!(knob(&p, "players").support, Support::Unsupported, "{id}");
        }
        let gc = read(&tmp.path().join("dolphin/GCPadNew.ini"));
        assert!(gc.contains("[GCPad2]\nDevice = SDL/1/Xbox 360 Controller\n"));
        let wii = read(&tmp.path().join("dolphin/WiimoteNew.ini"));
        assert!(wii.contains("[Wiimote1]\nSource = 1\n"));
        let c1 = read(&tmp.path().join("cemu/controllerProfiles/controller1.xml"));
        assert!(c1.contains("<uuid>1_030081b85e0400008e02000010010000</uuid>"));
        assert!(c1.contains("<type>Wii U Pro Controller</type>"));
        let yml = read(&tmp.path().join("rpcs3/input_configs/global/Default.yml"));
        assert!(
            yml.contains("Player 2 Input:\n  Handler: SDL\n  Device: \"Xbox 360 Controller 2\"\n")
        );
        assert!(yml.contains("Player 3 Input:\n  Handler: Null\n"));
        let ds = read(&tmp.path().join("duckstation/settings.ini"));
        assert!(ds.contains("[Pad2]\nType = AnalogController\nUp = SDL-1/DPadUp\n"));
        assert!(ds.contains("Cross = SDL-1/A\n"));
        let az = read(&az_cfg);
        assert!(az.contains(
            "profiles\\1\\button_a=\"api:controller,button:1,engine:sdl,maptype:all\"\n"
        ));
        assert!(az.contains("profiles\\size=1\n"));
        assert!(az.contains("profiles\\1\\motion_device=engine:sdl\n"));
        let ds_toml = read(&tmp.path().join("melonds/melonDS.toml"));
        assert!(ds_toml.contains("[Instance0.Joystick]\nA = 1\nB = 0\n"));
        assert!(ds_toml.contains("Up = 257\n"));
        let xemu = read(&tmp.path().join("xemu/xemu.toml"));
        assert!(
            xemu.contains(
                "[input.bindings]\nport1 = \"030081b85e0400008e02000010010000\"\nport2 = "
            )
        );
        // A file that was not there before revert goes away with it.
        assert!(
            revert(&snaps, "melonds", false)
                .iter()
                .all(|s| s.outcome == StepOutcome::Applied)
        );
        assert!(!tmp.path().join("melonds/melonDS.toml").exists());
    }

    fn audio(device: Option<&str>, latency_ms: Option<u32>) -> Patch {
        Patch {
            audio: Some(crate::model::Audio {
                device: device.map(String::from),
                latency_ms,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn audio_goes_where_each_emulator_keeps_it_and_reads_back() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let sink = "alsa_output.pci-0000_00_1f.3.analog-stereo";
        let patch = audio(Some(sink), Some(40));
        let root = tmp.path().join("pcsx2");
        let p = run(&c, "pcsx2", Os::Linux, &root, &patch, &snaps);
        assert_eq!(knob(&p, "audio.device").support, Support::Applied);
        assert_eq!(knob(&p, "audio.latency_ms").support, Support::Applied);
        let ini = read(&root.join("inis/PCSX2.ini"));
        assert!(ini.contains(&format!("DeviceName = {sink}\n")), "{ini}");
        assert!(
            ini.contains("OutputLatencyMS = 40\nOutputLatencyMinimal = false\n"),
            "{ini}"
        );
        let got = get(
            c.get("pcsx2").unwrap(),
            Os::Linux,
            &install("pcsx2", &root),
            None,
        )
        .unwrap();
        let value = |k: &str| got.iter().find(|v| v.knob == k).unwrap().value.clone();
        assert_eq!(value("audio.device").as_deref(), Some(sink));
        assert_eq!(value("audio.latency_ms").as_deref(), Some("40"));
        // `default` is the emulator's own spelling of it.
        run(
            &c,
            "pcsx2",
            Os::Linux,
            &root,
            &audio(Some("default"), None),
            &snaps,
        );
        assert!(read(&root.join("inis/PCSX2.ini")).contains("DeviceName = \n"));
        let got = get(
            c.get("pcsx2").unwrap(),
            Os::Linux,
            &install("pcsx2", &root),
            None,
        )
        .unwrap();
        assert_eq!(
            got.iter()
                .find(|v| v.knob == "audio.device")
                .unwrap()
                .value
                .as_deref(),
            Some("default")
        );

        // RetroArch quotes; RPCS3 has a range.
        let root = tmp.path().join("retroarch");
        run(&c, "retroarch", Os::Linux, &root, &patch, &snaps);
        let cfg = read(&root.join("retroarch.cfg"));
        assert!(
            cfg.contains(&format!("audio_device = \"{sink}\"\n")),
            "{cfg}"
        );
        assert!(cfg.contains("audio_latency = \"40\"\n"), "{cfg}");
        let root = tmp.path().join("rpcs3");
        let p = run(
            &c,
            "rpcs3",
            Os::Linux,
            &root,
            &audio(None, Some(1000)),
            &snaps,
        );
        let k = knob(&p, "audio.latency_ms");
        assert_eq!(k.support, Support::Unsupported);
        assert!(k.note.as_deref().unwrap().contains("4–250"), "{k:?}");

        // No device setting: on Linux the launch carries it; elsewhere nothing does.
        let root = tmp.path().join("dolphin");
        let p = run(&c, "dolphin", Os::Linux, &root, &patch, &snaps);
        let k = knob(&p, "audio.device");
        assert_eq!(k.support, Support::Partial);
        assert!(k.note.as_deref().unwrap().contains("PULSE_SINK"));
        assert_eq!(knob(&p, "audio.latency_ms").support, Support::Unsupported);
        let p = run(&c, "dolphin", Os::Windows, &root, &patch, &snaps);
        assert_eq!(knob(&p, "audio.device").support, Support::Unsupported);
    }

    #[test]
    fn an_audio_device_that_would_break_the_line_or_the_quotes_is_refused() {
        for bad in ["", "a\nb", "say \"hi\"", "C:\\x"] {
            assert!(audio(Some(bad), None).validate().is_err(), "{bad:?}");
        }
        assert!(audio(Some("default"), Some(64)).validate().is_ok());
    }

    /// A DualSense at SDL index 0 and an Xbox pad at 1, the Xbox pad seated alone.
    fn behind_a_dualsense() -> (Vec<Player>, Vec<PadRef>) {
        let dualsense = PadRef {
            name: "Sony Interactive Entertainment DualSense Wireless Controller".into(),
            vendor: 0x054c,
            product: 0x0ce6,
            version: 0x8111,
            guid: Some("0300f8d24c050000e60c000000016800".into()),
            gamepad_name: Some("DualSense Wireless Controller".into()),
            ..PadRef::xbox360(0)
        };
        let xbox = PadRef::xbox360(1);
        (
            vec![Player {
                seat: 1,
                pad: xbox.clone(),
            }],
            vec![dualsense, xbox],
        )
    }

    #[test]
    fn a_pad_is_numbered_among_the_pads_of_its_name_or_guid_not_by_its_index() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let (seated, connected) = behind_a_dualsense();
        let patch = Patch {
            players: Some(seated.clone()),
            connected: Some(connected.clone()),
            ..Default::default()
        };
        let az_cfg = tmp.path().join("azahar/qt-config.ini");
        std::fs::create_dir_all(az_cfg.parent().unwrap()).unwrap();
        std::fs::write(&az_cfg, "[Controls]\nprofile=0\n").unwrap();
        for id in ["rpcs3", "dolphin", "eden", "azahar", "cemu", "duckstation"] {
            let root = tmp.path().join(id);
            let p = run(&c, id, Os::Linux, &root, &patch, &snaps);
            assert_eq!(knob(&p, "players").support, Support::Applied, "{id}: {p:?}");
        }
        // The review's case: the Xbox pad is the first of its name, whatever comes before it.
        let yml = read(&tmp.path().join("rpcs3/input_configs/global/Default.yml"));
        assert!(
            yml.contains("Player 1 Input:\n  Handler: SDL\n  Device: \"Xbox 360 Controller 1\"\n"),
            "{yml}"
        );
        let gc = read(&tmp.path().join("dolphin/GCPadNew.ini"));
        assert!(gc.contains("[GCPad1]\nDevice = SDL/0/Xbox 360 Controller\n"));
        let eden = read(&tmp.path().join("eden/qt-config.ini"));
        assert!(
            eden.contains("guid:030000005e0400008e02000010010000,port:0,button:1"),
            "{eden}"
        );
        let cemu = read(&tmp.path().join("cemu/controllerProfiles/controller0.xml"));
        assert!(cemu.contains("<uuid>0_030081b85e0400008e02000010010000</uuid>"));
        // The emulators that take SDL's index still take it.
        let ds = read(&tmp.path().join("duckstation/settings.ini"));
        assert!(
            ds.contains("[Pad1]\nType = AnalogController\nUp = SDL-1/DPadUp\n"),
            "{ds}"
        );

        // Seating the DualSense uses what SDL said about it, GUID and name.
        let patch = Patch {
            players: Some(vec![Player {
                seat: 1,
                pad: PadRef {
                    name: "anything".into(),
                    ..PadRef::xbox360(0)
                },
            }]),
            connected: Some(connected),
            ..Default::default()
        };
        let root = tmp.path().join("rpcs3-ds");
        run(&c, "rpcs3", Os::Linux, &root, &patch, &snaps);
        let yml = read(&root.join("input_configs/global/Default.yml"));
        assert!(
            yml.contains("Device: \"DualSense Wireless Controller 1\"\n"),
            "{yml}"
        );
        let root = tmp.path().join("cemu-ds");
        run(&c, "cemu", Os::Windows, &root, &patch, &snaps);
        let xml = read(&root.join("controllerProfiles/controller0.xml"));
        assert!(xml.contains("<uuid>0_0300f8d24c050000e60c000000016800</uuid>"));
        let p = run(&c, "cemu", Os::Windows, &root, &patch, &snaps);
        assert_eq!(
            knob(&p, "players").support,
            Support::Applied,
            "a GUID read from SDL is no guess, on Windows either"
        );
    }

    #[test]
    fn without_the_connected_pads_a_gap_below_a_seated_pad_is_a_guess_and_says_so() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let (seated, _) = behind_a_dualsense();
        for id in ["rpcs3", "dolphin", "eden", "cemu"] {
            let root = tmp.path().join(id);
            let p = run(&c, id, Os::Linux, &root, &players(seated.clone()), &snaps);
            let k = knob(&p, "players");
            assert_eq!(k.support, Support::Partial, "{id}");
            assert!(
                k.note.as_deref().unwrap().contains("not seated"),
                "{id}: {k:?}"
            );
        }
        // Index-keyed emulators have nothing to guess.
        let root = tmp.path().join("pcsx2");
        let p = run(&c, "pcsx2", Os::Linux, &root, &players(seated), &snaps);
        assert_eq!(knob(&p, "players").support, Support::Applied);
        // Pads 0 and 1 both seated: nothing below them is unknown.
        let two = vec![
            Player {
                seat: 1,
                pad: PadRef::xbox360(1),
            },
            Player {
                seat: 2,
                pad: PadRef::xbox360(0),
            },
        ];
        let root = tmp.path().join("rpcs3-two");
        let p = run(&c, "rpcs3", Os::Linux, &root, &players(two), &snaps);
        assert_eq!(knob(&p, "players").support, Support::Applied);
        let yml = read(&root.join("input_configs/global/Default.yml"));
        assert!(
            yml.contains("Player 1 Input:\n  Handler: SDL\n  Device: \"Xbox 360 Controller 2\"\n")
        );
    }

    #[test]
    fn a_connected_list_must_hold_every_seated_pad_once() {
        let (seated, mut connected) = behind_a_dualsense();
        let ok = Patch {
            players: Some(seated.clone()),
            connected: Some(connected.clone()),
            ..Default::default()
        };
        assert!(ok.validate().is_ok());
        connected.truncate(1);
        let missing = Patch {
            connected: Some(connected.clone()),
            ..ok.clone()
        };
        assert!(missing.validate().unwrap_err().contains("index 1"));
        connected.push(PadRef::xbox360(0));
        let twice = Patch {
            connected: Some(connected),
            ..ok.clone()
        };
        assert!(twice.validate().unwrap_err().contains("index 0"));
        let mut bad = seated;
        bad[0].pad.guid = Some("not a guid".into());
        let bad = Patch {
            players: Some(bad),
            connected: None,
            ..ok
        };
        assert!(bad.validate().unwrap_err().contains("32 hex digits"));
    }

    /// Lichii on macOS reads the host's Xbox Wireless pad through GameController, as its log
    /// showed: that GUID with the CRC zeroed, A on button 1, the d-pad on buttons, Y up.
    #[test]
    fn lichii_on_macos_binds_an_xbox_pad_as_game_controller_numbers_it() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let xbox = PadRef {
            name: "Xbox Wireless Controller".into(),
            bus: 5,
            product: 0x0b13,
            guid: Some("05009d0b5e040000130b000009050000".into()),
            ..PadRef::xbox360(0)
        };
        let seat = vec![Player { seat: 1, pad: xbox }];
        let root = tmp.path().join("lichii");
        let p = run(
            &c,
            "lichii",
            Os::Macos,
            &root,
            &players(seat),
            &tmp.path().join("s"),
        );
        assert!(
            p.steps.iter().all(|s| s.outcome != StepOutcome::Failed),
            "{p:?}"
        );
        let ini = read(&root.join("qt-config.ini"));
        let pad = "engine:sdl,guid:050000005e040000130b00003ba36d04,port:0";
        assert!(
            ini.contains(&format!("player_0_button_a=\"{pad},button:1\"")),
            "{ini}"
        );
        assert!(ini.contains(&format!("player_0_button_y=\"{pad},button:6\"")));
        assert!(ini.contains(&format!("player_0_button_dup=\"{pad},button:11\"")));
        assert!(ini.contains(&format!("player_0_lstick=\"{pad},axis_x:0,axis_y:1,")));
        assert!(ini.contains("invert_y:-"), "{ini}");
    }

    #[test]
    fn a_dualsense_and_an_xbox_pad_seat_three_players_in_every_adapter() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        // SDL drives the DualSense through HIDAPI, as its GUID says.
        let ds = |index| PadRef {
            name: "Punktfunk DualSense 0".into(),
            vendor: 0x054c,
            product: 0x0ce6,
            guid: Some("030057564c050000e60c000000006800".into()),
            gamepad_name: Some("DualSense Wireless Controller".into()),
            ..PadRef::xbox360(index)
        };
        let three = vec![
            Player {
                seat: 1,
                pad: ds(0),
            },
            Player {
                seat: 2,
                pad: PadRef::xbox360(1),
            },
            Player {
                seat: 3,
                pad: ds(2),
            },
        ];
        let ryu = tmp.path().join("ryujinx/Config.json");
        std::fs::create_dir_all(ryu.parent().unwrap()).unwrap();
        std::fs::write(&ryu, "{\n  \"version\": 70,\n  \"input_config\": []\n}\n").unwrap();
        // Last time's player 4 has to go.
        let stale = tmp.path().join("cemu/controllerProfiles/controller3.xml");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, "<emulated_controller/>").unwrap();
        for id in [
            "eden",
            "dolphin",
            "cemu",
            "pcsx2",
            "duckstation",
            "flycast",
            "rmg",
            "ryujinx",
            "melonds",
            "mgba",
            "retroarch",
            "shadps4",
            "azahar",
            "ares",
        ] {
            let p = run(
                &c,
                id,
                Os::Linux,
                &tmp.path().join(id),
                &players(three.clone()),
                &snaps,
            );
            assert!(
                p.steps.iter().all(|s| s.outcome != StepOutcome::Failed),
                "{id}: {p:?}"
            );
            assert_ne!(
                knob(&p, "players").support,
                Support::Unsupported,
                "{id}: {p:?}"
            );
        }
        // Eden binds SDL 3's raw numbers: a HIDAPI pad's LB is 9 and its d-pad a hat, an
        // Xbox pad's LB 4; the fourth seat is unplugged and the first has motion.
        let eden = read(&tmp.path().join("eden/qt-config.ini"));
        assert!(eden.contains("player_0_button_l=\"engine:sdl,guid:030000004c050000e60c000000006800,port:0,button:9\""), "{eden}");
        assert!(eden.contains("player_0_button_dup=\"engine:sdl,guid:030000004c050000e60c000000006800,port:0,hat:0,direction:up\""));
        assert!(eden.contains(
            "player_1_button_l=\"engine:sdl,guid:030000005e0400008e02000010010000,port:0,button:4\""
        ));
        assert!(eden.contains(
            "player_2_button_a=\"engine:sdl,guid:030000004c050000e60c000000006800,port:1,button:1\""
        ));
        assert!(eden.contains("player_3_connected=false\n"));
        assert!(eden.contains("player_0_motionleft=\"engine:sdl,motion:0,port:0,guid:030000004c050000e60c000000006800\""));
        // Dolphin: SDL devices by name, three GameCube ports and Wii Remotes, gyro on the remote.
        let gc = read(&tmp.path().join("dolphin/GCPadNew.ini"));
        assert!(gc.contains("[GCPad1]\nDevice = SDL/0/DualSense Wireless Controller\n"));
        assert!(gc.contains("[GCPad3]\nDevice = SDL/1/DualSense Wireless Controller\n"));
        let main = read(&tmp.path().join("dolphin/Dolphin.ini"));
        assert!(main.contains("SIDevice2 = 6\nSIDevice3 = 0\n"), "{main}");
        let wii = read(&tmp.path().join("dolphin/WiimoteNew.ini"));
        assert!(wii.contains("IMUGyroscope/Yaw Right = `Gyro Yaw Right`\n"));
        assert!(wii.contains("[Wiimote4]\nSource = 0\n"));
        // Cemu: a GamePad with motion, Pro Controllers with their own ids (Home 11), no fourth.
        let cemu = |n: u8| {
            read(
                &tmp.path()
                    .join(format!("cemu/controllerProfiles/controller{n}.xml")),
            )
        };
        assert!(cemu(0).contains("<motion>true</motion>"));
        assert!(cemu(1).contains("<mapping>11</mapping>\n\t\t\t\t<button>5</button>"));
        assert!(!stale.exists());
        // A third PS1/PS2 player needs port 1's multitap; unseated pads are unplugged.
        let pcsx2 = read(&tmp.path().join("pcsx2/inis/PCSX2.ini"));
        assert!(
            pcsx2.contains("MultitapPort1 = true\nMultitapPort2 = false\n"),
            "{pcsx2}"
        );
        assert!(pcsx2.contains("[Pad4]\nType = None\n"));
        let duck = read(&tmp.path().join("duckstation/settings.ini"));
        assert!(duck.contains("MultitapMode = Port1Only\n"));
        let flycast = read(&tmp.path().join("flycast/emu.cfg"));
        assert!(flycast.contains("device1 = 0\ndevice2 = 0\ndevice3 = 0\ndevice4 = 10\n"));
        let rmg = read(&tmp.path().join("rmg/mupen64plus.cfg"));
        assert!(
            rmg.contains("[Rosalie's Mupen GUI - Input Plugin Profile 3]\nPluggedIn = False\n")
        );
        assert!(rmg.contains("ZTrigger_Data = \"4\"\n"));
        let ryujinx: serde_json::Value = serde_json::from_str(&read(&ryu)).unwrap();
        assert_eq!(ryujinx["version"], 70);
        assert_eq!(
            ryujinx["input_config"][2]["id"],
            "1-00000003-054c-0000-e60c-000000006800"
        );
        assert_eq!(ryujinx["input_config"][2]["player_index"], "Player3");
        // SDL 2 raw numbers: a HIDAPI pad's d-pad is buttons 11-14.
        let melon = read(&tmp.path().join("melonds/melonDS.toml"));
        assert!(
            melon.contains("L = 9\n") && melon.contains("Up = 11\n"),
            "{melon}"
        );
        let mgba = read(&tmp.path().join("mgba/config.ini"));
        assert!(mgba.contains("[gba.input.SDLB]\nkeyA = 1\n"), "{mgba}");
        assert!(mgba.contains("[gba.input-profile.DualSense Wireless Controller]\n"));
        assert!(
            read(&tmp.path().join("shadps4/config.json"))
                .contains("\"background_controller_input\": true")
        );
        // ares: SDL 3 raw numbers by GUID and slot, a HIDAPI pad's d-pad on its hat.
        let ares = read(&tmp.path().join("ares/settings.bml"));
        assert!(ares.contains("Input\n  Driver: SDL\n"), "{ares}");
        assert!(
            ares.contains("VirtualPad3\n  Pad.Up: 030057564c050000e60c000000006800/1/1/1/Lo;;\n")
        );
        assert!(ares.contains("  L-Bumper: 030081b85e0400008e02000010010000/0/3/4;;\n"));
        assert!(ares.contains("  L-Trigger: 030081b85e0400008e02000010010000/0/0/2/Hi;;\n"));
        // A missing Config.json is Ryujinx's to write.
        let fresh = tmp.path().join("fresh");
        let p = run(&c, "ryujinx", Os::Linux, &fresh, &players(three), &snaps);
        assert_eq!(knob(&p, "players").support, Support::Unsupported);
        assert!(!fresh.join("Config.json").exists());
    }

    #[test]
    fn windows_copies_get_their_own_backends_and_layouts() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let two = vec![
            Player {
                seat: 1,
                pad: PadRef::xbox360(0),
            },
            Player {
                seat: 2,
                pad: PadRef::xbox360(1),
            },
        ];
        let dolphin = tmp.path().join("Dolphin Emulator");
        let p = run(
            &c,
            "dolphin",
            Os::Windows,
            &dolphin,
            &players(two.clone()),
            &snaps,
        );
        assert_eq!(knob(&p, "players").support, Support::Applied, "{p:?}");
        let gc = read(&dolphin.join("Config/GCPadNew.ini"));
        assert!(
            gc.contains("[GCPad2]\nDevice = XInput/1/Gamepad\nButtons/A = `Button A`\n"),
            "{gc}"
        );
        assert!(gc.contains("Main Stick/Up = `Left Y+`\n"));
        assert!(!dolphin.join("GCPadNew.ini").exists());
        let a = run(&c, "dolphin", Os::Windows, &dolphin, &everything(), &snaps);
        assert_eq!(knob(&a, "video.scale").support, Support::Applied);
        assert!(
            read(&dolphin.join("Config/GFX.ini"))
                .contains("[Settings]\nInternalResolution = 2\nAspectRatio = 1\n")
        );
        assert!(
            read(&dolphin.join("Config/Dolphin.ini")).contains("[Display]\nFullscreen = True\n")
        );

        let ra = tmp.path().join("RetroArch");
        run(&c, "retroarch", Os::Windows, &ra, &players(two), &snaps);
        let cfg = read(&ra.join("retroarch.cfg"));
        assert_eq!(
            cfg,
            "input_joypad_driver = \"xinput\"\ninput_player1_joypad_index = \"0\"\ninput_player2_joypad_index = \"1\"\n"
        );

        let xemu = tmp.path().join("xemu");
        let p = run(&c, "xemu", Os::Windows, &xemu, &players(one()), &snaps);
        let k = knob(&p, "players");
        assert_eq!(k.support, Support::Partial);
        assert!(k.note.as_deref().unwrap().contains("GUID"));

        // RPCS3 keeps config.yml and the input configs under config/ on Windows.
        let rpcs3 = tmp.path().join("RPCS3");
        run(&c, "rpcs3", Os::Windows, &rpcs3, &players(one()), &snaps);
        assert!(
            rpcs3
                .join("config/input_configs/global/Default.yml")
                .is_file()
        );
        run(&c, "rpcs3", Os::Windows, &rpcs3, &everything(), &snaps);
        assert!(rpcs3.join("config/config.yml").is_file());

        // Snes9x's Mac app keeps no settings file: honest, not a crash.
        let snes9x = tmp.path().join("snes9x");
        let a = run(&c, "snes9x", Os::Macos, &snes9x, &everything(), &snaps);
        let k = knob(&a, "video.fullscreen");
        assert_eq!(k.support, Support::Unsupported);
        assert!(k.note.as_deref().unwrap().contains("macos"));

        // Dolphin's Mac user folder holds Config/, as on Windows.
        let mac = tmp.path().join("Dolphin-mac");
        run(&c, "dolphin", Os::Macos, &mac, &everything(), &snaps);
        assert!(mac.join("Config/Dolphin.ini").is_file());
    }

    #[test]
    fn automatic_and_unsupported_emulators_say_so_without_touching_anything() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let root = tmp.path().join("ppsspp");
        let p = run(&c, "ppsspp", Os::Linux, &root, &players(one()), &snaps);
        assert_eq!(knob(&p, "players").support, Support::Partial);
        assert!(p.steps.is_empty());
        let p = run(&c, "scummvm", Os::Linux, &root, &players(one()), &snaps);
        assert_eq!(knob(&p, "players").support, Support::Unsupported);
        assert!(!root.exists());
        assert!(outstanding(&snaps).is_empty());
        let xemu = tmp.path().join("xemu");
        let five: Vec<Player> = (1..=5u8)
            .map(|seat| Player {
                seat,
                pad: PadRef::xbox360(u32::from(seat) - 1),
            })
            .collect();
        let p = run(&c, "xemu", Os::Linux, &xemu, &players(five), &snaps);
        let k = knob(&p, "players");
        assert_eq!(k.support, Support::Partial);
        assert!(
            k.note.as_deref().unwrap().contains("seat 5 left out"),
            "{k:?}"
        );
    }

    #[test]
    fn yaml_xml_and_json_emulators_take_the_video_knobs() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");

        let rpcs3 = tmp.path().join("rpcs3");
        let a = run(&c, "rpcs3", Os::Linux, &rpcs3, &everything(), &snaps);
        assert!(
            a.knobs.iter().all(|k| k.support == Support::Applied),
            "{a:?}"
        );
        assert_eq!(
            read(&rpcs3.join("config.yml")),
            "Miscellaneous:\n  Start games in fullscreen mode: true\nVideo:\n  Resolution Scale: 200\n  VSync Mode: Full\n  Aspect ratio: 16:9\nSystem:\n  License Area: SCEA\n"
        );

        let cemu = tmp.path().join("cemu");
        let a = run(&c, "cemu", Os::Linux, &cemu, &everything(), &snaps);
        for k in ["video.scale", "region"] {
            assert_eq!(knob(&a, k).support, Support::Unsupported, "{k}");
        }
        // Cemu keeps no start-fullscreen setting: its `-f` goes on the launch command.
        let full = knob(&a, "video.fullscreen");
        assert_eq!(full.support, Support::Applied);
        assert!(full.note.as_deref().unwrap().starts_with("on launch"));
        assert_eq!(full.file, None);
        assert_eq!(
            read(&cemu.join("settings.xml")),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<content>\n\t<Graphic>\n\t\t<VSync>1</VSync>\n\t\t<FullscreenScaling>0</FullscreenScaling>\n\t</Graphic>\n</content>\n"
        );

        let ryu = tmp.path().join("Ryujinx");
        let a = run(&c, "ryujinx", Os::Linux, &ryu, &everything(), &snaps);
        assert_eq!(knob(&a, "video.vsync").support, Support::Unsupported);
        assert_eq!(
            read(&ryu.join("Config.json")),
            "{\n  \"system_region\": \"USA\",\n  \"aspect_ratio\": \"Fixed16x9\",\n  \"res_scale\": 2,\n  \"start_fullscreen\": true\n}\n"
        );

        let vita = tmp.path().join("Vita3K");
        run(&c, "vita3k", Os::Linux, &vita, &everything(), &snaps);
        assert_eq!(
            read(&vita.join("config.yml")),
            "boot-apps-full-screen: true\nresolution-multiplier: 2\nv-sync: true\nstretch_the_display_area: false\n"
        );
    }

    #[test]
    fn an_output_lifts_a_scale_at_one_and_keeps_the_players_own() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");

        // Unset is 1×: 1280×720 fills 5120×1440's height at 2×. RPCS3 has no update check.
        let rpcs3 = tmp.path().join("rpcs3");
        let a = run(&c, "rpcs3", Os::Linux, &rpcs3, &screen(5120, 1440), &snaps);
        assert_eq!(knob(&a, "video.scale").support, Support::Applied, "{a:?}");
        assert_eq!(knob(&a, "update_check").support, Support::Unsupported);
        assert_eq!(
            read(&rpcs3.join("config.yml")),
            "Video:\n  Resolution Scale: 200\n"
        );

        // A scale the player set stays, and so does one at 1× on a screen 1× already fits.
        let own = "Video:\n  Resolution Scale: 300\n";
        std::fs::write(rpcs3.join("config.yml"), own).unwrap();
        let a = run(&c, "rpcs3", Os::Linux, &rpcs3, &screen(5120, 1440), &snaps);
        let k = knob(&a, "video.scale");
        assert!(
            k.note.as_deref().unwrap().contains("3×, the player's own"),
            "{k:?}"
        );
        assert_eq!(read(&rpcs3.join("config.yml")), own);
        std::fs::write(
            rpcs3.join("config.yml"),
            "Video:\n  Resolution Scale: 100\n",
        )
        .unwrap();
        let a = run(&c, "rpcs3", Os::Linux, &rpcs3, &screen(1280, 720), &snaps);
        assert!(a.steps.is_empty(), "{a:?}");

        // Lichii as it ships: 1× marked default, handheld (720p at 1×), its own update check on.
        // 5120×1440 is 2×. Docked, 1× is 1080p: 1.5× is the first step to reach 1440 lines.
        let root = tmp.path().join("home/.local/share/lichii");
        let qt = tmp.path().join("home/.config/lichii/qt-config.ini");
        std::fs::create_dir_all(qt.parent().unwrap()).unwrap();
        let shipped = |mode: u8| {
            format!(
                "[Renderer]\nresolution_setup\\default=true\nresolution_setup=3\n\n\
                 [System]\nuse_docked_mode\\default=true\nuse_docked_mode={mode}\n\n\
                 [UI]\ncheck_for_updates\\default=true\ncheck_for_updates=true\n"
            )
        };
        std::fs::write(&qt, shipped(0)).unwrap();
        run(&c, "lichii", Os::Linux, &root, &screen(5120, 1440), &snaps);
        let text = read(&qt);
        assert!(
            text.contains("resolution_setup\\default=false\nresolution_setup=6\n"),
            "{text}"
        );
        assert!(
            text.contains("check_for_updates\\default=false\ncheck_for_updates=false\n"),
            "{text}"
        );
        std::fs::write(&qt, shipped(1)).unwrap();
        let a = run(&c, "lichii", Os::Linux, &root, &screen(5120, 1440), &snaps);
        let k = knob(&a, "video.scale");
        assert_eq!(k.note.as_deref(), Some("1.5× for 5120×1440"), "{k:?}");
        assert!(read(&qt).contains("resolution_setup=5\n"));
    }

    #[test]
    fn each_scale_shape_reaches_the_screen() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let fit = |id: &str, w, h| {
            let a = run(
                &c,
                id,
                Os::Linux,
                &tmp.path().join(id),
                &screen(w, h),
                &snaps,
            );
            let k = knob(&a, "video.scale").clone();
            let text = k.file.as_deref().map(read).unwrap_or_default();
            (k.note.unwrap_or_default(), text)
        };
        // RPCS3 snaps to 25%: 1080p is 150%, not 200%.
        let (note, text) = fit("rpcs3", 1920, 1080);
        assert_eq!(note, "1.5× for 1920×1080");
        assert!(text.contains("Resolution Scale: 150"), "{text}");
        // Dolphin's 640-wide picture shown 16:9 on 1440p needs 2560 across.
        let (note, text) = fit("dolphin", 2560, 1440);
        assert_eq!(note, "4× for 2560×1440");
        assert!(text.contains("InternalResolution = 4"), "{text}");
        // ares has 1×, 2× and 4×: a screen past 4× gets the top step.
        let (note, text) = fit("ares", 5120, 1440);
        assert_eq!(note, "4× for 5120×1440");
        assert!(text.contains("Quality: UHD"), "{text}");
        // Supermodel draws at the screen's own size; a size the player set stays.
        let (note, text) = fit("supermodel", 5120, 1440);
        assert_eq!(note, "drawn at 5120×1440");
        assert!(
            text.contains("XResolution = 5120") && text.contains("YResolution = 1440"),
            "{text}"
        );
        let a = run(
            &c,
            "supermodel",
            Os::Linux,
            &tmp.path().join("supermodel"),
            &screen(1920, 1080),
            &snaps,
        );
        let k = knob(&a, "video.scale");
        assert_eq!(
            k.note.as_deref(),
            Some("5120 wide, the player's own, stays"),
            "{k:?}"
        );
        // Flycast counts lines and its menu steps by 240: 1080p is 1200, not 1440.
        let (note, text) = fit("flycast", 1920, 1080);
        assert_eq!(note, "2.5× for 1920×1080");
        assert!(text.contains("rend.Resolution = 1200"), "{text}");
        let seed = |id: &str, rel: &str, text: &str| {
            let p = tmp.path().join(id).join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
        };
        // PPSSPP's own 2× on Linux is raised like 1×: 272 lines reach 1440 at 6×.
        seed(
            "ppsspp",
            "PSP/SYSTEM/ppsspp.ini",
            "[Graphics]\nInternalResolution = 2\n",
        );
        let (note, text) = fit("ppsspp", 2560, 1440);
        assert_eq!(note, "6× for 2560×1440");
        assert!(text.contains("InternalResolution = 6"), "{text}");
        // Ryujinx handheld is 720p at 1×; docked 1080p already fits a 1080p screen.
        seed(
            "ryujinx",
            "Config.json",
            r#"{"res_scale": 1, "docked_mode": false}"#,
        );
        assert_eq!(fit("ryujinx", 1920, 1080).0, "2× for 1920×1080");
        seed(
            "ryujinx",
            "Config.json",
            r#"{"res_scale": 1, "docked_mode": true}"#,
        );
        assert_eq!(fit("ryujinx", 1920, 1080).0, "1× already fits 1920×1080");
        // Azahar side by side is 720×240 at 1×: 1440 lines need 6×.
        seed(
            "azahar",
            "qt-config.ini",
            "[Layout]\nlayout_option\\default=false\nlayout_option=3\n",
        );
        assert_eq!(fit("azahar", 5120, 1440).0, "6× for 5120×1440");
    }

    #[test]
    fn the_scale_reaches_every_pixel_the_picture_covers() {
        use crate::model::Size;
        let need = |native, aspects: &[[u32; 2]], width, height| {
            let n = knobs::cover(native, aspects, Size { width, height });
            (n * 100.0).round() / 100.0
        };
        assert_eq!(
            need([1280, 720], &[], 5120, 1440),
            2.0,
            "the height runs out"
        );
        assert_eq!(
            need([1920, 1080], &[], 2560, 1440),
            1.33,
            "1080p short of 1440p"
        );
        assert_eq!(
            need([1280, 720], &[], 2732, 2048),
            2.13,
            "a 4:3 tablet: the width"
        );
        let ps2 = [[4, 3], [16, 9]];
        assert_eq!(
            need([640, 448], &ps2, 2560, 1440),
            4.0,
            "16:9 shown 2560 wide"
        );
        assert_eq!(
            need([640, 448], &ps2, 1600, 1200),
            2.68,
            "4:3 shown 1200 tall"
        );
    }

    #[test]
    fn ini_emulators_take_the_video_knobs_in_their_own_spelling() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");

        let pcsx2 = tmp.path().join("pcsx2");
        run(&c, "pcsx2", Os::Linux, &pcsx2, &everything(), &snaps);
        assert_eq!(
            read(&pcsx2.join("inis/PCSX2.ini")),
            "[UI]\nStartFullscreen = true\n\n[EmuCore/GS]\nupscale_multiplier = 2\nVsyncEnable = true\nAspectRatio = 16:9\n"
        );

        let ra = tmp.path().join("retroarch");
        run(&c, "retroarch", Os::Linux, &ra, &everything(), &snaps);
        assert_eq!(
            read(&ra.join("retroarch.cfg")),
            "video_fullscreen = \"true\"\nvideo_vsync = \"true\"\naspect_ratio_index = \"1\"\n"
        );

        // Eden and Lichii: Qt spelling on a fresh file, a scale table (Res2X is 6 of
        // ResolutionSetup), `{config}` beside a data root.
        for id in ["eden", "lichii"] {
            let root = tmp.path().join(format!("home/.local/share/{id}"));
            let a = run(&c, id, Os::Linux, &root, &everything(), &snaps);
            assert_eq!(knob(&a, "video.vsync").support, Support::Partial);
            let qt = read(&tmp.path().join(format!("home/.config/{id}/qt-config.ini")));
            assert!(
                qt.starts_with("[UI]\nfullscreen=true\nfullscreen\\default=false\n"),
                "{qt}"
            );
            assert!(
                qt.contains(
                    "[Renderer]\nresolution_setup=6\nresolution_setup\\default=false\nuse_vsync=2\n"
                ),
                "{qt}"
            );
            assert!(
                qt.contains("[System]\nregion_index=1\nregion_index\\default=false\n"),
                "{qt}"
            );
        }

        // Flycast: lines, yes/no, the region table; the 16:9 hack is partial.
        let fly = tmp.path().join("flycast");
        let a = run(&c, "flycast", Os::Linux, &fly, &everything(), &snaps);
        assert_eq!(knob(&a, "video.aspect").support, Support::Partial);
        assert_eq!(
            read(&fly.join("emu.cfg")),
            "[window]\nfullscreen = yes\n\n[config]\nrend.Resolution = 960\nrend.vsync = yes\nrend.WideScreen = yes\nDreamcast.Region = 1\nDreamcast.Broadcast = 0\n"
        );

        // Xenia: a second key with the same value; shadPS4: a second key with its own bool.
        let xenia = tmp.path().join("Xenia");
        run(&c, "xenia-canary", Os::Linux, &xenia, &everything(), &snaps);
        assert!(read(&xenia.join("xenia-canary.config.toml")).contains(
            "[GPU]\ndraw_resolution_scale_x = 2\ndraw_resolution_scale_y = 2\nvsync = true\n"
        ));
        let shad = tmp.path().join("home/.local/share/shadPS4");
        std::fs::create_dir_all(&shad).unwrap();
        let before = "{\n  \"General\": {\n    \"volume_slider\": 100\n  },\n  \"GPU\": {\n    \"full_screen\": false,\n    \"full_screen_mode\": \"Windowed\"\n  }\n}\n";
        std::fs::write(shad.join("config.json"), before).unwrap();
        run(&c, "shadps4", Os::Linux, &shad, &everything(), &snaps);
        assert_eq!(
            read(&shad.join("config.json")),
            before
                .replace("\"full_screen\": false", "\"full_screen\": true")
                .replace("\"Windowed\"", "\"Fullscreen\"")
        );

        // melonDS: the scale selects the renderer that scales, and says so.
        let melon = tmp.path().join("melonDS");
        let a = run(&c, "melonds", Os::Linux, &melon, &everything(), &snaps);
        let k = knob(&a, "video.scale");
        assert_eq!(k.support, Support::Partial);
        assert!(k.note.as_deref().unwrap().contains("OpenGL"));
        assert!(read(&melon.join("melonDS.toml")).contains("[3D.GL]\nScaleFactor = 2\n"));
        assert!(read(&melon.join("melonDS.toml")).contains("[3D]\nRenderer = 1\n"));
        assert_eq!(knob(&a, "video.fullscreen").support, Support::Applied);

        let duck = tmp.path().join("duckstation");
        run(&c, "duckstation", Os::Linux, &duck, &everything(), &snaps);
        let ini = read(&duck.join("settings.ini"));
        assert!(ini.contains("[Console]\nRegion = NTSC-U\n"), "{ini}");
        assert!(
            ini.contains("[Display]\nVSync = true\nAspectRatio = 16:9\n"),
            "{ini}"
        );
    }

    #[test]
    fn out_of_range_and_unknown_values_are_reported_not_written() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snaps");
        let root = tmp.path().join("pcsx2");
        let patch = Patch {
            video: Some(Video {
                scale: Some(13),
                ..Default::default()
            }),
            ..Default::default()
        };
        let a = run(&c, "pcsx2", Os::Linux, &root, &patch, &snaps);
        let k = knob(&a, "video.scale");
        assert_eq!(k.support, Support::Unsupported);
        assert_eq!(k.note.as_deref(), Some("13× is outside pcsx2's 1×–12×"));
        assert!(a.steps.is_empty() && !root.exists());

        let patch = Patch {
            region: Some(Region::Auto),
            ..Default::default()
        };
        let a = run(
            &c,
            "rpcs3",
            Os::Linux,
            &tmp.path().join("rpcs3"),
            &patch,
            &snaps,
        );
        assert_eq!(
            knob(&a, "region").note.as_deref(),
            Some("rpcs3 has no region auto")
        );

        let a = run(
            &c,
            "mgba",
            Os::Linux,
            &tmp.path().join("mgba"),
            &everything(),
            &snaps,
        );
        assert!(
            knob(&a, "video.scale")
                .note
                .as_deref()
                .unwrap()
                .contains("2D")
        );
        assert_eq!(knob(&a, "video.fullscreen").support, Support::Applied);

        let patch = Patch {
            native: vec![
                Native {
                    file: "main".into(),
                    section: "EmuCore/GS".into(),
                    key: "upscale_multiplier".into(),
                    value: "1.5".into(),
                },
                Native {
                    file: "nope".into(),
                    section: String::new(),
                    key: "k".into(),
                    value: "v".into(),
                },
            ],
            ..Default::default()
        };
        let a = run(&c, "pcsx2", Os::Linux, &root, &patch, &snaps);
        assert_eq!(
            knob(&a, "native:main:upscale_multiplier").support,
            Support::Applied
        );
        assert_eq!(knob(&a, "native:nope:k").support, Support::Unsupported);
        assert_eq!(
            read(&root.join("inis/PCSX2.ini")),
            "[EmuCore/GS]\nupscale_multiplier = 1.5\n"
        );

        let no_root = Install {
            config_root: None,
            ..install("pcsx2", &root)
        };
        let a = apply(
            c.get("pcsx2").unwrap(),
            Os::Linux,
            &no_root,
            None,
            &everything(),
            &snaps,
            &FakeRunner::default(),
        );
        assert!(a.failed() && a.knobs.is_empty());
    }

    #[test]
    fn a_bom_and_crlf_survive_an_apply() {
        let c = Catalog::embedded().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("pcsx2");
        let ini = root.join("inis/PCSX2.ini");
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        std::fs::write(&ini, "\u{feff}[UI]\r\nSettingsVersion = 1\r\n").unwrap();
        let patch = Patch {
            video: Some(Video {
                fullscreen: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        run(
            &c,
            "pcsx2",
            Os::Linux,
            &root,
            &patch,
            &tmp.path().join("snaps"),
        );
        assert_eq!(
            read(&ini),
            "\u{feff}[UI]\r\nSettingsVersion = 1\r\nStartFullscreen = true\r\n"
        );
    }

    #[test]
    fn the_support_matrix_covers_every_knob_of_every_entry() {
        let c = Catalog::embedded().unwrap();
        for e in c.entries() {
            let s = support(e);
            assert_eq!(s.len(), KNOBS.len() + 1, "{}", e.id);
            for name in KNOBS.iter().copied().chain(std::iter::once("players")) {
                let k = s.iter().find(|k| k.knob == name).unwrap();
                if k.support == Support::Unsupported {
                    assert!(
                        k.note.is_some(),
                        "{}: {name} is unsupported without a reason",
                        e.id
                    );
                }
            }
        }
        let by = |id: &str, knob: &str| {
            support(c.get(id).unwrap())
                .into_iter()
                .find(|k| k.knob == knob)
                .unwrap()
        };
        assert_eq!(by("pcsx2", "video.fullscreen").support, Support::Applied);
        assert_eq!(by("pcsx2", "region").support, Support::Unsupported);
        assert_eq!(by("pcsx2", "players").support, Support::Applied);
        assert_eq!(by("ppsspp", "players").support, Support::Partial);
        assert_eq!(by("ryujinx", "players").support, Support::Applied);
        let aspect = by("rpcs3", "video.aspect");
        assert_eq!(aspect.support, Support::Partial);
        assert_eq!(aspect.note.as_deref(), Some("only 16:9, 4:3"));
        let scale = by("xenia-canary", "video.scale");
        assert_eq!(scale.note.as_deref(), Some("1×–3×"));
    }
}
