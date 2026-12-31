//! The types every layer shares. Catalog entries are what `catalog/emulators/*.json` deserialize
//! into, strictly; `Install`/`Installed` describe emulators on a machine. Everything here is
//! plain data: serde both ways, JSON Schema, no I/O.
use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The operating systems hermir knows. `macos` has schema slots and no entries yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    /// Linux: Flatpak first, release builds where the project ships them.
    Linux,
    /// Windows: the project's own release builds.
    Windows,
    /// macOS: in the schema, no channels yet.
    Macos,
}

impl Os {
    /// The OS this build runs on.
    pub fn current() -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }

    /// `linux`, `windows` or `macos`, as the catalog and the CLI spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Windows => "windows",
            Os::Macos => "macos",
        }
    }
}

impl std::fmt::Display for Os {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Os {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Os, String> {
        match s {
            "linux" => Ok(Os::Linux),
            "windows" => Ok(Os::Windows),
            "macos" => Ok(Os::Macos),
            other => Err(format!("unknown os {other}; linux, windows or macos")),
        }
    }
}

/// One slot per OS. A missing key is `None`: honest "not offered here".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerOs<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    /// The Linux value.
    pub linux: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// The Windows value.
    pub windows: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// The macOS value.
    pub macos: Option<T>,
}

impl<T> Default for PerOs<T> {
    fn default() -> Self {
        PerOs {
            linux: None,
            windows: None,
            macos: None,
        }
    }
}

impl<T> PerOs<T> {
    /// The value for `os`, if any.
    pub fn get(&self, os: Os) -> Option<&T> {
        match os {
            Os::Linux => self.linux.as_ref(),
            Os::Windows => self.windows.as_ref(),
            Os::Macos => self.macos.as_ref(),
        }
    }
}

/// A catalog entry: one emulator, as `catalog/emulators/<id>.json` spells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Lowercase, `[a-z0-9-]`, equal to the file name.
    pub id: String,
    /// The emulator's name, as its project writes it.
    pub name: String,
    /// Platform ids from `catalog/platforms.json`.
    pub platforms: Vec<String>,
    /// SPDX expression of the emulator's own licence.
    pub license: String,
    /// Why this entry carries no install channel, when that is deliberate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_install: Option<String>,
    /// It opens a game inside a `.zip` or `.7z` itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archives: bool,
    /// Where to get it, per OS. Empty means detect-and-configure only.
    #[serde(default)]
    pub channels: PerOs<Channel>,
    /// How to find a copy the user installed, per OS.
    #[serde(default)]
    pub detect: PerOs<Detect>,
    /// Where the emulator keeps its config and data, per install kind. `<app>` is the exe's
    /// directory (on macOS the folder holding `X.app`), `~` the home, `%VAR%` and `$VAR`
    /// environment variables.
    #[serde(default)]
    pub roots: Roots,
    /// How to start it with a game.
    pub launch: Launch,
    /// Where the emulator reads firmware, and what each platform needs there. The folder is
    /// created at install, so a consumer can be granted exactly that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<Firmware>,
    /// The answers to what a fresh copy asks before it plays anything (a setup wizard, a
    /// welcome box), per OS. `prepare` writes them; each one is what clicking through writes.
    #[serde(default)]
    pub first_run: PerOs<Vec<FirstRun>>,
    /// How a copy is configured: its settings files, where each neutral knob lands in them,
    /// how its player bindings are written. Absent while nothing is described yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Config>,
    /// How a copy runs on settings of its own, the player's left alone: the emulator's flag
    /// for another config file or folder. Absent where the emulator has none; a profile then
    /// is the in-place, snapshotted patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileSupport>,
    /// Where the player's progress is, per platform id, or `*` for every platform the entry
    /// has: each platform's folders, or why they are not known yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saves: BTreeMap<String, PlatformSaves>,
    /// How a game's add-ons reach the emulator, per platform id: its updates and its DLC.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub content: BTreeMap<String, PlatformContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// What to know about it that fits no other field.
    pub notes: Option<String>,
}

/// One platform's add-ons: how an update and a DLC are installed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlatformContent {
    /// A game update (a patch the publisher released).
    pub update: ContentMethod,
    /// Downloadable content.
    pub dlc: ContentMethod,
}

/// How one kind of add-on is installed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum ContentMethod {
    /// Not installable by hermir; the reason, in a phrase a UI shows.
    Unsupported {
        /// Why, and what the player does instead.
        unsupported: String,
    },
    /// The emulator's own installer: the file goes on its command line, and its exit status is
    /// the verdict.
    Installer {
        /// Arguments, `{file}` the add-on.
        install: Vec<String>,
    },
    /// Code that reads the add-on and puts or registers it where the emulator looks: an adapter
    /// in `content.rs`.
    Adapter {
        /// The adapter's name.
        adapter: String,
    },
}

impl ContentMethod {
    /// Whether the emulator reads the add-on where it lies, so the file must stay there:
    /// Ryujinx registers the file, Eden and Lichii scan its folder. Every other way copies it
    /// in or runs an installer on it.
    pub fn keeps_path(&self) -> bool {
        matches!(self, ContentMethod::Adapter { adapter } if adapter == "ryujinx" || adapter == "eden")
    }
}

/// What installing one add-on did (`EmulatorHandle::install_content`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ContentStep {
    /// The file or folder handed in.
    pub source: PathBuf,
    /// Where it went, or what was registered.
    pub target: PathBuf,
    /// What happened.
    pub outcome: StepOutcome,
    /// Why, when it did not apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One platform's firmware on a copy (`EmulatorHandle::firmware_status`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FirmwareStatus {
    /// The platform.
    pub platform: String,
    /// What the catalog says the platform needs.
    pub need: FirmwareNeed,
    /// Where the emulator reads it on this copy, when it is a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    /// The files there that match, each with whether its MD5 is a known good dump.
    pub found: Vec<FirmwareFile>,
    /// The need is met: a file matches and none of the known hashes rules it out, or it is
    /// optional.
    pub ok: bool,
}

/// One firmware file on a copy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FirmwareFile {
    /// Its path.
    pub path: PathBuf,
    /// MD5, hex.
    pub md5: String,
    /// `Some(true)` a known good dump, `Some(false)` named right but not a dump the catalog
    /// knows, `None` the catalog lists no hashes for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<bool>,
}

/// One platform's saves in the catalog: its folders, or why they are not known.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum PlatformSaves {
    /// Not known yet: the note says why, in a phrase a UI shows.
    Unknown {
        /// Why.
        unknown: String,
    },
    /// The folders, in the order a UI lists them.
    Dirs(Vec<SaveDir>),
}

/// What a save folder holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum SaveKind {
    /// The games' own saves: battery RAM, a console's save data, a virtual drive's.
    Save,
    /// Memory card images the games save to.
    Memcard,
    /// Save states: the emulator's snapshots of a running game.
    State,
}

/// One folder of saves, as the catalog describes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveDir {
    /// What it holds.
    pub kind: SaveKind,
    /// Relative to the config root; `{data}/` at the start is the data directory beside it
    /// (`~/.local/share/<x>` for `~/.config/<x>`, a Flatpak's `data/<x>` for its `config/<x>`,
    /// the root itself elsewhere); `{game}` alone is beside each game file. Left out when only
    /// `setting` says where (a disk image the player picks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<FilePath>,
    /// The files in it that are saves, a glob (`*.ps2`); all of them when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// One file or folder per game, rather than one every game shares (a memory card).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub per_game: bool,
    /// The setting a player moves the folder with: read first, `path` when it is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<SaveSetting>,
    /// What to know about the layout inside, in a phrase a UI shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// How the folder splits into units a sync client moves one at a time. Absent: hermir only
    /// says where the folder is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<Units>,
}

