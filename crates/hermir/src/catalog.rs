//! The catalog: every emulator hermir knows, embedded at build time from `catalog/` and
//! loadable from a directory for validation. Parsing is strict (unknown keys fail) and
//! `validate` holds the rules a schema cannot: ids match file names, platforms exist, and a
//! Switch emulator never carries an install channel.
use std::collections::BTreeMap;
use std::path::Path;

use crate::channel::extract::is_safe_relative;
use crate::config::adapters;
use crate::error::{Error, Result};
use crate::model::{
    Channel, Config, ContentMethod, Entry, FilePath, FirstRun, Format, KNOBS, Knob, Os, Platform,
    PlatformSaves, PlayersSupport, Registry, RegistryEmulator, Scale, UnitShape,
};

/// `(id, json)` for every file under `catalog/emulators/`. A test checks the directory listing
/// against this list, so a new file cannot be forgotten.
const EMULATORS: &[(&str, &str)] = &[
    ("ares", include_str!("../catalog/emulators/ares.json")),
    ("azahar", include_str!("../catalog/emulators/azahar.json")),
    ("cemu", include_str!("../catalog/emulators/cemu.json")),
    ("dolphin", include_str!("../catalog/emulators/dolphin.json")),
    (
        "dosbox-staging",
        include_str!("../catalog/emulators/dosbox-staging.json"),
    ),
    (
        "duckstation",
        include_str!("../catalog/emulators/duckstation.json"),
    ),
    ("eden", include_str!("../catalog/emulators/eden.json")),
    ("flycast", include_str!("../catalog/emulators/flycast.json")),
    ("kytyps5", include_str!("../catalog/emulators/kytyps5.json")),
    ("lichii", include_str!("../catalog/emulators/lichii.json")),
    ("melonds", include_str!("../catalog/emulators/melonds.json")),
    ("mgba", include_str!("../catalog/emulators/mgba.json")),
    ("pcsx2", include_str!("../catalog/emulators/pcsx2.json")),
    ("ppsspp", include_str!("../catalog/emulators/ppsspp.json")),
    (
        "retroarch",
        include_str!("../catalog/emulators/retroarch.json"),
    ),
    ("rmg", include_str!("../catalog/emulators/rmg.json")),
    ("rpcs3", include_str!("../catalog/emulators/rpcs3.json")),
    ("ryujinx", include_str!("../catalog/emulators/ryujinx.json")),
    ("scummvm", include_str!("../catalog/emulators/scummvm.json")),
    ("shadps4", include_str!("../catalog/emulators/shadps4.json")),
    ("snes9x", include_str!("../catalog/emulators/snes9x.json")),
    (
        "supermodel",
        include_str!("../catalog/emulators/supermodel.json"),
    ),
    ("vita3k", include_str!("../catalog/emulators/vita3k.json")),
    ("xemu", include_str!("../catalog/emulators/xemu.json")),
    (
        "xenia-canary",
        include_str!("../catalog/emulators/xenia-canary.json"),
    ),
];
const PLATFORMS: &str = include_str!("../catalog/platforms.json");

/// Platforms whose emulators are never installed by hermir (D12).
const NO_INSTALL_PLATFORMS: &[&str] = &["switch", "switch2"];

#[derive(Clone, Debug)]
/// Every emulator and platform hermir knows: the entries under `catalog/`, embedded at build
/// time, parsed strictly and checked against the rules a schema cannot express.
pub struct Catalog {
    entries: Vec<Entry>,
    platforms: Vec<Platform>,
}

impl Catalog {
    /// The catalog this binary was built with.
    pub fn embedded() -> Result<Catalog> {
        let mut entries = Vec::with_capacity(EMULATORS.len());
        for (id, json) in EMULATORS {
            entries.push(parse_entry(id, json)?);
        }
        let platforms = serde_json::from_str(PLATFORMS).map_err(|e| Error::Catalog {
            entry: "platforms.json".into(),
            why: e.to_string(),
        })?;
        let c = Catalog { entries, platforms };
        c.validate()?;
        Ok(c)
    }

