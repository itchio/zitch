//! Knulli (a Batocera fork): detected by its os-release and its
//! launcher, so a Knulli card mounted on a desktop is not one. zitch runs
//! there as a Ports entry, which EmulationStation starts through
//! `emulatorlauncher`. That is also what starts every game from the menu:
//! it takes a system's name and a ROM, picks the emulator and core from
//! its defaults and the user's settings, and writes the emulator's
//! config. A game is started here the same way.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::*;

const OS_RELEASE: &str = "/etc/os-release";

/// What the menu runs for every game.
const LAUNCHER: &str = "/usr/bin/emulatorlauncher";

/// Each system's emulator and core; the second file is the board's and
/// wins.
const DEFAULTS: [&str; 2] = [
    "/usr/share/knulli/configgen/configgen-defaults.yml",
    "/usr/share/knulli/configgen/configgen-defaults-arch.yml",
];

/// The user's settings, among them an emulator or core chosen for a
/// system (`gba.core=gpsp`) or for all (`global.emulator=...`).
const CONF: &str = "/userdata/system/knulli.conf";

/// The menu's systems, read for their display names.
const ES_SYSTEMS: &str = "/usr/share/emulationstation/es_systems.cfg";

const CORES: &str = "/usr/lib/libretro";

const BOARD: &str = "/boot/boot/knulli.board";
const VERSION: &str = "/usr/share/knulli/knulli.version";

/// Where the menu's games have HOME.
const HOME: &str = "/userdata/system";

/// What our launch script sets for zitch that a game started by the menu
/// doesn't have.
const PORT_ENV: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "SDL_GAMECONTROLLERCONFIG",
];

/// Knulli's system names and their dash ids.
const IDS: &[(&str, &str)] = &[
    ("nes", "nes"),
    ("snes", "snes"),
    ("gb", "gb"),
    ("gbc", "gbc"),
    ("gba", "gba"),
    ("nds", "nds"),
    ("megadrive", "md"),
    ("sega32x", "32x"),
    ("mastersystem", "sms"),
    ("gamegear", "gg"),
    ("pcengine", "pce"),
    ("lynx", "lynx"),
    ("ngp", "ngp"),
    ("atari2600", "a26"),
    ("c64", "c64"),
    ("zxspectrum", "zx"),
    ("amiga500", "amiga"),
    ("n64", "n64"),
    ("psx", "psx"),
    ("psp", "psp"),
    ("saturn", "saturn"),
    ("segacd", "segacd"),
    ("dreamcast", "dreamcast"),
    ("pico8", PICO8),
    ("tic80", TIC80),
];

/// A system's emulator and core.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choice {
    emulator: String,
    core: String,
}

impl Choice {
    fn set(&mut self, key: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        match key.trim() {
            "emulator" => self.emulator = value.to_string(),
            "core" => self.core = value.to_string(),
            _ => {}
        }
    }
}

/// Reads the `emulator` and `core` of each top-level entry of a defaults
/// file into `choices`, over what is there. The files are YAML, of which
/// this reads only that much.
fn read_defaults(yml: &str, choices: &mut HashMap<String, Choice>) {
    let mut current: Option<String> = None;
    for line in yml.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        match (indent, &current) {
            (0, _) => current = Some(key.to_string()),
            (2, Some(system)) => choices.entry(system.clone()).or_default().set(key, value),
            _ => {}
        }
    }
}

/// The user's choice for `system` out of `knulli.conf`, over `choice`:
/// `global.*` first, then the system's own.
fn read_conf(conf: &str, system: &str, choice: &mut Choice) {
    for scope in ["global", system] {
        for line in conf.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key
                .trim()
                .strip_prefix(scope)
                .and_then(|k| k.strip_prefix('.'));
            if let Some(key) = key {
                choice.set(key, value);
            }
        }
    }
}

/// The text of the first `<tag>` element in `xml`.
fn element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = start + xml[start..].find(&format!("</{tag}>"))?;
    Some(xml[start..end].trim())
}