/// How a save folder splits into units. A unit is named for what it is, so the same save keeps
/// its name on every machine: a file by its path (`USA/Card A/x.gci` → `USA__Card A__x.gci`),
/// a folder by its path and `.tar`, or as the folder's adapter names it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Units {
    /// Each file is a unit, or each folder `depth` levels down.
    pub shape: UnitShape,
    /// Folders only: how many levels below the save folder a unit's folder sits; 1 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    /// Folders only: globs of the paths inside a unit that are the save; the rest beside it (a
    /// title's DLC in Xenia's content folder) is neither packed nor touched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    /// Leads every unit name of this folder (`00010004`), so two folders of one shape keep
    /// their units apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<String>,
    /// Globs of the files that hold every game's data at once (a shared memory card).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<String>,
    /// The adapter that names this folder's units, where a folder is not named for its save
    /// (`ryujinx`, `eden`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// The emulator writes an empty save the first time a game starts: a unit this machine has
    /// never synced is that empty save, not the player's progress.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub written_at_start: bool,
}

/// What one unit is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum UnitShape {
    /// One file.
    #[default]
    Files,
    /// One folder, moved as a tar.
    Folders,
}

/// One unit of saves on a copy (`EmulatorHandle::units`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SaveUnit {
    /// What it holds.
    pub kind: SaveKind,
    /// Its name, the same on every machine; `.tar` ends a folder's.
    pub name: String,
    /// It holds every game's data at once (a shared memory card), not one game's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// The emulator writes an empty one when a game first starts (see [`Units`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub written_at_start: bool,
    /// Bytes in it.
    pub size: u64,
    /// Files in it.
    pub files: u32,
    /// Its newest file's modification time, milliseconds since 1970: with `size` and `files`, a
    /// stamp that changes when the save does.
    pub modified: u64,
    /// Where it is on this machine.
    pub path: PathBuf,
}

/// What exporting a unit wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExportedUnit {
    /// The unit.
    pub name: String,
    /// The file written: the save itself, or a tar of the folder. A tar's headers carry no time,
    /// owner or mode, so the same save is the same bytes on every machine.
    pub file: PathBuf,
    /// Its size.
    pub size: u64,
    /// MD5 of the file, hex: what RomM compares saves by.
    pub md5: String,
}

/// A key of one of the entry's config files that names a save folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveSetting {
    /// The catalog's name for the file.
    pub file: String,
    /// The section, `""` for the top level.
    #[serde(default)]
    pub section: String,
    /// The key.
    pub key: String,
    /// The folder under the one the key names (Cemu's `usr/save` under its `mlc_path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<String>,
    /// Values that mean "the default folder", besides an empty one (RetroArch's `default`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
}

/// One platform's saves on a copy (`EmulatorHandle::saves`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Saves {
    /// The platform id.
    pub platform: String,
    /// Each folder, resolved.
    pub locations: Vec<SaveLocation>,
    /// Why the catalog does not know, when it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
}

/// One folder of saves on a copy, resolved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SaveLocation {
    /// What it holds.
    pub kind: SaveKind,
    /// Where it is; `None` beside each game (`beside_game`), or when this copy's root is not
    /// known, or nothing names it yet (`note` says).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// The saves are beside each game file, wherever the games are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub beside_game: bool,
    /// The files in it that are saves, a glob; all of them when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// One file or folder per game.
    pub per_game: bool,
    /// The path is the one the emulator's settings name: the player moved it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_setting: bool,
    /// The folder is there now; some appear only at the first save.
    pub exists: bool,
    /// What to know about the layout inside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// What `apply` may write into a copy, as the catalog describes it: data, so an emulator with
/// plain `key = value` settings needs no code at all.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Named files under the config root. Knobs, adapters and `Patch::native` refer to them
    /// by name; `main` is the conventional name of the settings file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, ConfigFile>,
    /// Knob → where it lands, or why it cannot. The knobs are [`KNOBS`]; one not listed here
    /// is reported as not described.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub knobs: BTreeMap<String, Knob>,
    /// How player bindings are written. Absent: not described.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub players: Option<PlayersSupport>,
}

/// The neutral knobs, in the order `support` lists them.
pub const KNOBS: &[&str] = &[
    "video.fullscreen",
    "video.scale",
    "video.vsync",
    "video.aspect",
    "region",
    "audio.device",
    "audio.latency_ms",
    "update_check",
];

/// One settings file of an emulator.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Relative to the config root, for every OS or per OS where the layout differs.
    /// `{config}/` at the start is the settings directory beside a data root: `~/.config/<x>`
    /// for `~/.local/share/<x>`, a Flatpak's `config/<x>` for its `data/<x>`, the root itself
    /// elsewhere.
    pub path: FilePath,
    /// How the file is edited.
    pub format: Format,
    /// XML: the document element the keys hang off (Cemu's `content`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// INI: the emulator matches section and key names whatever their case (Dolphin), so a
    /// file that spells `[ui]` is edited there rather than given a second `[UI]`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub case_insensitive: bool,
    /// INI: the file the emulator's Flatpak ships for a new one to start from, relative to
    /// `/app` (RetroArch's `etc/retroarch.cfg`, which names the folders of all it ships). The
    /// emulator reads it only while it has no file of its own, so a file hermir makes starts
    /// from it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton: Option<String>,
}

/// A path for every OS, or one per OS.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FilePath {
    /// One path on every OS.
    Same(String),
    /// A path per OS.
    PerOs(PerOs<String>),
}

impl FilePath {
    /// The path on `os`, if the file exists there.
    pub fn get(&self, os: Os) -> Option<&str> {
        match self {
            FilePath::Same(p) => Some(p),
            FilePath::PerOs(p) => p.get(os).map(String::as_str),
        }
    }

    /// Every path spelled, for validation.
    pub fn all(&self) -> Vec<&str> {
        match self {
            FilePath::Same(p) => vec![p],
            FilePath::PerOs(p) => [&p.linux, &p.windows, &p.macos]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect(),
        }
    }
}

/// How a settings file is patched. Each is a line editor that leaves everything else alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Format {
    /// `key = value` under `[section]`: ini, flat TOML, RetroArch's cfg. An empty section is
    /// the top of the file.
    Ini,
    /// Qt's ini: every key written gets its `key\default=false` companion, or Qt ignores it.
    Qt,
    /// Two-level YAML: `Section:` then `  Key: value`; an empty section is the top level.
    Yaml,
    /// ares's BML: `Section` then `  Key: value`.
    Bml,
    /// Elements by path under the file's `root`; `section` is the path between root and key,
    /// `/`-separated, empty for a child of the root.
    Xml,
    /// A key of the root object, or of the object `section` names directly under it.
    Json,
}

/// Where a neutral knob lands in an emulator's files, or why it cannot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum Knob {
    /// The emulator has no such setting; the note is what a UI shows.
    Unsupported {
        /// Why, in a phrase a UI shows.
        unsupported: String,
    },
    /// The emulator takes the setting only as a launch flag: `video.fullscreen` through the
    /// launch template's `{fullscreen:…}`. `apply` reports it applied on launch; `launch`
    /// renders it from the request's patch.
    Launch {
        /// Always `launch`.
        via: Via,
        /// What to know, in a phrase a UI shows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Where the knob lands and how it is spelled.
    Bound(Box<Binding>),
}

