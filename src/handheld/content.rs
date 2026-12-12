//! What runs here, whatever the firmware: the ROMs and carts it has
//! emulators for, our LÖVE, and the Linux builds the SDL shim can route
//! to the screen, with the reasons the rest cannot.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::butlerd::types::{
    Action, Arch, Candidate, Engine, EngineInfo, Flavor, LaunchExternalSelector,
    LaunchInspectResult, LinuxInfo, Platform,
};

use super::*;

/// What the handhelds ship, assumed when the host's cannot be read.
pub(super) const FALLBACK_GLIBC_VERSION: (u32, u32) = (2, 38);

/// ROM system IDs used by the library filter and dash engine metadata.
pub(super) const ROM_IDS: [&str; 25] = [
    "nes",
    "snes",
    "gb",
    "gbc",
    "gba",
    "nds",
    "3ds",
    "md",
    "32x",
    "sms",
    "gg",
    "pce",
    "lynx",
    "ngp",
    "a26",
    "c64",
    "zx",
    "amiga",
    "n64",
    "psx",
    "ps2",
    "psp",
    "saturn",
    "segacd",
    "dreamcast",
];
/// dash's disc formats, and the systems it reads out of their headers.
/// `.bin` is not one: it needs its `.cue`, and alone it matches far too much.
pub(super) const DISC_EXTS: [&str; 3] = ["cue", "iso", "chd"];
pub(super) const DISC_IDS: [&str; 6] = ["psx", "ps2", "psp", "saturn", "segacd", "dreamcast"];
/// Fantasy consoles: dash names their carts as payloads of their own,
/// the firmware assigns them like any system.
pub(super) const PICO8: &str = "pico8";
pub(super) const TIC80: &str = "tic80";

/// An emulated system the firmware has an emulator for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct System {
    /// dash's id, e.g. `gba`.
    pub id: String,
    /// The firmware's name for the system.
    pub(crate) name: String,
    /// The firmware's default launcher for it.
    pub(crate) launcher: String,
    /// The core file the launcher loads.
    pub(crate) core: String,
    /// The system's display name.
    pub(crate) label: String,
}

impl System {
    /// The system dash's `id` names, if this firmware has one.
    pub fn for_id(id: &str) -> Option<&'static System> {
        systems().get(id)
    }

    /// The system a file is a ROM for, by extension, if it runs here.
    pub fn for_file(path: &Path) -> Option<&'static System> {
        System::for_id(id_for_file(path)?)
    }
}

/// Every system the firmware resolves, by dash id. Read once.
pub(super) fn systems() -> &'static HashMap<String, System> {
    #[cfg(test)]
    if let Some(fake) = super::fake::firmware() {
        return fake.systems;
    }
    static SYSTEMS: OnceLock<HashMap<String, System>> = OnceLock::new();
    SYSTEMS.get_or_init(|| firmware().map(|f| f.systems()).unwrap_or_default())
}

/// The dash id a file's name says it is a ROM for. Only extensions dash
/// takes on the name alone; `.bin`, `.cue`, `.iso` and `.chd` need a
/// header and would match too much here.
pub(super) fn id_for_file(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.ends_with(".p8.png") {
        return Some(PICO8);
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "nes" => "nes",
        "sfc" | "smc" => "snes",
        "gb" => "gb",
        "gbc" => "gbc",
        "gba" => "gba",
        "md" | "gen" => "md",
        "32x" => "32x",
        "sms" => "sms",
        "gg" => "gg",
        "pce" => "pce",
        "lnx" => "lynx",
        "ngp" | "ngc" => "ngp",
        "a26" => "a26",
        "d64" | "prg" | "t64" => "c64",
        "tzx" | "z80" | "sna" | "szx" => "zx",
        "adf" => "amiga",
        "z64" | "n64" | "v64" => "n64",
        "p8" => PICO8,
        "tic" => TIC80,
        _ => return None,
    })
}

/// Something in an install folder the firmware can run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Native {
        path: PathBuf,
    },
    /// A file the firmware's emulator plays with the system's core;
    /// fantasy console carts count.
    Rom {
        path: PathBuf,
        system: &'static System,
    },
    /// A `.love` file, or a folder with `main.lua` at its root.
    Love {
        path: PathBuf,
    },
}