/// The menu's display name for each system.
fn read_labels(es_systems: &str) -> HashMap<&str, &str> {
    es_systems
        .split("<system>")
        .skip(1)
        .filter_map(|system| Some((element(system, "name")?, element(system, "fullname")?)))
        .collect()
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn resolve_systems() -> HashMap<String, System> {
    let mut choices = HashMap::new();
    for path in DEFAULTS {
        read_defaults(&read(path), &mut choices);
    }
    let conf = read(CONF);
    let es_systems = read(ES_SYSTEMS);
    let labels = read_labels(&es_systems);
    IDS.iter()
        .filter_map(|(name, id)| {
            let mut choice = choices.remove(*name)?;
            read_conf(&conf, name, &mut choice);
            if choice.emulator.is_empty() {
                return None;
            }
            let core = Path::new(CORES).join(format!("{}_libretro.so", choice.core));
            if choice.emulator == "libretro" && !core.is_file() {
                return None;
            }
            let system = System {
                id: id.to_string(),
                name: name.to_string(),
                launcher: choice.emulator,
                core: choice.core,
                label: labels.get(name).unwrap_or(name).to_string(),
            };
            Some((system.id.clone(), system))
        })
        .collect()
}

/// A process's command line.
fn command_line(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        raw.split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect(),
    )
}

fn parent(pid: u32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("PPid:"))?;
    line.trim().parse().ok().filter(|pid| *pid > 1)
}