/// Where a knob that is not in a file goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// Into the launch command.
    Launch,
}

/// One knob bound to one key, with the spelling the emulator expects, by the knob's type:
/// `bool` for `video.fullscreen`, `video.vsync` and `update_check`, `values` for `video.aspect`
/// and `region`, `scale` for `video.scale`, `text` for `audio.device` (with `values` for
/// `default`) and `audio.latency_ms` (with a `range`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// A name from `files`.
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    /// The section (INI), the key path above the key (YAML, XML), or the object under the root
    /// (JSON); empty for the top level.
    pub section: String,
    /// The key itself.
    pub key: String,
    /// `[true, false]` as the emulator spells them (`True`/`False`, `1`/`0`, `yes`/`no`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bool: Option<[String; 2]>,
    /// Neutral value → the emulator's literal, quotes included where its format wants them.
    /// A neutral value missing here is unsupported, and says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// How `video.scale`'s multiple is spelled.
    pub scale: Option<Scale>,
    /// `video.scale`: the picture this emulator draws at 1×, width and height, which
    /// `Video::output` fits to a screen. Absent: `output` leaves the scale alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<[u32; 2]>,
    /// `video.scale`: a key of the same file whose value picks the 1× picture instead of
    /// `native`. Eden's 1× is 720p handheld and 1080p docked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_by: Option<NativeBy>,
    /// `video.scale`: literals the emulator writes as its own default besides 1× (PPSSPP picks
    /// 2× on a desktop 1000 pixels wide). A screen's fit raises them as it raises 1×.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defaults: Vec<String>,
    /// `video.scale`: the shapes a game is shown at, width to height, when the `native`
    /// picture is stretched to them (a PS2's 640×448 shown 4:3 or 16:9). Empty: `native`'s own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aspects: Vec<[u32; 2]>,
    /// `audio.device` and `audio.latency_ms`: the literal, `{value}` standing for the device's
    /// name or the milliseconds (`"\"{value}\""` where the format quotes). `values` may spell
    /// the device `default` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `audio.latency_ms`: the milliseconds the emulator takes, lowest and highest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[u32; 2]>,
    /// Keys written alongside every write of this knob (the renderer a scale needs, a second
    /// axis, a mode string beside a flag).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Also>,
    /// A caveat that makes the knob partial: it is written, and this is what to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The setting that decides what an emulator draws at 1×: its literal → width and height. A value
/// not listed, or no value, leaves the binding's `native`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NativeBy {
    /// The section, as a binding's; empty for the top level.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub section: String,
    /// The key.
    pub key: String,
    /// The key's literal → the 1× picture, width and height.
    pub values: BTreeMap<String, [u32; 2]>,
}

/// A key written alongside a knob. `value` is a literal, with `{value}` standing for the
/// knob's own rendered value; `bool` and `values` spell the knob's neutral value for this key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Also {
    /// Another file name; the knob's own by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Another section; the knob's own by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// The key.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// A literal, `{value}` standing for the knob's rendered value.
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The knob's true and false, as this key spells them.
    pub bool: Option<[String; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The knob's neutral values, as this key spells them.
    pub values: Option<BTreeMap<String, String>>,
}

/// How `video.scale`, a multiplier `n` of the console's resolution, is spelled.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Scale {
    /// `n` itself, `min..=max`.
    Multiplier {
        #[serde(default = "one")]
        /// The smallest multiple the emulator takes.
        min: u8,
        #[serde(default = "eight")]
        /// The largest.
        max: u8,
    },
    /// `n × 100`, a percentage of the console's resolution (RPCS3).
    Percent {
        #[serde(default = "one")]
        /// The smallest multiple, written as `min × 100`.
        min: u8,
        #[serde(default = "eight")]
        /// The largest.
        max: u8,
        /// The percentages between whole multiples a screen's fit may pick, one every `every`
        /// (RPCS3's slider snaps to 25). Absent: whole multiples only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<u16>,
    },
    /// `n × base`, vertical lines (Flycast's 480).
    Lines {
        /// The console's native lines.
        base: u32,
        #[serde(default = "eight")]
        /// The largest multiple.
        max: u8,
        /// The line counts between whole multiples a screen's fit may pick, one every `every`
        /// lines (Flycast's menu steps by 240). Absent: whole multiples only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<u32>,
    },
    /// `n` (as a decimal string, JSON's key) → the emulator's own value; an `n` missing here
    /// is unsupported. A fractional `n` (`"1.5"`) is a step only a screen's fit picks.
    Map(BTreeMap<String, String>),
    /// The screen's own width in pixels, its height in an `also` key's `{height}` (Supermodel's
    /// `XResolution` and `YResolution`). 1× is the binding's `native`; only a screen's fit
    /// writes it.
    Screen,
}

fn one() -> u8 {
    1
}

fn eight() -> u8 {
    8
}

impl Scale {
    /// The literal for `n`, or `None` when `n` is out of range.
    pub fn render(&self, n: u8) -> Option<String> {
        match self {
            Scale::Multiplier { min, max } => (*min..=*max).contains(&n).then(|| n.to_string()),
            Scale::Percent { min, max, .. } => (*min..=*max)
                .contains(&n)
                .then(|| (u32::from(n) * 100).to_string()),
            Scale::Lines { base, max, .. } => (1..=*max)
                .contains(&n)
                .then(|| (u32::from(n) * base).to_string()),
            Scale::Map(map) => map.get(&n.to_string()).cloned(),
            Scale::Screen => None,
        }
    }

    /// Every multiple the emulator takes with its literal, smallest first: the whole ones
    /// [`render`](Self::render) takes, and a map's fractional ones.
    pub fn steps(&self) -> Vec<(f64, String)> {
        let mut steps: Vec<(f64, String)> = match self {
            Scale::Map(map) => map
                .iter()
                .filter_map(|(k, v)| Some((k.parse::<f64>().ok()?, v.clone())))
                .collect(),
            Scale::Percent {
                min,
                max,
                every: Some(every),
            } if *every > 0 => (u16::from(*min) * 100..=u16::from(*max) * 100)
                .step_by(usize::from(*every))
                .map(|p| (f64::from(p) / 100.0, p.to_string()))
                .collect(),
            Scale::Lines {
                base,
                max,
                every: Some(every),
            } if *every > 0 && *base > 0 => (*base..=*base * u32::from(*max))
                .step_by(*every as usize)
                .map(|l| (f64::from(l) / f64::from(*base), l.to_string()))
                .collect(),
            _ => {
                let (min, max) = self.range();
                (min..=max)
                    .filter_map(|n| Some((f64::from(n), self.render(n)?)))
                    .collect()
            }
        };
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        steps
    }

    /// `(min, max)` of the whole multiples that render.
    pub fn range(&self) -> (u8, u8) {
        match self {
            Scale::Multiplier { min, max } | Scale::Percent { min, max, .. } => (*min, *max),
            Scale::Lines { max, .. } => (1, *max),
            Scale::Screen => (1, 1),
            Scale::Map(map) => {
                let keys = map.keys().filter_map(|k| k.parse::<u8>().ok());
                (keys.clone().min().unwrap_or(1), keys.max().unwrap_or(1))
            }
        }
    }
}