impl Content {
    /// What a file is, by name, if the firmware can run it.
    pub fn for_file(path: &Path) -> Option<Content> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if ext == "love" {
            return Some(Content::Love {
                path: path.to_path_buf(),
            });
        }
        System::for_file(path).map(|system| Content::Rom {
            path: path.to_path_buf(),
            system,
        })
    }

    pub fn label(&self) -> &str {
        match self {
            Content::Native { .. } => "Linux build",
            Content::Rom { system, .. } => &system.label,
            Content::Love { .. } => "LÖVE",
        }
    }

    pub(super) fn path(&self) -> &Path {
        match self {
            Content::Native { path } | Content::Rom { path, .. } | Content::Love { path } => path,
        }
    }
}

/// Whether the firmware can run a file with this name. Used before an
/// install, when the name is all there is; once installed, butler's
/// inspection identifies the payload ([`content_for`]).
pub fn runs_here(path: &Path) -> bool {
    Content::for_file(path).is_some() || disc_runs_here(path)
}

/// A disc image names its system in its header, which butler only reads
/// once the game is installed, so before that any disc system being here
/// has to do.
pub(super) fn disc_runs_here(path: &Path) -> bool {
    is_disc_image(path) && DISC_IDS.iter().any(|id| System::for_id(id).is_some())
}

pub(super) fn is_disc_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| DISC_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// The payload flavors the firmware has runtimes for, in dash's words,
/// for filtering uploads before installation.
pub fn runtimes() -> Vec<String> {
    let mut runtimes = Vec::new();
    if love().is_some() {
        runtimes.push("love".to_string());
    }
    if System::for_id(PICO8).is_some() {
        runtimes.push("pico8-cart".to_string());
    }
    if System::for_id(TIC80).is_some() {
        runtimes.push("tic80-cart".to_string());
    }
    runtimes.extend(
        ROM_IDS
            .iter()
            .filter(|id| System::for_id(id).is_some())
            .map(|id| format!("rom:{id}")),
    );
    runtimes
}

/// Resolve a game payload to an installed runtime or explain what it needs.
pub fn content_for(candidate: &Candidate, path: PathBuf) -> Result<Content, String> {
    let engine = candidate.engine.as_ref();
    let id = match candidate.flavor {
        Flavor::Love => {
            let Some(love) = love() else {
                return Err("this device has no LÖVE".to_string());
            };
            let wanted = engine.and_then(|e| e.version.as_deref()).unwrap_or("");
            return match love_blocker(wanted, &love.version) {
                Some(why) => Err(why),
                None => Ok(Content::Love { path }),
            };
        }
        Flavor::ROM => engine
            .filter(|e| e.engine == Engine::ROM)
            .and_then(|e| e.details.as_ref()?.get("system")?.as_str())
            .unwrap_or(""),
        Flavor::Pico8Cart => {
            // A web export's carts are packed into its JavaScript.
            let format = engine
                .and_then(|e| e.details.as_ref()?.get("format")?.as_str())
                .unwrap_or("");
            if format == "js" {
                return Err("PICO-8 web exports are not supported yet".to_string());
            }
            PICO8
        }
        Flavor::TIC80Cart => TIC80,
        other => return Err(format!("no runtime for {other:?} on this device")),
    };
    if id.is_empty() {
        // dash leaves the system empty for a disc image it could not read.
        return Err("could not tell which system this is for".to_string());
    }
    match System::for_id(id) {
        Some(system) => Ok(Content::Rom { path, system }),
        None => Err(format!("no emulator for {id} on this device")),
    }
}

/// The entry Butler validates and the runtime we selected for it.
pub struct LaunchChoice {
    pub target: LaunchExternalSelector,
    pub content: Content,
    pub label: String,
}

