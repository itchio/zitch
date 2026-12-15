//! muOS: detected by its launch script, which also runs ROMs the way
//! its menu does; its RetroArch cores and launch scripts per system,
//! read from its assign metadata on Jacaranda, its core.json on
//! Andromeda and its file per system on Supernova; and its panic combo,
//! which kills the process named in a file.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

use super::*;

pub(super) const LAUNCH_SCRIPT: &str = "/opt/muos/script/mux/launch.sh";
/// Where Andromeda keeps the launch handoff files; Jacaranda uses /tmp.
pub(super) const RUN_DIR: &str = "/run/muos";
/// The firmware's version, e.g. `2612_SUPERNOVA`.
pub(super) const VERSION: &str = "/opt/muos/config/system/version";
/// The hardware model, e.g. `rg35xx-h` or `tui-brick-pro`.
pub(super) const BOARD_NAME: &str = "/opt/muos/device/config/board/name";
/// The governor the firmware goes back to after content.
pub(super) const DEFAULT_GOVERNOR: &str = "/opt/muos/device/config/cpu/default";
/// The firmware's systems on Jacaranda: `assign.json` maps ids to a
/// folder per system, each with a `global.ini` naming its default
/// launcher and an ini per launcher naming the core. The launch script
/// reads the launcher named in rom_go from here.
pub(super) const ASSIGN_DIR: &str = "/opt/muos/share/info/assign";
/// The same on Andromeda: `core.json` holds each system by name, with
/// its `friendly` ids, its cores in a `libretro` and an `external` group,
/// and `default` naming one. The user copy wins, as it does in the launch
/// script. The launcher the script wants is the core's key with a prefix
/// for its group: `mu-` sends a libretro core to Pickles, `ext-` an
/// external one to its own launcher, and no prefix means RetroArch,
/// which the menu never picks.
pub(super) const MANIFEST_DIR: &str = "/opt/muos/share/info/manifest";
pub(super) const USER_MANIFEST_DIR: &str = "/run/muos/storage/info/manifest";
/// Supernova split `core.json` into a file per system, named for the
/// system inside a folder per namespace: `Nintendo/Nintendo Game Boy
/// Color.json`. A user file of the same name in any namespace replaces
/// the firmware's (`manifest.sh`).
pub(super) const SYSTEM_DIR: &str = "/opt/muos/share/info/manifest/core";
pub(super) const USER_SYSTEM_DIR: &str = "/run/muos/storage/info/manifest/core";
pub(super) const CORE_DIR: &str = "/opt/muos/share/core";
/// What the firmware's R2+Select+B panic combo kills (`proc_die.sh`).
/// The app launcher set it to zitch; while a game has the screen it must
/// name the game, or the combo kills zitch under it and orphans the game.
/// A name is looked up with `pgrep` (`-x` on Jacaranda, `-f` on
/// Andromeda), so a process started by path only matches by pid.
pub(super) const FOREGROUND_PROCESS: &str = "/opt/muos/config/system/foreground_process";
/// Where the firmware keeps its apps. An app installed to the SD card
/// lands under the second.
pub(super) const APPLICATION_DIRS: [&str; 2] = [
    "/opt/muos/share/application",
    "/run/muos/storage/application",
];
/// Where the Archive Manager looks for a package to install.
const ARCHIVE_DIR: &str = "/mnt/mmc/ARCHIVE";

/// dash ids that `assign.json` spells differently.
pub(super) fn assign_key(id: &str) -> &str {
    match id {
        "a26" => "a2600",
        "zx" => "zxs",
        other => other,
    }
}

/// Whether this is Andromeda's or Supernova's layout rather than
/// Jacaranda's.
fn core_json_here() -> bool {
    Path::new(SYSTEM_DIR).is_dir()
        || [USER_MANIFEST_DIR, MANIFEST_DIR]
            .iter()
            .any(|dir| Path::new(dir).join("core.json").is_file())
}