/// How an emulator's player bindings come to be.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum PlayersSupport {
    /// A Rust adapter writes them: `crates/hermir/src/config/adapters/<adapter>.rs`.
    Adapter {
        /// The adapter's name in `config/adapters/`.
        adapter: String,
    },
    /// The emulator picks up SDL pads itself, in the order they appear; there is nothing to
    /// write. The note says so in the emulator's terms.
    Automatic {
        /// How the emulator picks pads, in a phrase a UI shows.
        automatic: String,
    },
    /// Nothing to write: the note says why.
    Unsupported {
        /// Why, in a phrase a UI shows.
        unsupported: String,
    },
}

/// A pad as the consumer sees it: its USB identity and the order it appeared in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PadRef {
    /// The kernel's device name (`Microsoft X-Box 360 pad`), what evdev shows.
    pub name: String,
    /// USB (3) unless the pad says otherwise; part of SDL's GUID.
    #[serde(default = "usb")]
    pub bus: u16,
    /// USB vendor id.
    pub vendor: u16,
    /// USB product id.
    pub product: u16,
    #[serde(default)]
    /// The device's version, part of SDL's GUID (0x0110 for the wired Xbox 360 pad).
    pub version: u16,
    /// Position among the pads at launch, 0-based. SDL and evdev number devices that way.
    pub index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The evdev node, on Linux, when the consumer knows it.
    pub evdev: Option<PathBuf>,
    /// SDL's GUID for the pad, 32 hex digits, when the consumer read it from SDL (the
    /// `enumerate` feature does): used as given instead of being computed from the USB
    /// identity, which is a guess for a pad SDL drives through HIDAPI and on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    /// SDL's name for the pad as a game controller (`Xbox 360 Controller`, `DualSense Wireless
    /// Controller`), when the consumer read it from SDL. Without it SDL's name is known for the
    /// Xbox pads only, and the kernel's stands in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gamepad_name: Option<String>,
}

fn usb() -> u16 {
    3
}

/// One seat: player `seat` (1-based) plays on `pad`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Player {
    /// 1-based.
    pub seat: u8,
    /// The pad in that seat.
    pub pad: PadRef,
}

/// What a consumer wants a copy to be for a session. Every field left out means "leave as
/// is"; `apply` says per knob what it did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Patch {
    /// Pads in seat order, into the emulator's bindings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub players: Option<Vec<Player>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Fullscreen, internal resolution, vsync, aspect.
    pub video: Option<Video>,
    /// The console region the emulator should present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<Region>,
    /// Where the sound goes, and how much of it is buffered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Audio>,
    /// Whether the emulator looks for a new version of itself when it starts. Its dialog waits
    /// for a mouse, in front of the game a consumer launched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_check: Option<bool>,
    /// Keys the model does not cover, written as given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native: Vec<Native>,
    /// Every pad connected, seated or not, each at its `index` in SDL's order, when the
    /// consumer knows them. RPCS3, Dolphin on Linux, Eden, Azahar and Cemu number a pad among
    /// the pads of its name or GUID, so the pads nobody sits at count too. Without it the
    /// seated pads are taken as all of them, and `players` says so where that may be wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<Vec<PadRef>>,
}

impl Patch {
    /// What makes the patch impossible to write, before anything is: a seat that is not at
    /// least 1 or appears twice, a control character (a newline above all) in a pad's name or
    /// in a native key, section or value, where it would end the line and start another, a
    /// GUID that is not 32 hex digits, and a `connected` list that repeats an index or leaves
    /// out a seated pad.
    pub fn validate(&self) -> Result<(), String> {
        fn text(what: &str, s: &str) -> Result<(), String> {
            match s.chars().find(|c| c.is_control()) {
                Some(c) => Err(format!("{what} {s:?} holds the control character {c:?}")),
                None => Ok(()),
            }
        }
        fn pad(p: &PadRef) -> Result<(), String> {
            text("the pad name", &p.name)?;
            if let Some(n) = &p.gamepad_name {
                text("the pad's SDL name", n)?;
            }
            match &p.guid {
                Some(g) if g.len() != 32 || !g.chars().all(|c| c.is_ascii_hexdigit()) => {
                    Err(format!("the GUID {g:?} of {} is not 32 hex digits", p.name))
                }
                _ => Ok(()),
            }
        }
        let mut seats = std::collections::BTreeSet::new();
        for p in self.players.iter().flatten() {
            if p.seat == 0 {
                return Err("seats count from 1".into());
            }
            if !seats.insert(p.seat) {
                return Err(format!("seat {} is given twice", p.seat));
            }
            pad(&p.pad)?;
        }
        if let Some(connected) = &self.connected {
            let mut indices = std::collections::BTreeSet::new();
            for p in connected {
                pad(p)?;
                if !indices.insert(p.index) {
                    return Err(format!("two connected pads are at index {}", p.index));
                }
            }
            if let Some(p) = self
                .players
                .iter()
                .flatten()
                .find(|p| !indices.contains(&p.pad.index))
            {
                return Err(format!(
                    "seat {}'s pad is at index {}, and no connected pad is",
                    p.seat, p.pad.index
                ));
            }
        }
        if let Some(d) = self.audio.as_ref().and_then(|a| a.device.as_deref()) {
            text("the audio device", d)?;
            if d.trim().is_empty() || d.contains(['"', '\\']) {
                return Err(format!(
                    "the audio device {d:?} is empty or holds a quote or a backslash"
                ));
            }
        }
        if let Some(o) = self.video.and_then(|v| v.output)
            && (o.width == 0 || o.height == 0)
        {
            return Err(format!("the output {}×{} has no area", o.width, o.height));
        }
        for n in &self.native {
            if n.key.trim().is_empty() {
                return Err(format!("a native key of {} has no name", n.file));
            }
            text("the native file", &n.file)?;
            text("the native section", &n.section)?;
            text("the native key", &n.key)?;
            text("the native value", &n.value)?;
        }
        Ok(())
    }

    /// True when nothing would be written.
    pub fn is_empty(&self) -> bool {
        self.players.is_none()
            && self.video.as_ref().is_none_or(Video::is_empty)
            && self.region.is_none()
            && self.audio.as_ref().is_none_or(Audio::is_empty)
            && self.update_check.is_none()
            && self.native.is_empty()
    }

    /// Each knob of [`KNOBS`] the patch sets, with its neutral value as text (`true`, `3`,
    /// `16:9`, a device's name): what `apply` reports on and `get` reads back.
    pub fn knobs(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(v) = &self.video {
            if let Some(f) = v.fullscreen {
                out.push(("video.fullscreen", f.to_string()));
            }
            if let Some(n) = v.scale {
                out.push(("video.scale", n.to_string()));
            }
            if let Some(f) = v.vsync {
                out.push(("video.vsync", f.to_string()));
            }
            if let Some(a) = v.aspect {
                out.push(("video.aspect", a.as_str().to_string()));
            }
        }
        if let Some(r) = self.region {
            out.push(("region", r.as_str().to_string()));
        }
        if let Some(a) = &self.audio {
            if let Some(d) = &a.device {
                out.push(("audio.device", d.clone()));
            }
            if let Some(ms) = a.latency_ms {
                out.push(("audio.latency_ms", ms.to_string()));
            }
        }
        if let Some(c) = self.update_check {
            out.push(("update_check", c.to_string()));
        }
        out
    }
}

/// The sound side of a session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Audio {
    /// The output device, as the emulator's audio backend names it: on Linux a PulseAudio or
    /// PipeWire sink's name (`alsa_output.pci-0000_00_1f.3.analog-stereo`), which is also what
    /// `PULSE_SINK` takes; `default` for the system's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// How much sound the emulator buffers ahead, in milliseconds: lower is more responsive,
    /// higher survives a busy machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
}