impl LaunchChoice {
    pub fn validate(
        &self,
        params: &crate::butlerd::types::ExternalLaunchParams,
    ) -> anyhow::Result<()> {
        use anyhow::{Context, ensure};
        let target = params.target.as_ref().context("missing launch target")?;
        let c = target
            .candidate
            .as_ref()
            .context("missing launch candidate")?;
        let action = target.action.as_ref();
        ensure!(
            Path::new(&params.install_folder).join(&target.relative_path) == self.content.path(),
            "install folder changed"
        );
        ensure!(
            !action.is_some_and(sandboxed),
            "This game requires a sandbox, which this device cannot provide"
        );
        ensure!(
            target.relative_path == self.target.relative_path
                && Some(c.flavor) == self.target.flavor
                && !helper(c)
                && Path::new(&target.full_target_path) == self.content.path()
                && action.map(|a| &a.name) == self.target.action_name.as_ref()
                && action.map(|a| &a.path) == self.target.action_path.as_ref(),
            "launch target changed"
        );
        match &self.content {
            Content::Native { .. } => {
                if let Some(reason) = native_problem(c) {
                    anyhow::bail!("{reason}");
                }
            }
            other => ensure!(
                content_for(c, target.full_target_path.clone().into())
                    .map_err(anyhow::Error::msg)?
                    == *other,
                "runtime changed"
            ),
        }
        Ok(())
    }
}

fn native_problem(c: &Candidate) -> Option<String> {
    if c.flavor == Flavor::Script {
        if let Some(interpreter) = c
            .script_info
            .as_ref()
            .and_then(|s| s.interpreter.as_deref())
            // Dash keeps the entire shebang, including interpreter arguments.
            .and_then(|line| line.split_ascii_whitespace().next())
            && interpreter.starts_with('/')
            && !Path::new(interpreter).is_file()
        {
            return Some(format!("needs {interpreter}"));
        }
        return None;
    }
    if let Some(os) = c
        .linux_info
        .as_ref()
        .and_then(|info| info.os.as_deref())
        .filter(|os| !os.is_empty())
    {
        return Some(format!("is a build for {os}"));
    }
    if let Some(loader) = c
        .linux_info
        .as_ref()
        .and_then(|info| info.interpreter.as_deref())
        && loader.starts_with('/')
        && !Path::new(loader).is_file()
    {
        return Some(format!("needs {loader}"));
    }
    if let Some(reason) = c.linux_info.as_ref().and_then(native_blocker) {
        return Some(reason);
    }
    if c.arch.or_else(|| c.linux_info.as_ref()?.arch) != Some(Arch::Arm64) {
        return Some("needs an arm64 Linux build".into());
    }
    None
}

fn helper(c: &Candidate) -> bool {
    c.helper.as_ref().is_some_and(|s| !s.is_empty())
}

fn sandboxed(action: &Action) -> bool {
    action.sandbox == Some(true)
}

/// Extraction executes the image, so apply the same restrictions as Play.
pub fn appimages(scan: &LaunchInspectResult) -> Vec<PathBuf> {
    scan.candidates
        .iter()
        .filter(|c| {
            let p = Path::new(&c.path);
            c.flavor == Flavor::NativeLinux
                && is_appimage(p)
                && unpacked_from(p).is_none()
                && !helper(c)
                && native_problem(c).is_none()
                && !scan.actions.iter().any(|a| {
                    sandboxed(&a.action)
                        && a.matches.iter().any(|m| {
                            m.relative_path == c.path
                                || m.candidate.as_ref().is_some_and(|mc| mc.path == c.path)
                        })
                })
        })
        .map(|c| Path::new(&scan.install_folder).join(&c.path))
        .collect()
}