    /// A catalog directory on disk (`emulators/*.json` + `platforms.json`), for validating a
    /// change before it is embedded.
    pub fn from_dir(dir: &Path) -> Result<Catalog> {
        let emus = dir.join("emulators");
        let mut entries = Vec::new();
        let rd = std::fs::read_dir(&emus).map_err(|e| Error::io("read", &emus, e))?;
        let mut files: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        files.sort();
        for path in files
            .iter()
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
        {
            let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let json = std::fs::read_to_string(path).map_err(|e| Error::io("read", path, e))?;
            entries.push(parse_entry(id, &json)?);
        }
        let pj = dir.join("platforms.json");
        let json = std::fs::read_to_string(&pj).map_err(|e| Error::io("read", &pj, e))?;
        let platforms = serde_json::from_str(&json).map_err(|e| Error::Catalog {
            entry: "platforms.json".into(),
            why: e.to_string(),
        })?;
        let c = Catalog { entries, platforms };
        c.validate()?;
        Ok(c)
    }

    /// Every entry, in id order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry with this id.
    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Every platform, with its aliases and its emulators in order of preference.
    pub fn platforms(&self) -> &[Platform] {
        &self.platforms
    }

    /// The platform with this id.
    pub fn platform(&self, id: &str) -> Option<&Platform> {
        self.platforms.iter().find(|p| p.id == id)
    }

    /// The platform a name means in any vocabulary: its id, an alias (RomM slug, ES-DE folder,
    /// libretro name) or another spelling, case aside.
    pub fn find_platform(&self, name: &str) -> Option<&Platform> {
        let name = name.trim();
        self.platform(name).or_else(|| {
            self.platforms.iter().find(|p| {
                p.id.eq_ignore_ascii_case(name)
                    || p.aliases.values().any(|a| a.eq_ignore_ascii_case(name))
                    || p.also.iter().any(|a| a.eq_ignore_ascii_case(name))
            })
        })
    }

    /// What a library needs to know: every platform, and every emulator by what it plays,
    /// whether `os` can install it, and what of saves, add-ons and firmware it handles.
    pub fn registry(&self, os: Os) -> Registry {
        Registry {
            platforms: self.platforms.clone(),
            emulators: self
                .entries
                .iter()
                .map(|e| RegistryEmulator {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    platforms: e.platforms.clone(),
                    archives: e.archives,
                    offered: e.channels.get(os).is_some(),
                    no_install: e.no_install.clone(),
                    cores: e.launch.cores.clone(),
                    saves: crate::units::platforms_with_units(e),
                    content: crate::content::kinds(e),
                    firmware: e
                        .firmware
                        .as_ref()
                        .map(|f| f.platforms.clone())
                        .unwrap_or_default(),
                })
                .collect(),
        }
    }