impl Audio {
    /// True when no setting is given.
    pub fn is_empty(&self) -> bool {
        self.device.is_none() && self.latency_ms.is_none()
    }
}

/// The display side of a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Video {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Start fullscreen.
    pub fullscreen: Option<bool>,
    /// Internal resolution as a multiple of the console's own, 1 for native.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Wait for the display's refresh.
    pub vsync: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The shape of the picture.
    pub aspect: Option<Aspect>,
    /// The screen the picture is shown on, when `scale` is not given. An emulator still at 1×
    /// renders at the whole multiple that brings the console's picture nearest to filling it;
    /// a multiple the player chose stays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Size>,
}

impl Video {
    /// True when no setting is given.
    pub fn is_empty(&self) -> bool {
        self.fullscreen.is_none()
            && self.scale.is_none()
            && self.vsync.is_none()
            && self.aspect.is_none()
            && self.output.is_none()
    }
}

/// A picture's size in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Size {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
}

/// How the picture fills the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[non_exhaustive]
pub enum Aspect {
    /// The game's own.
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "4:3")]
    /// 4:3.
    FourThree,
    #[serde(rename = "16:9")]
    /// 16:9.
    SixteenNine,
    /// Fill the window, whatever the shape.
    #[serde(rename = "stretch")]
    Stretch,
}

impl Aspect {
    /// The neutral spelling, the key into a binding's `values`.
    pub fn as_str(self) -> &'static str {
        match self {
            Aspect::Auto => "auto",
            Aspect::FourThree => "4:3",
            Aspect::SixteenNine => "16:9",
            Aspect::Stretch => "stretch",
        }
    }
}

impl std::str::FromStr for Aspect {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Aspect, String> {
        match s.to_ascii_lowercase().as_str() {
            "auto" | "native" => Ok(Aspect::Auto),
            "4:3" | "4x3" => Ok(Aspect::FourThree),
            "16:9" | "16x9" | "wide" => Ok(Aspect::SixteenNine),
            "stretch" | "fill" => Ok(Aspect::Stretch),
            other => Err(format!(
                "unknown aspect {other}; auto, 4:3, 16:9 or stretch"
            )),
        }
    }
}

/// The console region: what the emulated system reports to the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[non_exhaustive]
pub enum Region {
    /// The emulator's own choice, usually the game's.
    #[serde(rename = "auto")]
    Auto,
    /// Japan, NTSC-J.
    #[serde(rename = "jp")]
    Japan,
    /// The Americas, NTSC-U.
    #[serde(rename = "us")]
    Usa,
    /// Europe and Australia, PAL.
    #[serde(rename = "eu")]
    Europe,
}

impl Region {
    /// The neutral spelling, the key into a binding's `values`.
    pub fn as_str(self) -> &'static str {
        match self {
            Region::Auto => "auto",
            Region::Japan => "jp",
            Region::Usa => "us",
            Region::Europe => "eu",
        }
    }
}

impl std::str::FromStr for Region {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Region, String> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Ok(Region::Auto),
            "jp" | "japan" | "ntsc-j" | "ntscj" => Ok(Region::Japan),
            "us" | "usa" | "ntsc-u" | "ntscu" | "ntsc" => Ok(Region::Usa),
            "eu" | "europe" | "pal" => Ok(Region::Europe),
            other => Err(format!("unknown region {other}; auto, jp, us or eu")),
        }
    }
}

/// A key written as given into a file the catalog names, for what the model does not cover.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Native {
    /// A name from the entry's `config.files`; `main` when left out.
    #[serde(default = "main", skip_serializing_if = "is_main")]
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    /// The section, or the path above the key; empty for the top level.
    pub section: String,
    /// The key.
    pub key: String,
    /// The literal, in the file's own spelling (quotes included where it wants them).
    pub value: String,
}

fn main() -> String {
    "main".into()
}

fn is_main(s: &str) -> bool {
    s == "main"
}

/// What `apply` did: one line per knob the patch carried, one step per file it touched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Applied {
    /// The catalog id of the emulator.
    pub emulator: String,
    /// What to know about the whole: a profile asked of an emulator that has none was written
    /// in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// One per knob the patch carried, and `players` when it had pads.
    pub knobs: Vec<KnobChange>,
    /// One per file touched.
    pub steps: Vec<PrepareStep>,
}

impl Applied {
    /// A file could not be written.
    pub fn failed(&self) -> bool {
        self.steps.iter().any(|s| s.outcome == StepOutcome::Failed)
    }
}

/// One knob of a patch, and what became of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KnobChange {
    /// `video.fullscreen`, `video.scale`, `video.vsync`, `video.aspect`, `region`, `players`,
    /// or `native:<file>:<key>`.
    pub knob: String,
    /// What became of it.
    pub support: Support,
    /// Why not, or what to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The file the knob lands in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

/// One knob as a copy has it now: what `get` reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KnobValue {
    /// `video.fullscreen`, `video.scale`, `video.vsync`, `video.aspect` or `region`.
    pub knob: String,
    /// The neutral value (`true`, `3`, `16:9`, `eu`), when the file holds one hermir can name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// What the file holds, as the emulator spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub literal: Option<String>,
    /// The file the knob lives in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// Why there is no value: not set, not described, unsupported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Whether a knob reached the emulator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Support {
    /// Written, as asked.
    Applied,
    /// Written, with the note's caveat.
    Partial,
    /// Not written; the note says why.
    Unsupported,
    /// Meant to be written, and the write failed; the note says why.
    Failed,
}

/// Firmware the emulator reads from a folder under its config root, or installs itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Firmware {
    /// Relative to the config root: `bios`, `system`, `data`, or `.` for the root itself.
    /// Absent when the emulator only takes firmware through its own installer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// The emulator's own installer, for firmware that is not loose files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<FirmwareInstall>,
    /// Firmware that comes as an archive, unpacked into a folder of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpack: Option<FirmwareUnpack>,
    /// Firmware the emulator reads from paths its settings name, one key per file, rather than
    /// from a folder (xemu's MCPX boot ROM, flash BIOS and hard-disk image): each file is
    /// copied into `dir` and its key pointed at it, unless the key names a file already there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<FirmwareKey>,
    /// Per platform id: what satisfies it.
    #[serde(default)]
    pub platforms: BTreeMap<String, FirmwareNeed>,
}

/// One firmware file the emulator finds through a key of its settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FirmwareKey {
    /// The ini (or flat TOML) file, under the config root.
    pub ini: String,
    /// The section.
    pub section: String,
    /// The key.
    pub key: String,
    /// File name patterns: the first file given that matches, and that no key before this
    /// one took.
    pub any_of: Vec<String>,
    /// The value, `{path}` standing for the file's absolute path (`'{path}'` in TOML).
    pub value: String,
    /// What the file is, in a phrase a UI shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The emulator also runs without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

/// An archive of firmware files (a Switch system update as a `.zip` of NCAs), unpacked once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FirmwareUnpack {
    /// Archive names (`*.zip`). A match is unpacked, never copied into `dir`.
    pub any_of: Vec<String>,
    /// Relative to the config root: where the archive's files go.
    pub into: String,
    /// A name pattern that, found in `into`, means firmware is installed. Nothing is unpacked
    /// over it, so firmware the player installed stays.
    pub present: String,
}

/// Firmware the emulator installs from one file (RPCS3's `--installfw <PUP>`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FirmwareInstall {
    /// The argv after the exe; `{file}` is the firmware file.
    pub args: Vec<String>,
    /// A file under the config root that exists once firmware is installed, per OS where the
    /// layouts differ. It, not the exit code, says whether the install worked.
    pub done: FilePath,
}