pub fn launch_choices(scan: &LaunchInspectResult) -> (Vec<LaunchChoice>, Vec<String>) {
    let mut choices = Vec::new();
    let mut reasons = Vec::new();
    let mut blocked_images = Vec::new();
    for c in &scan.candidates {
        if c.flavor == Flavor::NativeLinux
            && !helper(c)
            && let Some((image, _)) = unpacked_from(Path::new(&c.path))
            && let Some(reason) = native_problem(c)
        {
            reasons.push(format!("{} {reason}", image.display()));
            blocked_images.push(image);
        }
    }

    // A manifest can give the same file several distinct launch actions.
    // Never offer a bare path in place of a sandboxed action.
    let mut protected = std::collections::HashSet::new();
    for entry in &scan.actions {
        for m in &entry.matches {
            let Some(c) = &m.candidate else { continue };
            if sandboxed(&entry.action) {
                protected.insert(c.path.as_str());
                reasons.push(format!(
                    "{} requires a sandbox, which this device cannot provide",
                    entry.action.name
                ));
                continue;
            }
            if entry.action.platform.is_some_and(|p| p != Platform::Linux) {
                continue;
            }
            if let Some(choice) = choice(
                scan,
                &m.relative_path,
                c,
                Some(&entry.action),
                &blocked_images,
                &mut reasons,
            ) {
                choices.push(choice);
            }
        }
    }
    if choices.is_empty() {
        let mut natives = Vec::new();
        for c in &scan.candidates {
            if protected.contains(c.path.as_str())
                || unpacked_from(Path::new(&c.path))
                    .is_some_and(|(image, _)| protected.contains(image.to_string_lossy().as_ref()))
            {
                continue;
            }
            let Some(item) = choice(scan, &c.path, c, None, &blocked_images, &mut reasons) else {
                continue;
            };
            if matches!(item.content, Content::Native { .. }) {
                // AppRun stands in for the image one level above it.
                let unpacked = unpacked_from(Path::new(&c.path)).is_some();
                natives.push((c.depth - i64::from(unpacked), item));
            } else {
                choices.push(item);
            }
        }
        // Only compatible native launchers compete. Keep runtime payloads
        // available even when a wrapper script wins over its binaries.
        if let Some(depth) = natives.iter().map(|(depth, _)| *depth).min() {
            natives.retain(|(d, _)| *d == depth);
            let is_script = |item: &LaunchChoice| item.target.flavor == Some(Flavor::Script);
            if natives.iter().filter(|(_, item)| is_script(item)).count() == 1 {
                natives.retain(|(_, item)| is_script(item));
            }
            choices.extend(natives.into_iter().map(|(_, item)| item));
        }
    }
    choices.sort_by_key(|item| !matches!(item.content, Content::Native { .. }));
    let mut seen = std::collections::HashSet::new();
    choices.retain(|item| {
        seen.insert((
            item.target.relative_path.clone(),
            item.target.action_name.clone(),
            item.target.action_path.clone(),
        ))
    });
    if choices.is_empty() && reasons.is_empty() {
        reasons.push(
            if scan.candidates.is_empty() {
                "No games found in this installation"
            } else {
                "This game has no compatible build for this device"
            }
            .into(),
        );
    }
    (choices, reasons)
}

fn choice(
    scan: &LaunchInspectResult,
    path: &str,
    c: &Candidate,
    action: Option<&Action>,
    blocked: &[PathBuf],
    reasons: &mut Vec<String>,
) -> Option<LaunchChoice> {
    if helper(c) {
        return None;
    }
    let relative = Path::new(path);
    let image = unpacked_from(relative);
    if image
        .as_ref()
        .is_some_and(|(file, run)| !run || blocked.contains(file))
    {
        return None;
    }
    let full = Path::new(&scan.install_folder).join(relative);
    let content = match c.flavor {
        Flavor::NativeLinux | Flavor::Script => {
            if let Some(reason) = native_problem(c) {
                if image.is_none() {
                    reasons.push(format!("{path} {reason}"));
                }
                return None;
            }
            if is_appimage(relative) || is_appimage(Path::new(&c.path)) {
                return None;
            }
            Content::Native { path: full }
        }
        Flavor::Love | Flavor::ROM | Flavor::Pico8Cart | Flavor::TIC80Cart => content_for(c, full)
            .map_err(|reason| reasons.push(reason))
            .ok()?,
        _ => return None,
    };
    let file = image
        .as_ref()
        .map_or(relative, |(p, _)| p.as_path())
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(path);
    let label = match action {
        Some(a) => format!("{} — {file} ({})", a.name, content.label()),
        None => format!("{file} ({})", content.label()),
    };
    Some(LaunchChoice {
        target: LaunchExternalSelector {
            relative_path: path.into(),
            flavor: Some(c.flavor),
            action_name: action.map(|a| a.name.clone()),
            action_path: action.map(|a| a.path.clone()),
        },
        content,
        label,
    })
}