/// The systems this firmware lists: Supernova's files when it has them,
/// or `core.json`, the user copy first, as the launch script picks it.
fn read_core_json() -> Option<CoreJson> {
    if Path::new(SYSTEM_DIR).is_dir() {
        return Some(read_system_dirs(&[
            Path::new(SYSTEM_DIR),
            Path::new(USER_SYSTEM_DIR),
        ]));
    }
    [USER_MANIFEST_DIR, MANIFEST_DIR].iter().find_map(|dir| {
        let path = Path::new(dir).join("core.json");
        parse_core_json(&std::fs::read_to_string(path).ok()?)
    })
}

/// Every `<namespace>/<system>.json` under `dirs`, by system. A later
/// directory's file replaces an earlier one's; a file that doesn't
/// parse is skipped.
pub(super) fn read_system_dirs(dirs: &[&Path]) -> CoreJson {
    let mut systems = CoreJson::new();
    let entries = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
    };
    for dir in dirs {
        for path in entries(dir).flat_map(|namespace| entries(&namespace)) {
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            let Ok(json) = std::fs::read_to_string(&path) else {
                continue;
            };
            match serde_json::from_str(&json) {
                Ok(system) => {
                    systems.insert(name.to_string(), system);
                }
                Err(error) => log::warn!("{}: {error}", path.display()),
            }
        }
    }
    systems
}

/// Every system that resolves here, by dash id.
pub(super) fn resolve_systems() -> HashMap<String, System> {
    let systems = read_systems();
    if systems.is_empty() {
        log::warn!("no emulator systems found; ROMs and carts won't launch");
    }
    systems
}

fn read_systems() -> HashMap<String, System> {
    let ids = ROM_IDS.iter().chain(&[PICO8, TIC80]);
    if let Some(systems) = read_core_json() {
        let board = board();
        ids.filter_map(|id| {
            let system = resolve_core(id, &systems, board.as_deref())?;
            Some((id.to_string(), system))
        })
        .collect()
    } else {
        let dir = Path::new(ASSIGN_DIR);
        let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).ok();
        let aliases = read("assign.json")
            .map(|json| parse_assign(&json))
            .unwrap_or_default();
        ids.filter_map(|id| Some((id.to_string(), resolve(id, &aliases, read)?)))
            .collect()
    }
}

/// `core.json`: systems by name.
type CoreJson = HashMap<String, CoreSystem>;

#[derive(serde::Deserialize)]
pub(super) struct CoreSystem {
    default: String,
    #[serde(default)]
    friendly: Vec<String>,
    #[serde(default)]
    libretro: HashMap<String, Core>,
    #[serde(default)]
    external: HashMap<String, Core>,
}

#[derive(serde::Deserialize)]
pub(super) struct Core {
    core: String,
    #[serde(default)]
    require: Require,
}

/// What a core needs to be offered at all.
#[derive(Default, serde::Deserialize)]
pub(super) struct Require {
    /// The boards it runs on; any when empty.
    #[serde(default)]
    device: Vec<String>,
}

pub(super) fn parse_core_json(json: &str) -> Option<CoreJson> {
    match serde_json::from_str(json) {
        Ok(systems) => Some(systems),
        Err(error) => {
            log::warn!("core.json: {error}");
            None
        }
    }
}

/// Resolves a dash id to the system listing it as `friendly`, and that
/// system's default core in whichever group has it.
pub(super) fn resolve_core(id: &str, systems: &CoreJson, board: Option<&str>) -> Option<System> {
    let key = assign_key(id);
    let (assign, system) = systems
        .iter()
        .find(|(_, s)| s.friendly.iter().any(|f| f == key))?;
    let found = [("mu-", &system.libretro), ("ext-", &system.external)]
        .into_iter()
        .find_map(|(prefix, group)| Some((prefix, group.get(&system.default)?)));
    let Some((prefix, core)) = found else {
        log::warn!("{assign}: default core {} is not listed", system.default);
        return None;
    };
    let devices = &core.require.device;
    if !devices.is_empty() && !board.is_some_and(|b| devices.iter().any(|d| d == b)) {
        log::info!(
            "{assign}: {} only runs on {}",
            system.default,
            devices.join(", ")
        );
        return None;
    }
    Some(System {
        id: id.to_string(),
        name: assign.to_string(),
        launcher: format!("{prefix}{}", system.default),
        core: core.core.clone(),
        label: assign.to_string(),
    })
}