/// One answer to a first-run question, as a file under the config root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum FirstRun {
    /// `key` in `[section]` of an ini (or flat TOML) file, set to `value` in place. The file and
    /// section are created when missing; every other line stays as it was. `{root}` in `value`
    /// is the config root's absolute path.
    Ini {
        /// The file, under the config root.
        ini: String,
        /// The section.
        section: String,
        /// The key.
        key: String,
        /// The value, `{root}` standing for the config root's absolute path.
        value: String,
        /// Only when the key is missing or empty: a value the user chose is kept.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        when_unset: bool,
    },
    /// A file written only when it does not exist yet: the emulator's own first-run check.
    /// `content` written to `seed` (under the config root) unless it exists.
    Seed {
        /// The file, under the config root.
        seed: String,
        /// What it holds.
        content: String,
    },
    /// A folder under the config root that must exist before the emulator writes into it.
    /// A folder made under the config root.
    Dir {
        /// The folder, under the config root.
        dir: String,
    },
    /// A file the emulator ships beside its exe, copied once (data an emulator refuses to start
    /// without but never puts where it reads it). A Flatpak's exe folder is its `/app/bin`.
    /// `copy` (beside the exe) copied to `to` unless it exists.
    Copy {
        /// The file, relative to the exe's folder.
        copy: String,
        /// Where it goes: under the config root, or `{data}/…` under the data directory beside it.
        to: String,
    },
    /// Keys of one of the entry's `config.files`, written together while `when` still reads as
    /// one of its values. The catalog picks a guard value nobody can choose, so the keys
    /// overwrite only what nobody chose.
    Defaults {
        /// A name from the entry's `config.files`.
        defaults: String,
        /// The keys, in the file's own spelling.
        set: Vec<KeyValue>,
        /// The keys that say the file holds no one's choice. Every one must hold.
        when: Vec<Guard>,
    },
}

/// One key of a config file and the literal it gets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyValue {
    /// The section, or the path above the key; empty for the top level.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub section: String,
    /// The key.
    pub key: String,
    /// The literal, in the file's own spelling.
    pub value: String,
}

/// A key and the values it holds when no person set it. A key the file lacks reads as `""`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    /// The section, or the path above the key; empty for the top level.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub section: String,
    /// The key.
    pub key: String,
    /// The values that mean nobody chose.
    #[serde(rename = "in")]
    pub any_of: Vec<String>,
}

/// What `prepare` did, step by step. A consumer shows this; it never guesses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Prepared {
    /// The catalog id of the emulator.
    pub emulator: String,
    /// Every step, in order.
    pub steps: Vec<PrepareStep>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
/// One step of `prepare`, `apply` or `revert`, and how it went.
pub struct PrepareStep {
    /// `first_run`, `firmware` or `firmware_install`.
    pub kind: String,
    /// The file the step is about.
    pub target: PathBuf,
    /// How it went.
    pub outcome: StepOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Why, or what to know.
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// How a step went.
pub enum StepOutcome {
    /// Written or installed now.
    Applied,
    /// Already so; nothing was touched.
    Present,
    /// Nothing to do for this emulator; the note says why.
    Skipped,
    /// Changed by someone else since hermir wrote it, so left as it is; the note says what to
    /// do about it.
    Conflict,
    /// Tried, and it did not work; the note says why.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
/// What satisfies one platform's firmware need.
pub struct FirmwareNeed {
    /// File name patterns (`*.bin`, `scph*.bin`); one match is enough.
    pub any_of: Vec<String>,
    /// Where the files come from, in a phrase a UI can show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The emulator also runs without it (an HLE BIOS); its absence is no failure.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// File name → MD5s of the good dumps of that file, where the name fixes the file
    /// (`dc_boot.bin`). A file of that name with another hash is not placed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub md5: BTreeMap<String, Vec<String>>,
}

/// One way to obtain the emulator on one OS.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum Channel {
    /// `flatpak install --user flathub <id>`.
    /// The Flathub app id.
    Flatpak {
        /// The Flathub app id.
        flatpak: String,
    },
    /// The latest GitHub release of `owner/repo`, one asset of it, extracted into the prefix.
    Github {
        /// `owner/repo`.
        github: String,
        /// Which asset of the latest release.
        asset: AssetFilter,
        /// Path of the executable inside the extracted tree.
        exe: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// What makes the copy keep its files beside the exe.
        portable: Option<Portable>,
        /// The project publishes each OS's build in a release of its own, so the latest may
        /// lack this OS's: the newest of the last 20 releases that has it stands in. Without
        /// it, a latest release with no matching asset is an error, as a renamed asset is.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        per_os_releases: bool,
    },
    /// A fixed URL, for projects without GitHub releases. Bumped by catalog PRs.
    Url {
        /// The download.
        url: String,
        /// The version it is, bumped with the URL.
        version: String,
        /// Hex sha256 of the file, bumped with `version` in the same reviewed PR. Validation
        /// rejects a `url` channel without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        /// Path of the executable inside the extracted tree.
        exe: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// What makes the copy keep its files beside the exe.
        portable: Option<Portable>,
    },
}

impl Channel {
    /// `flatpak`, `github` or `url`.
    pub fn kind(&self) -> &'static str {
        match self {
            Channel::Flatpak { .. } => "flatpak",
            Channel::Github { .. } => "github",
            Channel::Url { .. } => "url",
        }
    }
}

/// Which release asset: a fixed name, or substrings that must all appear and none that may.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum AssetFilter {
    /// Exactly this asset name.
    Name {
        /// The name.
        name: String,
    },
    /// Every `all` substring and none of `none`.
    Filter {
        /// Substrings the name must hold.
        all: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        /// Substrings it must not.
        none: Vec<String>,
    },
}

impl AssetFilter {
    /// Case-insensitive, as release managers are.
    pub fn matches(&self, asset: &str) -> bool {
        let a = asset.to_ascii_lowercase();
        match self {
            AssetFilter::Name { name } => a == name.to_ascii_lowercase(),
            AssetFilter::Filter { all, none } => {
                all.iter().all(|s| a.contains(&s.to_ascii_lowercase()))
                    && !none.iter().any(|s| a.contains(&s.to_ascii_lowercase()))
            }
        }
    }
}

/// What makes the emulator keep its files beside the exe: a marker file or a directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[non_exhaustive]
pub enum Portable {
    /// A file beside the exe.
    File {
        /// Its name.
        file: String,
    },
    /// A folder beside the exe.
    Dir {
        /// Its name.
        dir: String,
    },
}

/// Detection rules for one OS. Every list is tried; every hit is an `Install`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Detect {
    /// Program names looked up on `PATH`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    /// A Flathub app id, looked for in the user and system installations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flatpak: Option<String>,
    /// Older app ids of the same emulator, still found where they are installed. A copy under
    /// one keeps its config root under that id: `roots.flatpak` with `flatpak` swapped for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flatpak_also: Vec<String>,
    /// Absolute paths of the executable, with `~`, `%VAR%` and `$VAR`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// A file beside the exe that marks a portable install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portable_marker: Option<String>,
}

/// Config root per install kind.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Roots {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// A Flatpak's config root, under `~/.var/app/<id>`.
    pub flatpak: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// A copy on `PATH` or at a known install path, on Linux.
    pub native: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// A copy with its portable marker: `<app>` is its folder.
    pub portable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Any copy on Windows, unless it is portable.
    pub windows: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Any copy on macOS, unless it is portable: under `~/Library` as a rule.
    pub macos: Option<String>,
}