    /// Entries with an install channel on `os`.
    pub fn offered_on(&self, os: Os) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |e| e.channels.get(os).is_some())
    }

    /// The JSON Schema of one emulator entry, for consumers and editors.
    pub fn entry_schema() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(Entry)).unwrap_or_default()
    }

    fn validate(&self) -> Result<()> {
        let bad = |entry: &str, why: String| Error::Catalog {
            entry: entry.into(),
            why,
        };
        let mut seen = std::collections::BTreeSet::new();
        for e in &self.entries {
            if !seen.insert(&e.id) {
                return Err(bad(&e.id, "duplicate id".into()));
            }
            if e.id.is_empty()
                || !e
                    .id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            {
                return Err(bad(&e.id, "id must be [a-z0-9-]".into()));
            }
            if e.platforms.is_empty() {
                return Err(bad(&e.id, "no platforms".into()));
            }
            for p in &e.platforms {
                if self.platform(p).is_none() {
                    return Err(bad(&e.id, format!("unknown platform {p}")));
                }
            }
            let has_channel = [Os::Linux, Os::Windows, Os::Macos]
                .iter()
                .any(|&os| e.channels.get(os).is_some());
            let banned = e
                .platforms
                .iter()
                .find(|p| NO_INSTALL_PLATFORMS.contains(&p.as_str()));
            if let (Some(p), true) = (banned, has_channel) {
                return Err(bad(
                    &e.id,
                    format!("{p} emulators carry no install channel"),
                ));
            }
            if let Some(fw) = &e.firmware {
                for p in fw.platforms.keys() {
                    if !e.platforms.contains(p) {
                        return Err(bad(
                            &e.id,
                            format!("firmware for {p}, a platform it does not play"),
                        ));
                    }
                }
                if fw.dir.is_none() && fw.install.is_none() {
                    return Err(bad(&e.id, "firmware with neither dir nor install".into()));
                }
                if !fw.keys.is_empty() && fw.dir.is_none() {
                    return Err(bad(
                        &e.id,
                        "firmware keys need a dir to copy the files into".into(),
                    ));
                }
                if let Some(k) = fw.keys.iter().find(|k| !k.value.contains("{path}")) {
                    return Err(bad(
                        &e.id,
                        format!("firmware key {}: the value has no {{path}}", k.key),
                    ));
                }
            }
            // Everything prepare writes stays under the config root.
            let written = e
                .firmware
                .iter()
                .flat_map(|f| {
                    f.dir
                        .iter()
                        .chain(f.unpack.iter().map(|u| &u.into))
                        .chain(f.keys.iter().map(|k| &k.ini))
                        .map(String::as_str)
                        .chain(f.install.iter().flat_map(|i| i.done.all()))
                })
                .chain(
                    [Os::Linux, Os::Windows, Os::Macos]
                        .iter()
                        .flat_map(|&os| e.first_run.get(os).into_iter().flatten())
                        .flat_map(|a| match a {
                            FirstRun::Ini { ini, .. } => vec![ini],
                            FirstRun::Seed { seed, .. } => vec![seed],
                            FirstRun::Dir { dir } => vec![dir],
                            // What is copied comes from beside the exe, so it stays in there too.
                            FirstRun::Copy { copy, to } => vec![copy, to],
                            // A name from `config.files`, checked below.
                            FirstRun::Defaults { .. } => vec![],
                        })
                        .map(String::as_str),
                );
            for rel in written {
                if rel.is_empty() || !is_safe_relative(Path::new(rel)) {
                    return Err(bad(
                        &e.id,
                        format!("{rel} is not a path under the config root"),
                    ));
                }
            }
            if let Some(cfg) = &e.config {
                validate_config(&e.id, cfg)?;
            }
            for os in [Os::Linux, Os::Windows, Os::Macos] {
                for a in e.first_run.get(os).into_iter().flatten() {
                    if let FirstRun::Defaults { defaults, when, .. } = a {
                        // No guard would overwrite a player's values at every launch.
                        if when.is_empty() {
                            return Err(bad(
                                &e.id,
                                format!("{os}: a `defaults` step has no `when`"),
                            ));
                        }
                        let file = e.config.as_ref().and_then(|c| c.files.get(defaults));
                        if file.is_none_or(|f| f.path.get(os).is_none()) {
                            return Err(bad(
                                &e.id,
                                format!("{os}: first_run names no `{defaults}` file of its config"),
                            ));
                        }
                    }
                }
            }
            crate::launch::validate(e).map_err(|why| bad(&e.id, why))?;
            // A `url` channel pins the file's checksum beside its version.
            for os in [Os::Linux, Os::Windows, Os::Macos] {
                if let Some(Channel::Url { sha256, .. }) = e.channels.get(os) {
                    match sha256 {
                        Some(h) if h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()) => {}
                        Some(h) => {
                            return Err(bad(
                                &e.id,
                                format!("{os}: sha256 {h} is not 64 hex digits"),
                            ));
                        }
                        None => {
                            return Err(bad(&e.id, format!("{os}: a url channel pins its sha256")));
                        }
                    }
                }
            }
            if e.no_install.is_some() && has_channel {
                return Err(bad(
                    &e.id,
                    "no_install set, yet a channel is present".into(),
                ));
            }
            if !has_channel && e.no_install.is_none() {
                return Err(bad(&e.id, "no channel and no no_install reason".into()));
            }
            for os in [Os::Linux, Os::Windows, Os::Macos] {
                if let Some(d) = e.detect.get(os)
                    && d.path.is_empty()
                    && d.paths.is_empty()
                    && d.flatpak.is_none()
                {
                    return Err(bad(
                        &e.id,
                        format!(
                            "detect on {os}: no path, paths or flatpak rule; a portable marker \
                             alone never fires, it is looked for beside an exe a rule found"
                        ),
                    ));
                }
                if let Some(d) = e.detect.get(os)
                    && !d.flatpak_also.is_empty()
                    && d.flatpak.is_none()
                {
                    return Err(bad(
                        &e.id,
                        format!("detect on {os}: flatpak_also without a flatpak to stand beside"),
                    ));
                }
            }
            validate_saves(e).map_err(|why| bad(&e.id, why))?;
        }
        let mut names = std::collections::BTreeMap::new();
        for p in &self.platforms {
            for id in &p.emulators {
                if self.get(id).is_none() {
                    return Err(bad(&p.id, format!("unknown emulator {id}")));
                }
            }
            if let Some(e) = p
                .extensions
                .iter()
                .find(|e| !e.starts_with('.') || e.to_ascii_lowercase() != **e || e.len() < 2)
            {
                return Err(bad(&p.id, format!("extension {e} is not `.lowercase`")));
            }
            if let Some(f) = &p.folder
                && (f.markers.is_empty()
                    || f.markers.iter().any(|m| {
                        m.is_empty() || m.starts_with('/') || m.split('/').any(|s| s == "..")
                    }))
            {
                return Err(bad(
                    &p.id,
                    "folder markers are globs inside the game".into(),
                ));
            }
            // One name, one platform: a source's word must never mean two.
            let words = std::iter::once(&p.id)
                .chain(p.aliases.values())
                .chain(p.also.iter());
            for w in words {
                let w = w.to_ascii_lowercase();
                if let Some(other) = names.insert(w.clone(), p.id.clone())
                    && other != p.id
                {
                    return Err(bad(&p.id, format!("{w} also names {other}")));
                }
            }
        }
        Ok(())
    }
}