/// Why a Linux build cannot run here, from what butler read out of its
/// executable, or `None` when nothing says it cannot. The screen is the
/// usual problem: only the firmware's SDL2 can open it, so a build must
/// link that, or bundle an SDL2 the shim can redirect there. butler
/// keeps 32-bit ARM builds as a fallback for arm64 hosts, which this
/// firmware cannot honour: it has no 32-bit loader or libraries.
pub fn native_blocker(info: &LinuxInfo) -> Option<String> {
    blocker(info, glibc_version())
}

pub(super) fn blocker(info: &LinuxInfo, glibc: (u32, u32)) -> Option<String> {
    match info.arch {
        Some(Arch::Arm64) | None => {}
        Some(Arch::Arm) => {
            return Some("is a 32-bit ARM build; this device runs 64-bit only".into());
        }
        Some(_) => return Some("is not an ARM build".into()),
    }
    if let Some(version) = info.glibc_version.as_deref()
        && let Some(needed) = parse_version(version)
        && needed > glibc
    {
        return Some(format!(
            "needs glibc {version}; this device has {}.{}",
            glibc.0, glibc.1
        ));
    }
    let bundled = info.sdl_bundled.unwrap_or(false);
    let dynamic_api = info.sdl_dynamic_api.unwrap_or(false);
    match info.sdl.as_deref() {
        Some("2") if bundled && !dynamic_api => Some(
            "has its own SDL2 built in without the dynamic API, so it cannot reach this device's screen"
                .to_string(),
        ),
        Some("2") => None,
        Some(other) => Some(format!(
            "uses SDL{other}, which cannot reach this device's screen yet"
        )),
        None => {
            let display = info.display.as_deref().unwrap_or(&[]);
            if display.is_empty() {
                None
            } else {
                Some(format!(
                    "draws through {} rather than SDL2, which this device does not have",
                    display.join(", ")
                ))
            }
        }
    }
}

/// A target from itch.io's scan of an upload. dash names the info fields
/// differently there than in a Candidate, so it gets its own type.
#[derive(Debug, Default, Deserialize)]
pub struct ScannedTarget {
    #[serde(default)]
    pub flavor: Flavor,
    #[serde(default)]
    pub arch: Option<Arch>,
    #[serde(default)]
    pub engine: Option<EngineInfo>,
    #[serde(default)]
    pub linux_info: Option<LinuxInfo>,
}

/// Whether a scanned target would run once installed, by the checks
/// launching it makes, except that a LÖVE game must say its version.
pub fn scanned_target_runs_here(target: &ScannedTarget) -> bool {
    scanned_target_fits(target, glibc_version())
}

pub(super) fn scanned_target_fits(target: &ScannedTarget, glibc: (u32, u32)) -> bool {
    match target.flavor {
        Flavor::NativeLinux => {
            let info = target.linux_info.as_ref();
            let arch = info.and_then(|i| i.arch).or(target.arch);
            arch == Some(Arch::Arm64)
                && info.is_none_or(|i| {
                    i.os.as_deref().unwrap_or("").is_empty() && blocker(i, glibc).is_none()
                })
        }
        // A LÖVE game that does not say its version only runs if picked.
        Flavor::Love if !target.engine.as_ref().is_some_and(love_version_known) => false,
        flavor => {
            let candidate = Candidate {
                flavor,
                engine: target.engine.clone(),
                ..Default::default()
            };
            content_for(&candidate, PathBuf::new()).is_ok()
        }
    }
}

pub(super) fn love_version_known(engine: &EngineInfo) -> bool {
    parse_version(engine.version.as_deref().unwrap_or("")).is_some()
}

pub(super) fn parse_version(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor))
}

/// The host's C library; a build wanting a newer one fails to load.
pub fn glibc_version() -> (u32, u32) {
    static VERSION: OnceLock<(u32, u32)> = OnceLock::new();
    *VERSION.get_or_init(|| host_glibc_version().unwrap_or(FALLBACK_GLIBC_VERSION))
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) fn host_glibc_version() -> Option<(u32, u32)> {
    // SAFETY: returns a pointer to a static NUL-terminated string.
    let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
    parse_version(version.to_str().ok()?)
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(super) fn host_glibc_version() -> Option<(u32, u32)> {
    None
}