impl Roots {
    /// The root of a copy on `os` that is neither a Flatpak nor portable.
    pub fn installed(&self, os: Os) -> Option<&str> {
        match os {
            Os::Windows => self.windows.as_deref(),
            Os::Macos => self.macos.as_deref(),
            Os::Linux => self.native.as_deref(),
        }
    }
}

/// The argv template after the exe. Each argument is a literal or exactly one placeholder:
/// `{file}` the game, `{fullscreen:<arg>}` `<arg>` when fullscreen is asked for (everything
/// after the first colon, colons included), `{platform}` the platform id, `{core}` the path of
/// the libretro core for the platform (RetroArch). Without a game only the `{fullscreen:…}`
/// arguments are kept, so the emulator opens on its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// Arguments after the exe.
    #[serde(default)]
    pub args: Vec<String>,
    /// RetroArch: platform id → the libretro core (`snes9x`) `{core}` loads for it, unless the
    /// request names another.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cores: BTreeMap<String, String>,
    /// Draws through GLX, which finds no display on a Wayland socket: a Flatpak runs with X11
    /// and without Wayland.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub x11: bool,
    /// Starts in the copy's data folder, its config root, which `prepare` makes: the emulator
    /// writes its saves and caches into the folder it starts in (KytyPS5).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_data_folder: bool,
}

/// What a profile is for one emulator: the launch arguments that point it at the profile's
/// folder, and which of the catalog's files live in there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileSupport {
    /// Launch arguments, before the template's; `{profile}` is the profile's folder.
    pub args: Vec<String>,
    /// Catalog file name → path under the profile's folder. A profile starts as a copy of the
    /// player's own files; a file not named here is patched where it is, snapshotted.
    pub files: BTreeMap<String, String>,
    /// What else a profile keeps or leaves, in a phrase a UI shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// What a consumer wants started: a game, on a platform, for a session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LaunchRequest {
    /// The game. Without one, the emulator opens on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// The platform id the game is for (`snes`); RetroArch's core follows from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Start fullscreen; the patch's `video.fullscreen` when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    /// RetroArch: the libretro core (`mesen`) in place of the platform's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    /// Run on this profile's settings (made by `apply` to it, or created): the emulator's
    /// flag for it goes on the command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The session's patch, for the knobs that travel on the command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<Patch>,
}

/// A command to run, as hermir built it: the library never runs it. Every argument is one
/// argument; nothing is ever joined into a shell string.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LaunchSpec {
    /// What runs: a program, or a Flatpak app the consumer starts as `flatpak run`.
    pub exe: Exe,
    /// Arguments after it.
    pub args: Vec<String>,
    /// Environment variables to set.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The working directory, when it matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// `flatpak run` options, before the app id: the game's folder granted to the sandbox.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandbox: Vec<String>,
    /// The libretro core the command loads while it isn't installed: `Hermir::install_core`
    /// puts it where `args` names it. The command starts no game until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_core: Option<String>,
}

impl LaunchSpec {
    /// The whole command line as `run` starts it: `flatpak run <sandbox…> <id> <args…>` for a
    /// Flatpak, the program and its arguments otherwise.
    pub fn argv(&self) -> Vec<String> {
        match &self.exe {
            Exe::FlatpakRun(id) => ["flatpak".to_string(), "run".to_string()]
                .into_iter()
                .chain(self.sandbox.iter().cloned())
                .chain(std::iter::once(id.clone()))
                .chain(self.args.iter().cloned())
                .collect(),
            Exe::Path(p) => std::iter::once(p.to_string_lossy().into_owned())
                .chain(self.args.iter().cloned())
                .collect(),
        }
    }
}

/// A platform (console) as `catalog/platforms.json` spells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Platform {
    /// Lowercase id: `ps2`, `snes`.
    pub id: String,
    /// Its name.
    pub name: String,
    /// A badge-length name (`PS2`, `SNES`), where it differs from `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_name: Option<String>,
    /// The same platform in other vocabularies, so a consumer maps once at its edge.
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    /// Further spellings sources use (RomM's older slugs, a folder name), matched like an alias.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    #[serde(default)]
    /// What a game file in a library is called: lowercase extensions with the dot.
    pub extensions: Vec<String>,
    /// Its games come on discs: a set is folded into one game through its `.m3u`, `.cue` or
    /// `.gdi`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disc: bool,
    /// Present when a game is a folder rather than a file (a PS3 or Wii U dump).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<FolderShape>,
    /// Emulator ids in order of preference.
    #[serde(default)]
    pub emulators: Vec<String>,
}

/// How a game that is a folder is found: the first marker that matches inside a folder makes
/// it one game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderShape {
    /// Globs relative to a candidate folder (`PS3_GAME/USRDIR/EBOOT.BIN`, `code/*.rpx`): `*` and
    /// `?` within a segment, `**` across segments.
    pub markers: Vec<String>,
    /// What the emulator is handed: the matched file, or the folder itself.
    #[serde(default)]
    pub launch: FolderLaunch,
    /// The deepest a game folder sits below a library folder; 4 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    /// The shallowest; 0 (the library folder itself) when unset. 1 where every subfolder is a
    /// game and the marker is any file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_depth: Option<u8>,
}

/// What a folder game hands its emulator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FolderLaunch {
    /// The file the marker matched (RPCS3's `EBOOT.BIN`, Cemu's `.rpx`).
    #[default]
    Marker,
    /// The folder (DOSBox, ScummVM).
    Folder,
}

/// What a consumer needs of the catalog to list games and choose emulators, without the
/// install, detect and config detail: `Catalog::registry`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Registry {
    /// Every platform.
    pub platforms: Vec<Platform>,
    /// Every emulator, as far as a library is concerned.
    pub emulators: Vec<RegistryEmulator>,
}

/// One emulator in [`Registry`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RegistryEmulator {
    /// The catalog id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Platform ids it plays.
    pub platforms: Vec<String>,
    /// It opens a game inside a `.zip` or `.7z`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archives: bool,
    /// The registry's OS has an install channel for it.
    pub offered: bool,
    /// Why it is never installed, when that is policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_install: Option<String>,
    /// RetroArch: platform id → the core it loads for it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cores: BTreeMap<String, String>,
    /// Platforms whose saves hermir can list, export and import.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saves: Vec<String>,
    /// Platform id → add-on kinds (`update`, `dlc`) it can install for that platform.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub content: BTreeMap<String, Vec<String>>,
    /// Platform id → the firmware it needs there, and where it comes from.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub firmware: BTreeMap<String, FirmwareNeed>,
}

/// A copy the operator pointed hermir at: one no detect rule finds (a portable zip unpacked
/// anywhere). `adopted.json` in the prefix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Adopted {
    /// The catalog id.
    pub emulator: String,
    /// Its program.
    pub exe: PathBuf,
}

/// How an emulator got onto this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum InstallKind {
    /// Ours, in the prefix.
    Managed,
    /// A Flatpak, user or system installation.
    Flatpak,
    /// Found on `PATH` or at a known install path.
    Native,
    /// Found with a portable marker beside the exe.
    Portable,
}

/// What runs: a file, or a Flatpak app the consumer turns into `flatpak run <id>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Exe {
    /// An executable.
    Path(PathBuf),
    /// A Flatpak app id.
    FlatpakRun(String),
}

impl std::fmt::Display for Exe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Exe::Path(p) => write!(f, "{}", p.display()),
            Exe::FlatpakRun(id) => write!(f, "flatpak run {id}"),
        }
    }
}