/// The rules of `saves`: every platform the entry runs is listed or covered by `*`, and only
/// those; each folder is under the config root or beside it (`{data}/`), beside the game
/// (`{game}`), or named by a setting of a file the entry describes.
fn validate_saves(e: &Entry) -> std::result::Result<(), String> {
    if e.saves.is_empty() {
        return Err("no saves: list each platform's folders, or say `unknown` and why".into());
    }
    for key in e.saves.keys() {
        if key != "*" && !e.platforms.contains(key) {
            return Err(format!(
                "saves for {key}, a platform the entry does not run"
            ));
        }
    }
    if !e.saves.contains_key("*")
        && let Some(p) = e.platforms.iter().find(|p| !e.saves.contains_key(*p))
    {
        return Err(format!("no saves for {p}, and no `*`"));
    }
    let files = e.config.as_ref().map(|c| &c.files);
    for (platform, s) in &e.saves {
        let PlatformSaves::Dirs(dirs) = s else {
            continue;
        };
        if dirs.is_empty() {
            return Err(format!(
                "saves for {platform}: no folder; say `unknown` and why"
            ));
        }
        for d in dirs {
            if d.path.is_none() && d.setting.is_none() {
                return Err(format!(
                    "saves for {platform}: a folder with no path and no setting"
                ));
            }
            for p in d.path.iter().flat_map(FilePath::all) {
                let rel = p
                    .strip_prefix("{data}/")
                    .or_else(|| p.strip_prefix("{data}\\"))
                    .unwrap_or(p);
                let ok = p == "{game}"
                    || p == "{data}"
                    || (!rel.is_empty() && !rel.contains('{') && is_safe_relative(Path::new(rel)));
                if !ok {
                    return Err(format!(
                        "saves for {platform}: {p} is not under the config root, beside it \
                         ({{data}}/…) or beside the game ({{game}})"
                    ));
                }
            }
            if let Some(set) = &d.setting
                && !files.is_some_and(|f| f.contains_key(&set.file))
            {
                return Err(format!(
                    "saves for {platform}: the setting's file {} is not described",
                    set.file
                ));
            }
            if let Some(u) = &d.units {
                if let Some(a) = u.adapter.as_deref()
                    && !crate::units::ADAPTERS.contains(&a)
                {
                    return Err(format!("saves for {platform}: no save adapter {a}"));
                }
                let folders = u.shape == UnitShape::Folders;
                if !folders && (u.depth.is_some() || !u.keep.is_empty() || u.adapter.is_some()) {
                    return Err(format!(
                        "saves for {platform}: depth, keep and adapter are for folder units"
                    ));
                }
                if u.depth.is_some_and(|n| n == 0 || n > 6) {
                    return Err(format!(
                        "saves for {platform}: a unit sits 1 to 6 levels down"
                    ));
                }
                if u.under
                    .as_deref()
                    .is_some_and(|x| x.is_empty() || x.contains(['/', '\\']) || x.contains("__"))
                {
                    return Err(format!("saves for {platform}: `under` is one plain name"));
                }
                if d.path.iter().flat_map(FilePath::all).any(|p| p == "{game}")
                    && d.pattern.is_none()
                {
                    return Err(format!(
                        "saves for {platform}: units beside the game need a pattern, or every \
                         game file would be one"
                    ));
                }
            }
        }
    }
    for (platform, c) in &e.content {
        if !e.platforms.contains(platform) {
            return Err(format!(
                "content for {platform}, a platform it does not run"
            ));
        }
        for m in [&c.update, &c.dlc] {
            if let ContentMethod::Adapter { adapter } = m
                && !crate::content::ADAPTERS.contains(&adapter.as_str())
            {
                return Err(format!(
                    "content for {platform}: no content adapter {adapter}"
                ));
            }
            if let ContentMethod::Installer { install } = m
                && !install.iter().any(|a| a.contains("{file}"))
            {
                return Err(format!(
                    "content for {platform}: the installer has no {{file}}"
                ));
            }
        }
    }
    Ok(())
}