/// `assign.json`: aliases to assign folder names.
pub(super) fn parse_assign(json: &str) -> HashMap<String, String> {
    match serde_json::from_str::<HashMap<String, serde_json::Value>>(json) {
        Ok(map) => map
            .into_iter()
            .filter_map(|(k, v)| Some((k, v.as_str()?.to_string())))
            .collect(),
        Err(error) => {
            log::warn!("assign.json: {error}");
            HashMap::new()
        }
    }
}

/// `key=` under `[section]`; bare lines are skipped.
pub(super) fn ini_value<'a>(ini: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut in_section = false;
    for line in ini.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name.trim() == section;
        } else if in_section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim());
        }
    }
    None
}

/// Resolves a dash id through `assign.json`, `global.ini` and the default
/// launcher's ini. `read` takes a path relative to the assign folder.
pub(super) fn resolve(
    id: &str,
    aliases: &HashMap<String, String>,
    read: impl Fn(&str) -> Option<String>,
) -> Option<System> {
    let assign = aliases.get(assign_key(id))?;
    let global = read(&format!("{assign}/global.ini"))?;
    let Some(launcher) = ini_value(&global, "global", "default") else {
        log::warn!("{assign}/global.ini names no default launcher");
        return None;
    };
    let Some(ini) = read(&format!("{assign}/{launcher}.ini")) else {
        log::warn!("{assign}/{launcher}.ini is missing");
        return None;
    };
    let Some(core) = ini_value(&ini, launcher, "core") else {
        log::warn!("{assign}/{launcher}.ini names no core");
        return None;
    };
    let label = ini_value(&global, "global", "name").unwrap_or(assign);
    Some(System {
        id: id.to_string(),
        name: assign.to_string(),
        launcher: launcher.to_string(),
        core: core.to_string(),
        label: label.to_string(),
    })
}

/// What the frontend writes before running the launch script: the
/// content to run, the CPU governor while it runs, and a colour filter.
pub(super) struct Handoff {
    pub(super) rom: PathBuf,
    pub(super) governor: PathBuf,
    pub(super) filter: PathBuf,
}

/// The firmware releases whose launch handoff differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    Jacaranda,
    Andromeda,
}

impl Release {
    pub fn name(self) -> &'static str {
        match self {
            Release::Jacaranda => "jacaranda",
            Release::Andromeda => "andromeda",
        }
    }
}

/// Which release this is. /run/muos exists on Jacaranda too, so the
/// directory says nothing; the launch script names its own files, and
/// only Jacaranda's spells out /tmp/rom_go.
pub fn release() -> Release {
    static RELEASE: OnceLock<Release> = OnceLock::new();
    *RELEASE.get_or_init(|| {
        let script = std::fs::read_to_string(LAUNCH_SCRIPT).unwrap_or_default();
        if script.contains("/tmp/rom_go") {
            Release::Jacaranda
        } else {
            Release::Andromeda
        }
    })
}

/// The release's name out of the firmware's version, as device info
/// reports it: `supernova` from `2612_SUPERNOVA`.
pub(super) fn codename(version: &str) -> Option<String> {
    let name = version.trim().rsplit('_').next()?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| name.to_ascii_lowercase())
}