/// An emulator that exists on this machine, however it got there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Install {
    /// The catalog id.
    pub emulator: String,
    /// How it got here.
    pub kind: InstallKind,
    /// What to run.
    pub exe: Exe,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Its version, when it says.
    pub version: Option<String>,
    /// Where the emulator reads its config, when the catalog knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_root: Option<PathBuf>,
}

/// What the bytes that arrived were checked against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Verified {
    /// The sha256 GitHub publishes for the asset matched.
    Published,
    /// The sha256 the catalog pins matched.
    Pinned,
    /// `flatpak` checked it: Flathub signs what it serves.
    Flatpak,
    /// Nothing to check against: `sha256` is what arrived, no more.
    #[default]
    None,
}

/// Which Flatpak installation an app goes into: `flatpak --user` or `--system`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum FlatpakInstallation {
    /// The installing account's own, under its home.
    #[default]
    User,
    /// The machine's, which every account sees; installing there takes root.
    System,
}

impl Install {
    /// A copy of `emulator` that hermir did not find itself: a host that knows where its
    /// emulator lives, or a test. `config_root` is where it reads its settings.
    pub fn new(
        emulator: impl Into<String>,
        kind: InstallKind,
        exe: Exe,
        config_root: Option<PathBuf>,
    ) -> Install {
        Install {
            emulator: emulator.into(),
            kind,
            exe,
            version: None,
            config_root,
        }
    }
}

/// One row of `<prefix>/installed.json`: what hermir installed and from where.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Installed {
    /// The catalog id.
    pub emulator: String,
    /// `flatpak`, `github` or `url`.
    pub channel: String,
    /// What to run.
    pub exe: Exe,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Its version, when the channel says.
    pub version: Option<String>,
    /// The release as the channel identifies it (for GitHub, the tag plus the asset's upload
    /// time, id and digest, so a rolling asset rebuilt in place is a new release); an update is
    /// due when it changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// Hex sha256 of the archive that arrived; none for a Flatpak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// What `sha256` was checked against. A row from before this field reads as `none`.
    #[serde(default)]
    pub verified: Verified,
    /// Shipped files the user had edited (or made at a shipped path), kept as they were; the
    /// new ones are beside them as `<file>.new`. Relative to the copy's directory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
    /// A Flatpak's installation; update and remove act there. A Flatpak row without one is
    /// the user's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<FlatpakInstallation>,
    /// Placed by `Options::shared_install` without its portable marker: every account keeps its
    /// own data under `roots.windows`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// RFC 3339, UTC.
    pub installed_at: String,
}

/// Where a channel resolved to, before anything is downloaded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Resolved {
    /// The catalog id.
    pub emulator: String,
    /// `flatpak`, `github` or `url`.
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The download, for an archive channel.
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Its file name.
    pub file_name: Option<String>,
    /// Bytes, when the channel says; it sets the download's time budget and checks a resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The version, when the channel says.
    pub version: Option<String>,
    /// What an update compares: it changes whenever the bytes behind `url` do.
    pub release: String,
    /// Hex sha256 the download must match: published by GitHub, or pinned by the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// `status` for one emulator: catalog, managed row, detected copies, whether an update exists.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Status {
    /// The catalog id.
    pub emulator: String,
    /// Its name.
    pub name: String,
    /// Whether this OS has a channel for it.
    pub offered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The copy hermir installed.
    pub managed: Option<Installed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// Copies the user installed.
    pub detected: Vec<Install>,
    /// The release the channel offers now, when it is newer than the managed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// Why the channel could not be asked, when `status` was asked to check it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_filters_are_case_insensitive_and_exclusive() {
        let f = AssetFilter::Filter {
            all: vec!["windows-x64".into(), ".7z".into()],
            none: vec!["installer".into()],
        };
        assert!(f.matches("pcsx2-v2.8.2-Windows-x64-Qt.7z"));
        assert!(!f.matches("pcsx2-v2.8.2-windows-x64-installer.7z"));
        assert!(!f.matches("pcsx2-v2.8.2-linux-appimage-x64-Qt.AppImage"));
        let n = AssetFilter::Name {
            name: "windows-latest.zip".into(),
        };
        assert!(n.matches("Windows-Latest.zip"));
        assert!(!n.matches("windows-latest.zip.sha256"));
    }

    #[test]
    fn knobs_deserialize_by_shape_and_scales_render() {
        let k: Knob = serde_json::from_str(r#"{"unsupported":"no such setting"}"#).unwrap();
        assert!(matches!(k, Knob::Unsupported { .. }));
        let k: Knob = serde_json::from_str(
            r#"{"file":"main","section":"EmuCore/GS","key":"upscale_multiplier","scale":{"multiplier":{"max":8}}}"#,
        )
        .unwrap();
        let Knob::Bound(b) = k else { panic!() };
        assert_eq!(b.scale.as_ref().unwrap().render(3).as_deref(), Some("3"));
        assert_eq!(b.scale.as_ref().unwrap().render(9), None);
        assert!(serde_json::from_str::<Knob>(r#"{"file":"main","key":"k","nope":1}"#).is_err());
        let s: Scale = serde_json::from_str(r#"{"percent":{}}"#).unwrap();
        assert_eq!(s.render(2).as_deref(), Some("200"));
        let s: Scale = serde_json::from_str(r#"{"lines":{"base":480}}"#).unwrap();
        assert_eq!(s.render(2).as_deref(), Some("960"));
        let s: Scale = serde_json::from_str(r#"{"map":{"1":"2","2":"4"}}"#).unwrap();
        assert_eq!(s.render(2).as_deref(), Some("4"));
        assert_eq!(s.render(3), None);
        assert_eq!(s.range(), (1, 2));
        let p: FilePath =
            serde_json::from_str(r#"{"linux":"Dolphin.ini","windows":"Config/Dolphin.ini"}"#)
                .unwrap();
        assert_eq!(p.get(Os::Windows), Some("Config/Dolphin.ini"));
        assert_eq!(p.get(Os::Macos), None);
    }

    #[test]
    fn patch_spellings_are_the_cli_ones() {
        let p: Patch = serde_json::from_str(
            r#"{"video":{"fullscreen":true,"scale":3,"aspect":"16:9"},"region":"eu","native":[{"key":"k","value":"v"}]}"#,
        )
        .unwrap();
        assert_eq!(p.video.unwrap().aspect, Some(Aspect::SixteenNine));
        assert_eq!(p.region, Some(Region::Europe));
        assert_eq!(p.native[0].file, "main");
        assert_eq!(serde_json::to_string(&Region::Usa).unwrap(), "\"us\"");
        assert_eq!("PAL".parse::<Region>(), Ok(Region::Europe));
        assert_eq!("4x3".parse::<Aspect>(), Ok(Aspect::FourThree));
        assert!(Patch::default().is_empty());
    }

    #[test]
    fn channels_deserialize_by_shape() {
        let c: Channel = serde_json::from_str(r#"{"flatpak":"net.pcsx2.PCSX2"}"#).unwrap();
        assert_eq!(c.kind(), "flatpak");
        let c: Channel = serde_json::from_str(
            r#"{"github":"PCSX2/pcsx2","asset":{"all":["x64"]},"exe":"pcsx2-qt.exe","portable":{"file":"portable.ini"}}"#,
        )
        .unwrap();
        assert_eq!(c.kind(), "github");
        assert!(serde_json::from_str::<Channel>(r#"{"github":"x","exe":"y"}"#).is_err());
    }
}