/// The rules of a `config` block: files are under the root, knobs are the known ones and
/// carry the one spelling their type takes, every file named exists, every adapter has code.
fn validate_config(id: &str, cfg: &Config) -> Result<()> {
    let bad = |why: String| Error::Catalog {
        entry: id.into(),
        why,
    };
    for (name, f) in &cfg.files {
        for p in f.path.all() {
            let rel = p
                .strip_prefix("{config}/")
                .or_else(|| p.strip_prefix("{config}\\"))
                .unwrap_or(p);
            if rel.is_empty() || !is_safe_relative(Path::new(rel)) {
                return Err(bad(format!(
                    "file {name}: {p} is not under the config root"
                )));
            }
        }
        if let Some(s) = &f.skeleton
            && (s.is_empty() || !is_safe_relative(Path::new(s)))
        {
            return Err(bad(format!("file {name}: {s} is not under /app")));
        }
        match (f.format, &f.root) {
            (Format::Xml, None) => {
                return Err(bad(format!("file {name}: xml needs its root element")));
            }
            (Format::Xml, Some(_)) | (_, None) => {}
            (_, Some(_)) => return Err(bad(format!("file {name}: only xml has a root"))),
        }
    }
    let file_known = |name: &str| cfg.files.contains_key(name);
    for (knob, k) in &cfg.knobs {
        if !KNOBS.contains(&knob.as_str()) {
            return Err(bad(format!(
                "unknown knob {knob}; one of {}",
                KNOBS.join(", ")
            )));
        }
        let Knob::Bound(b) = k else { continue };
        if !file_known(&b.file) {
            return Err(bad(format!("{knob}: no file named {}", b.file)));
        }
        // What each knob's binding carries: the audio knobs `text`, and the device may spell
        // `default` in `values` beside it; only latency has a range.
        let audio = knob.starts_with("audio.");
        let (want_bool, want_scale, want_values) = match knob.as_str() {
            "video.fullscreen" | "video.vsync" | "update_check" => (true, false, false),
            "video.scale" => (false, true, false),
            _ => (false, false, !audio),
        };
        if b.bool.is_some() != want_bool
            || b.scale.is_some() != want_scale
            || b.text.is_some() != audio
            || (b.values.is_some() != want_values && knob != "audio.device")
            || (b.range.is_some() && knob != "audio.latency_ms")
        {
            let want = if want_bool {
                "bool"
            } else if want_scale {
                "scale"
            } else if knob == "audio.device" {
                "text, and values for default"
            } else if audio {
                "text, and a range"
            } else {
                "values"
            };
            return Err(bad(format!("{knob} takes `{want}` and nothing else")));
        }
        match b.native {
            Some(_) if knob != "video.scale" => {
                return Err(bad(format!("{knob}: only video.scale has a native size")));
            }
            Some([w, h]) if w == 0 || h == 0 => {
                return Err(bad(format!("{knob}: the native size {w}×{h} has no area")));
            }
            _ => {}
        }
        if !b.aspects.is_empty() && (knob != "video.scale" || b.native.is_none()) {
            return Err(bad(format!(
                "{knob}: aspects need a video.scale native size"
            )));
        }
        if let Some([w, h]) = b.aspects.iter().find(|[w, h]| *w == 0 || *h == 0) {
            return Err(bad(format!("{knob}: the aspect {w}:{h} has no shape")));
        }
        if let Some(by) = &b.native_by {
            if b.native.is_none() {
                return Err(bad(format!("{knob}: native_by needs a native beside it")));
            }
            if by.key.trim().is_empty() || by.values.is_empty() {
                return Err(bad(format!("{knob}: native_by names no key or no values")));
            }
            if let Some((v, [w, h])) = by.values.iter().find(|(_, [w, h])| *w == 0 || *h == 0) {
                return Err(bad(format!(
                    "{knob}: native_by {v} is {w}×{h}, which has no area"
                )));
            }
        }
        if let Some(t) = &b.text
            && !t.contains("{value}")
        {
            return Err(bad(format!("{knob}: the text has no {{value}}")));
        }
        if let Some([lo, hi]) = b.range
            && lo > hi
        {
            return Err(bad(format!("{knob}: the range runs backwards")));
        }
        if let Some(values) = &b.values {
            let allowed = crate::config::neutral_values(knob);
            if values.is_empty() {
                return Err(bad(format!("{knob}: empty values")));
            }
            for v in values.keys() {
                if !allowed.contains(&v.as_str()) {
                    return Err(bad(format!(
                        "{knob}: {v} is not one of {}",
                        allowed.join(", ")
                    )));
                }
            }
        }
        if let Some(scale) = &b.scale {
            let (min, max) = scale.range();
            let sane = match scale {
                Scale::Lines { base, .. } => *base > 0 && max >= 1,
                Scale::Screen => b.native.is_some(),
                Scale::Map(m) => {
                    let step =
                        |k: &String| k.parse::<f64>().is_ok_and(|n| (1.0..=16.0).contains(&n));
                    m.contains_key("1") && m.keys().all(step)
                }
                _ => min >= 1 && max >= min,
            };
            if !sane || max > 16 {
                return Err(bad(format!("{knob}: a scale runs from 1× to at most 16×")));
            }
        }
        for a in &b.also {
            if a.file.as_deref().is_some_and(|f| !file_known(f)) {
                return Err(bad(format!("{knob}: also {}: no such file", a.key)));
            }
            let spellings = [a.value.is_some(), a.bool.is_some(), a.values.is_some()];
            if spellings.iter().filter(|&&x| x).count() != 1 {
                return Err(bad(format!(
                    "{knob}: also {}: exactly one of value, bool, values",
                    a.key
                )));
            }
            if a.values.as_ref().is_some_and(BTreeMap::is_empty) {
                return Err(bad(format!("{knob}: also {}: empty values", a.key)));
            }
        }
    }
    if let Some(PlayersSupport::Adapter { adapter }) = &cfg.players
        && !adapters::exists(adapter)
    {
        return Err(bad(format!(
            "players adapter {adapter} has no code; one of {}",
            adapters::ADAPTERS
                .iter()
                .map(|a| a.name)
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(())
}

fn parse_entry(id: &str, json: &str) -> Result<Entry> {
    let e: Entry = serde_json::from_str(json).map_err(|e| Error::Catalog {
        entry: id.into(),
        why: e.to_string(),
    })?;
    if e.id != id {
        return Err(Error::Catalog {
            entry: id.into(),
            why: format!("id {} does not match the file name", e.id),
        });
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_is_valid() {
        let c = Catalog::embedded().unwrap();
        assert!(c.get("pcsx2").is_some());
        assert!(c.offered_on(Os::Linux).count() > 10);
    }

    #[test]
    fn every_catalog_file_is_embedded() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/emulators");
        let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .trim_end_matches(".json")
                    .to_string()
            })
            .collect();
        on_disk.sort();
        let embedded: Vec<String> = EMULATORS.iter().map(|(id, _)| id.to_string()).collect();
        assert_eq!(on_disk, embedded, "add the file to EMULATORS in catalog.rs");
    }

    #[test]
    fn from_dir_matches_embedded() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog");
        let c = Catalog::from_dir(&dir).unwrap();
        assert_eq!(
            c.entries().len(),
            Catalog::embedded().unwrap().entries().len()
        );
    }

    #[test]
    fn switch_entries_never_carry_a_channel() {
        let c = Catalog::embedded().unwrap();
        for e in c.entries().iter().filter(|e| {
            e.platforms
                .iter()
                .any(|p| NO_INSTALL_PLATFORMS.contains(&p.as_str()))
        }) {
            assert!(e.channels.get(Os::Linux).is_none() && e.channels.get(Os::Windows).is_none());
            assert!(e.no_install.is_some());
        }
    }

    #[test]
    fn a_url_channel_pins_its_sha256() {
        let mut c = Catalog::embedded().unwrap();
        let e = c.entries.iter_mut().find(|e| e.id == "dolphin").unwrap();
        let Some(Channel::Url { sha256, .. }) = e.channels.windows.as_mut() else {
            panic!("dolphin's windows channel is a url");
        };
        *sha256 = None;
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("pins its sha256"), "{err}");

        let e = c.entries.iter_mut().find(|e| e.id == "dolphin").unwrap();
        let Some(Channel::Url { sha256, .. }) = e.channels.windows.as_mut() else {
            unreachable!()
        };
        *sha256 = Some("abc".into());
        assert!(c.validate().is_err());
    }

    #[test]
    fn firmware_unpacks_under_the_config_root() {
        let mut c = Catalog::embedded().unwrap();
        let e = c.entries.iter_mut().find(|e| e.id == "eden").unwrap();
        let unpack = e.firmware.as_mut().unwrap().unpack.as_mut().unwrap();
        unpack.into = "../../.ssh".into();
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("not a path under the config root"), "{err}");
    }

    #[test]
    fn first_run_defaults_name_a_config_file_and_a_guard() {
        let broken = |change: fn(&mut String, &mut Vec<crate::model::Guard>)| {
            let mut c = Catalog::embedded().unwrap();
            let e = c.entries.iter_mut().find(|e| e.id == "cemu").unwrap();
            let steps = e.first_run.windows.as_mut().unwrap();
            let Some(FirstRun::Defaults { defaults, when, .. }) = steps.last_mut() else {
                unreachable!()
            };
            change(defaults, when);
            c.validate().unwrap_err().to_string()
        };
        let err = broken(|d, _| *d = "gui".into());
        assert!(err.contains("names no `gui` file"), "{err}");
        let err = broken(|_, w| w.clear());
        assert!(err.contains("has no `when`"), "{err}");
    }

    #[test]
    fn a_portable_marker_alone_detects_nothing_and_is_refused() {
        let mut c = Catalog::embedded().unwrap();
        let e = c.entries.iter_mut().find(|e| e.id == "melonds").unwrap();
        let w = e.detect.windows.as_mut().unwrap();
        w.paths.clear();
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("never fires"), "{err}");
    }

    #[test]
    fn every_platform_has_saves_and_every_save_folder_stays_put() {
        let fresh = || Catalog::embedded().unwrap();
        let mut c = fresh();
        let e = c.entries.iter_mut().find(|e| e.id == "dolphin").unwrap();
        e.saves.remove("wii");
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("no saves for wii"), "{err}");

        let mut c = fresh();
        let e = c.entries.iter_mut().find(|e| e.id == "pcsx2").unwrap();
        let ps2 = e.saves.remove("ps2").unwrap();
        e.saves.insert("ps3".into(), ps2.clone());
        e.saves.insert("ps2".into(), ps2);
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("does not run"), "{err}");

        for bad in ["../../.ssh", "/etc", "{data}/../x", "x/{game}"] {
            let mut c = fresh();
            let e = c.entries.iter_mut().find(|e| e.id == "pcsx2").unwrap();
            let Some(PlatformSaves::Dirs(dirs)) = e.saves.get_mut("ps2") else {
                unreachable!()
            };
            dirs[0].path = Some(FilePath::Same(bad.into()));
            let err = c.validate().unwrap_err().to_string();
            assert!(err.contains("not under the config root"), "{bad}: {err}");
        }

        let mut c = fresh();
        let e = c.entries.iter_mut().find(|e| e.id == "pcsx2").unwrap();
        let Some(PlatformSaves::Dirs(dirs)) = e.saves.get_mut("ps2") else {
            unreachable!()
        };
        dirs[0].setting.as_mut().unwrap().file = "nope".into();
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("file nope"), "{err}");
    }

    #[test]
    fn schema_is_generated() {
        let s = Catalog::entry_schema();
        assert!(s.get("properties").is_some());
    }

    #[test]
    fn schema_file_is_current() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/schema/entry.schema.json");
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            on_disk,
            Catalog::entry_schema(),
            "regenerate with: hermir catalog schema > crates/hermir/catalog/schema/entry.schema.json"
        );
    }
}