/// The hardware model the firmware was built for, e.g. `rg35xx-h`.
pub fn board() -> Option<String> {
    let name = std::fs::read_to_string(BOARD_NAME).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Which names this firmware uses for the launch handoff.
pub(super) fn handoff() -> &'static Handoff {
    static HANDOFF: OnceLock<Handoff> = OnceLock::new();
    HANDOFF.get_or_init(|| match release() {
        Release::Jacaranda => Handoff {
            rom: PathBuf::from("/tmp/rom_go"),
            governor: PathBuf::from("/tmp/gov_go"),
            filter: PathBuf::from("/tmp/flt_go"),
        },
        Release::Andromeda => {
            let run = Path::new(RUN_DIR);
            Handoff {
                rom: run.join("content"),
                governor: run.join("governor"),
                filter: run.join("filter"),
            }
        }
    })
}

/// Runs `rom` in the firmware's emulator for `system`.
fn launch_rom(
    name: &str,
    system: &System,
    rom: &Path,
    started: &Started,
    env: &HashMap<String, String>,
) -> Result<()> {
    let System {
        name: assign,
        launcher,
        core,
        ..
    } = system;
    // Without the core or the ini the launch script exits at once with
    // the reason only in the log.
    if core_json_here() {
        let so = Path::new(CORE_DIR).join(core);
        if core.ends_with(".so") && !so.is_file() {
            bail!(
                "This muOS has no {launcher} emulator for {assign}: {} is missing",
                so.display()
            );
        }
    } else {
        let ini = Path::new(ASSIGN_DIR)
            .join(assign)
            .join(format!("{launcher}.ini"));
        if !ini.is_file() {
            bail!(
                "This muOS has no {launcher} emulator for {assign}: it needs {core} in \
                 {CORE_DIR} and {}",
                ini.display()
            );
        }
    }
    let dir = rom
        .parent()
        .and_then(Path::to_str)
        .context("ROM path is not a directory path")?;
    let file = rom
        .file_name()
        .and_then(|f| f.to_str())
        .context("ROM path has no file name")?;
    // launch.sh reads nine lines: name, core, system, two it ignores,
    // launcher, then the folder in two parts it joins, and the file.
    let rom_go = format!("{name}\n{core}\n{assign}\n\n\n{launcher}\n{dir}\n\n{file}\n");
    let files = handoff();
    std::fs::write(&files.rom, rom_go)
        .with_context(|| format!("writing {}", files.rom.display()))?;
    let governor = std::fs::read_to_string(DEFAULT_GOVERNOR).unwrap_or_else(|_| "ondemand".into());
    std::fs::write(&files.governor, governor.trim())
        .with_context(|| format!("writing {}", files.governor.display()))?;
    std::fs::write(&files.filter, "")
        .with_context(|| format!("writing {}", files.filter.display()))?;
    // The app's own config and cache live next to its binary (see
    // mux_launch.sh); the emulator has to find the firmware's instead, or
    // it starts with no button mappings.
    let mut command = Command::new("/bin/sh");
    command
        .arg(LAUNCH_SCRIPT)
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .envs(env);
    let status = spawn_launcher(&mut command, started)
        .with_context(|| format!("running {LAUNCH_SCRIPT}"))?
        .wait()
        .with_context(|| format!("waiting for {LAUNCH_SCRIPT}"))?;
    // The script's status is that of its last housekeeping line (a test
    // for a paired Discord PC that usually fails), not the emulator's, so
    // it only tells us whether the script ran at all.
    match status.code() {
        Some(_) => {
            log::debug!("{LAUNCH_SCRIPT} exited with {status}");
            Ok(())
        }
        None => bail!("{LAUNCH_SCRIPT} was killed by a signal"),
    }
}

fn set_foreground(process: &str) {
    if let Err(error) = std::fs::write(FOREGROUND_PROCESS, process) {
        log::warn!("setting {FOREGROUND_PROCESS}: {error}");
    }
}

pub(super) struct Muos;

static MUOS: Muos = Muos;

/// muOS, when its launch script is here.
pub(super) fn detect() -> Option<&'static dyn Firmware> {
    Path::new(LAUNCH_SCRIPT)
        .exists()
        .then_some(&MUOS as &dyn Firmware)
}