/// The pads as the menu named them to the launcher (`-p1index 0 -p1guid
/// ...`), out of its command line; each option has one value.
fn pad_args(command_line: &[String]) -> Vec<String> {
    let is_pad = |arg: &str| {
        arg.strip_prefix("-p")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    command_line
        .windows(2)
        .filter(|pair| is_pad(&pair[0]))
        .flat_map(|pair| pair.iter().cloned())
        .collect()
}

/// The pad options of the launcher that started zitch, which the menu
/// gives to no one else; the launcher writes each emulator's pad config
/// from them.
fn own_pad_args() -> Vec<String> {
    let launcher = Path::new(LAUNCHER).file_name();
    let mut pid = std::process::id();
    while let Some(up) = parent(pid) {
        pid = up;
        let Some(line) = command_line(pid) else { break };
        if line
            .iter()
            .take(2)
            .any(|arg| Path::new(arg).file_name() == launcher)
        {
            return pad_args(&line);
        }
    }
    log::warn!("not started by {LAUNCHER}; games get no pad config");
    Vec::new()
}

fn launch_rom(
    system: &System,
    rom: &Path,
    started: &Started,
    env: &HashMap<String, String>,
) -> Result<()> {
    let mut command = Command::new(LAUNCHER);
    command
        .args(own_pad_args())
        .arg("-system")
        .arg(&system.name)
        .arg("-rom")
        .arg(rom)
        .arg("-systemname")
        .arg(&system.label)
        .env("HOME", HOME)
        .envs(env);
    for name in PORT_ENV {
        command.env_remove(name);
    }
    let status = spawn_launcher(&mut command, started)
        .with_context(|| format!("running {LAUNCHER}"))?
        .wait()
        .with_context(|| format!("waiting for {LAUNCHER}"))?;
    // The launcher passes on the emulator's status, which is its own
    // quit's, so it only says whether the launcher ran.
    match status.code() {
        Some(code) => {
            log::debug!("{LAUNCHER} exited with {code}");
            Ok(())
        }
        None => bail!("{LAUNCHER} was killed by a signal"),
    }
}

fn os_name(os_release: &str) -> Option<&str> {
    os_release.lines().find_map(|line| {
        let value = line.strip_prefix("OS_NAME=")?;
        Some(value.trim_matches('"'))
    })
}

fn read_trimmed(path: &str) -> Option<String> {
    let value = std::fs::read_to_string(path).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

pub(super) struct Knulli;

static KNULLI: Knulli = Knulli;

pub(super) fn detect() -> Option<&'static dyn Firmware> {
    let os_release = std::fs::read_to_string(OS_RELEASE).ok()?;
    let knulli = os_name(&os_release) == Some("knulli") && Path::new(LAUNCHER).is_file();
    knulli.then_some(&KNULLI as &dyn Firmware)
}

impl Firmware for Knulli {
    fn name(&self) -> &'static str {
        "knulli"
    }

    /// The board, e.g. `rg35xx-h`, and the release, e.g. `scarab
    /// 2026/05/11 00:09`.
    fn details(&self) -> Vec<(&'static str, String)> {
        let mut details = Vec::new();
        if let Some(board) = read_trimmed(BOARD) {
            details.push(("board", board));
        }
        if let Some(version) = read_trimmed(VERSION) {
            details.push(("release", version));
        }
        details
    }

    fn systems(&self) -> HashMap<String, System> {
        resolve_systems()
    }

    fn launch_rom(
        &self,
        _name: &str,
        system: &System,
        rom: &Path,
        started: &Started,
        env: &HashMap<String, String>,
    ) -> Result<()> {
        launch_rom(system, rom, started, env)
    }

    fn game_home(&self) -> Option<PathBuf> {
        Some(PathBuf::from(HOME))
    }

    /// The firmware's kill combo asks EmulationStation to end what it
    /// launched, which is zitch and the game under it.
    fn quit_combo(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "default:
  emulator:
  core:
  options:
    hud_support:        true

# 0-C

gba:
  emulator: libretro
  core:     mgba
nds:
  emulator: libretro
  core:     desmume
bennugd:
  options:
    hud_support: false
";

    const ARCH: &str = "default:
  options:
    gfxbackend: gl
nds:
  emulator: advanced_drastic
  core:     advanced_drastic
";

    fn choice(emulator: &str, core: &str) -> Choice {
        Choice {
            emulator: emulator.into(),
            core: core.into(),
        }
    }

    #[test]
    fn board_defaults_win() {
        let mut choices = HashMap::new();
        read_defaults(BASE, &mut choices);
        read_defaults(ARCH, &mut choices);
        assert_eq!(choices["gba"], choice("libretro", "mgba"));
        assert_eq!(
            choices["nds"],
            choice("advanced_drastic", "advanced_drastic")
        );
        assert_eq!(choices["default"], Choice::default());
        // Options are not a system's emulator.
        assert!(!choices.contains_key("options"));
    }

    #[test]
    fn user_settings_win_over_defaults() {
        let conf = "#snes.core=snes9x_next\nglobal.emulator=libretro\ngba.core=gpsp\ngbc.core=sameboy\ngba.ratio=4/3\n";
        let mut gba = choice("other", "mgba");
        read_conf(conf, "gba", &mut gba);
        assert_eq!(gba, choice("libretro", "gpsp"));
        let mut gb = choice("libretro", "gambatte");
        read_conf(conf, "gb", &mut gb);
        assert_eq!(gb, choice("libretro", "gambatte"));
    }

    #[test]
    fn labels_come_from_the_menu() {
        let xml = "<systemList>
  <system>
        <fullname>Game Boy Advance</fullname>
        <name>gba</name>
        <emulators><emulator name=\"libretro\"><cores><core>gpsp</core></cores></emulator></emulators>
  </system>
  <system>
        <name>broken</name>
  </system>
</systemList>";
        let labels = read_labels(xml);
        assert_eq!(labels.get("gba"), Some(&"Game Boy Advance"));
        assert_eq!(labels.len(), 1);
    }

    #[test]
    fn pads_are_taken_from_the_launcher() {
        let line: Vec<String> = [
            "/usr/bin/python",
            "/usr/bin/emulatorlauncher",
            "-p1index",
            "0",
            "-p1name",
            "Anbernic RG35XX-H Controller",
            "-p1devicepath",
            "/dev/input/event1",
            "-system",
            "ports",
            "-rom",
            "/userdata/roms/ports/itch.io.sh",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            pad_args(&line),
            [
                "-p1index",
                "0",
                "-p1name",
                "Anbernic RG35XX-H Controller",
                "-p1devicepath",
                "/dev/input/event1"
            ]
        );
    }

    #[test]
    fn os_release_names_knulli() {
        let os_release = "NAME=Batocera.linux\nID=buildroot\nOS_NAME=\"knulli\"\nOS_VERSION=\n";
        assert_eq!(os_name(os_release), Some("knulli"));
        assert_eq!(os_name("NAME=Batocera.linux\n"), None);
    }
}