impl Firmware for Muos {
    fn name(&self) -> &'static str {
        "muos"
    }

    fn details(&self) -> Vec<(&'static str, String)> {
        let mut details = Vec::new();
        if let Some(board) = board() {
            details.push(("board", board));
        }
        // The launch script only tells Jacaranda from what came after.
        let named = std::fs::read_to_string(VERSION)
            .ok()
            .and_then(|version| codename(&version));
        details.push((
            "release",
            named.unwrap_or_else(|| release().name().to_string()),
        ));
        details
    }

    fn systems(&self) -> HashMap<String, System> {
        resolve_systems()
    }

    fn launch_rom(
        &self,
        name: &str,
        system: &System,
        rom: &Path,
        started: &Started,
        env: &HashMap<String, String>,
    ) -> Result<()> {
        launch_rom(name, system, rom, started, env)
    }

    /// muOS ships no LÖVE of its own: what is there belongs to whichever
    /// bundled app happens to be written in LÖVE, and those come and go
    /// between releases.
    fn love_candidates(&self) -> Vec<PathBuf> {
        APPLICATION_DIRS
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flatten()
            .filter_map(|entry| entry.ok())
            .flat_map(|app| {
                let app = app.path();
                [app.join("love"), app.join(".game/bin/love")]
            })
            .collect()
    }

    /// The frontend's own library path comes with the launch, and its
    /// gl4es crashes.
    fn keeps_library_dir(&self, dir: &Path) -> bool {
        dir != Path::new("/usr/lib/gl4es") && !dir.starts_with("/opt/muos/frontend")
    }

    /// The frontend's cursor preload comes with the launch too, and
    /// libmucursor's SDL_Init override fails a game whose SDL lives in a
    /// bundled shared library.
    fn game_env(&self, env: &mut Vec<(String, OsString)>) {
        env.push(("LD_PRELOAD".to_string(), OsString::new()));
    }

    /// Names the game's process to the panic combo.
    fn game_started(&self, pid: u32) {
        set_foreground(&pid.to_string());
    }

    /// Names zitch again. RetroArch's launcher script names itself and
    /// never puts the app back. The name is the binary's, which the port
    /// build spells `zitch.aarch64`.
    fn game_ended(&self) {
        let name = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.file_name()?.to_str().map(str::to_string))
            .unwrap_or_else(|| "zitch".to_string());
        set_foreground(&name);
    }

    fn update_archive_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from(ARCHIVE_DIR))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const ASSIGN_JSON: &str = r#"{ "nes": "Nintendo NES - Famicom", "gba": "Nintendo Game Boy Advance",
  "md": "Sega Mega Drive - Genesis", "a2600": "Atari 2600", "pico8": "PICO-8", "n64": "Nintendo N64" }"#;

    const NES_GLOBAL: &str = "[global]\nname=Nintendo NES - Famicom\ndefault=mu-fceumm\n\
catalogue=Nintendo NES - Famicom\nlookup=0\n\n[friendly]\nNintendo NES - Famicom\nNES\nFamicom\n";

    const NES_LAUNCHER: &str = "[mu-fceumm]\nname=mu-FCEUmm\ncore=fceumm_libretro.so\n\n\
[launch]\nprep=\nexec=/opt/muos/script/launch/mu-general.sh\ndone=\n";

    fn fixture() -> HashMap<&'static str, &'static str> {
        HashMap::from([
            ("Nintendo NES - Famicom/global.ini", NES_GLOBAL),
            ("Nintendo NES - Famicom/mu-fceumm.ini", NES_LAUNCHER),
            (
                "Atari 2600/global.ini",
                "[global]\nname=Atari 2600\ndefault=stella\n",
            ),
            (
                "Atari 2600/stella.ini",
                "[stella]\nname=Stella\ncore=stella_libretro.so\n",
            ),
            (
                "Nintendo Game Boy Advance/global.ini",
                "[global]\nname=Nintendo Game Boy Advance\ndefault=mgba\n",
            ),
        ])
    }

    fn lookup(id: &str) -> Option<System> {
        let files = fixture();
        resolve(id, &parse_assign(ASSIGN_JSON), |rel| {
            files.get(rel).map(|s| s.to_string())
        })
    }

    #[test]
    fn assign_json_maps_ids_to_folders() {
        let aliases = parse_assign(ASSIGN_JSON);
        assert_eq!(aliases["nes"], "Nintendo NES - Famicom");
        assert_eq!(aliases["md"], "Sega Mega Drive - Genesis");
        assert!(!aliases.contains_key("nds"));
        assert!(parse_assign("not json").is_empty());
    }

    #[test]
    fn ini_values_come_from_their_section() {
        assert_eq!(
            ini_value(NES_GLOBAL, "global", "default"),
            Some("mu-fceumm")
        );
        assert_eq!(
            ini_value(NES_GLOBAL, "global", "name"),
            Some("Nintendo NES - Famicom")
        );
        assert_eq!(ini_value(NES_GLOBAL, "friendly", "default"), None);
        assert_eq!(
            ini_value(NES_LAUNCHER, "mu-fceumm", "core"),
            Some("fceumm_libretro.so")
        );
        assert_eq!(ini_value(NES_LAUNCHER, "launch", "prep"), Some(""));
        assert_eq!(ini_value(NES_LAUNCHER, "mu-fceumm", "exec"), None);
    }

    #[test]
    fn ids_resolve_through_the_assign_metadata() {
        assert_eq!(
            lookup("nes"),
            Some(System {
                id: "nes".into(),
                name: "Nintendo NES - Famicom".into(),
                launcher: "mu-fceumm".into(),
                core: "fceumm_libretro.so".into(),
                label: "Nintendo NES - Famicom".into(),
            })
        );
        // a26 is a2600 in assign.json.
        let a26 = lookup("a26").unwrap();
        assert_eq!(a26.id, "a26");
        assert_eq!(a26.name, "Atari 2600");
        assert_eq!(a26.core, "stella_libretro.so");
        // Not in assign.json at all.
        assert_eq!(lookup("nds"), None);
        // In assign.json, but no folder.
        assert_eq!(lookup("md"), None);
        // A folder whose default launcher ini is missing.
        assert_eq!(lookup("gba"), None);
    }

    const CORE_JSON: &str = r#"{
      "Nintendo Game Boy Advance": {
        "name": "Nintendo Game Boy Advance",
        "default": "mgba",
        "friendly": ["gba", "gameboyadvance"],
        "bios": [{"file": "gba_bios.bin"}],
        "libretro": {
          "gpsp": {"name": "gpSP", "core": "gpsp_libretro.so"},
          "mgba": {"name": "mGBA", "core": "mgba_libretro.so", "governor": "performance"}
        }
      },
      "Atari 2600": {
        "default": "stella",
        "friendly": ["a2600", "2600"],
        "libretro": {"stella": {"core": "stella_libretro.so"}}
      },
      "Nintendo 3DS": {
        "default": "azahar - standalone",
        "runtime": "external",
        "friendly": ["3ds"],
        "external": {
          "azahar - standalone": {
            "core": "ext-azahar",
            "launcher": "azahar.sh",
            "require": {"device": ["rg-vita-pro"]}
          }
        }
      },
      "PICO-8": {
        "default": "picante8",
        "friendly": ["pico8", "pico"],
        "libretro": {"picante8": {"core": "picante8_libretro.so"}},
        "external": {"pico-8 - standalone": {"core": "ext-pico8-scale", "launcher": "pico8.sh"}}
      },
      "Nintendo N64": {
        "default": "mupen64plus - standalone - glide",
        "friendly": ["n64"],
        "libretro": {"mupen64plus next": {"core": "mupen64plus_next_libretro.so"}},
        "external": {
          "mupen64plus - standalone - glide": {"core": "ext-mupen64plus-gliden64", "launcher": "mupen64plus.sh"}
        }
      },
      "Nintendo NES - Famicom": {"default": "nestopia", "friendly": ["nes"], "libretro": {}},
      "Nintendo DS": {"default": "melonds", "libretro": {"melonds": {"core": "melonds_libretro.so"}}}
    }"#;

    fn core(id: &str, board: Option<&str>) -> Option<System> {
        resolve_core(id, &parse_core_json(CORE_JSON).unwrap(), board)
    }

    #[test]
    fn ids_resolve_through_core_json() {
        assert_eq!(
            core("gba", None),
            Some(System {
                id: "gba".into(),
                name: "Nintendo Game Boy Advance".into(),
                launcher: "mu-mgba".into(),
                core: "mgba_libretro.so".into(),
                label: "Nintendo Game Boy Advance".into(),
            })
        );
        // a26 is a2600 in the friendly ids.
        let a26 = core("a26", None).unwrap();
        assert_eq!(a26.name, "Atari 2600");
        assert_eq!(a26.launcher, "mu-stella");
        // The default is in the libretro group; the external one is not picked.
        assert_eq!(core("pico8", None).unwrap().core, "picante8_libretro.so");
        // The default is only in the external group.
        let n64 = core("n64", None).unwrap();
        assert_eq!(n64.core, "ext-mupen64plus-gliden64");
        assert_eq!(n64.launcher, "ext-mupen64plus - standalone - glide");
        // No system lists it as friendly.
        assert_eq!(core("nds", None), None);
        assert_eq!(core("md", None), None);
        // Listed, but its default core is not.
        assert_eq!(core("nes", None), None);
        assert!(parse_core_json("not json").is_none());
    }

    #[test]
    fn systems_come_from_a_file_each_on_supernova() {
        let root = std::env::temp_dir().join(format!("zitch-muos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, json: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, json).unwrap();
        };
        let gbc = |default: &str| {
            format!(
                r#"{{"catalogue": "Nintendo Game Boy Color", "default": "{default}",
                "friendly": ["gbc"], "runtime": "libretro", "libretro": {{
                "gambatte": {{"core": "gambatte_libretro.so", "config": "Gambatte"}},
                "mgba": {{"core": "mgba_libretro.so"}}}}}}"#
            )
        };
        write(
            "base/Nintendo/Nintendo Game Boy Color.json",
            &gbc("gambatte"),
        );
        write(
            "base/Atari/Atari 2600.json",
            r#"{"default": "stella", "friendly": ["a2600"],
            "libretro": {"stella": {"core": "stella_libretro.so"}}}"#,
        );
        write("base/Atari/broken.json", "not json");
        write("base/optimised.json", "{}");
        let (base, user) = (root.join("base"), root.join("user"));

        let systems = read_system_dirs(&[&base, &user]);
        assert_eq!(systems.len(), 2);
        let found = resolve_core("gbc", &systems, None).unwrap();
        assert_eq!(found.name, "Nintendo Game Boy Color");
        assert_eq!(found.launcher, "mu-gambatte");
        assert_eq!(found.core, "gambatte_libretro.so");
        assert_eq!(
            resolve_core("a26", &systems, None).unwrap().launcher,
            "mu-stella"
        );

        // A user file replaces the system of the same name, in any namespace.
        write("user/Other/Nintendo Game Boy Color.json", &gbc("mgba"));
        let systems = read_system_dirs(&[&base, &user]);
        assert_eq!(systems.len(), 2);
        assert_eq!(
            resolve_core("gbc", &systems, None).unwrap().launcher,
            "mu-mgba"
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_release_is_named_by_the_version_file() {
        assert_eq!(codename("2612_SUPERNOVA\n").as_deref(), Some("supernova"));
        assert_eq!(codename("2606.0_ANDROMEDA").as_deref(), Some("andromeda"));
        assert_eq!(codename("2606.0"), None);
        assert_eq!(codename(""), None);
    }

    #[test]
    fn a_core_for_other_boards_is_left_out() {
        assert_eq!(core("3ds", Some("rg34xx-sp")), None);
        assert_eq!(core("3ds", None), None);
        assert_eq!(core("3ds", Some("rg-vita-pro")).unwrap().core, "ext-azahar");
    }
}
