//! Start native games, LÖVE and firmware emulators in their own process groups.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::butlerd::types::ExternalLaunchParams;
use crate::report::{Run, STDERR_TAIL, Strategy};

use super::*;

/// Sent exactly once after the game enters its own process group.
pub type Started = std::sync::mpsc::Sender<Instant>;

/// The process group of the content running now, so [`stop`] can end
/// it: the emulator is a grandchild behind the launch script, so a
/// group is the only handle on it. One game runs at a time.
pub(super) static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub(super) struct Running {
    group: u32,
    /// The group leader is a firmware launch script with housekeeping
    /// after the emulator, so a stop spares it.
    launcher: bool,
}
/// Set by [`stop`], cleared by [`begin`]. A stop can land while butler
/// is still deciding what to run, before there is a group to signal;
/// the spawn that follows checks it and ends the child at once.
pub(super) static STOPPED: AtomicBool = AtomicBool::new(false);

/// Marks the start of a launch, so a stop asked for during it counts.
pub fn begin() {
    STOPPED.store(false, Ordering::SeqCst);
}

/// Hands the screen over where the firmware needs it to be, once there
/// is nothing left to ask the user; hold the result until the launch is
/// over.
pub fn hand_over() -> Handover {
    Handover::begin(firmware().is_some_and(|f| f.hands_over_display()))
}

/// The worker owns the child until exit. A failed spawn drops the start
/// sender, so the RPC handler can report the failure immediately.
pub fn launch(
    name: &str,
    content: &Content,
    params: &ExternalLaunchParams,
    started: &Started,
    run: &mut Run,
) -> Result<()> {
    let args = &params.args;
    let env = &params.env;
    log::info!(
        "launching {} as {}",
        content.path().display(),
        content.label()
    );
    let file = content
        .path()
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let result = match content {
        Content::Native { path } => {
            run.strategy = Some(Strategy::Native);
            run.launch_target = Some(format!(
                "native {}",
                params
                    .target
                    .as_ref()
                    .context("missing native target")?
                    .relative_path
            ));
            let mut cmd = Command::new(path);
            cmd.args(args).envs(game_env()).envs(env).current_dir(
                params
                    .working_directory
                    .as_ref()
                    .context("missing working directory")?,
            );
            // Match Butler's native TMP/TEMP convention. Only remove a
            // directory this launch created.
            let temp = PathBuf::from(&params.install_folder).join(".itch/temp");
            let created = std::fs::create_dir(&temp).is_ok();
            if created {
                cmd.env("TMP", &temp).env("TEMP", &temp);
            }
            let outcome = run_direct(&mut cmd, started, run);
            if created && let Err(error) = std::fs::remove_dir_all(&temp) {
                log::warn!("cleaning {}: {error}", temp.display());
            }
            outcome
        }
        Content::Rom { path, system } => {
            if !args.is_empty() {
                log::warn!("ignoring manifest arguments {args:?} for a ROM");
            }
            run.strategy = Some(Strategy::Retroarch);
            run.core = Some(system.core.clone());
            run.launch_target = Some(format!("rom:{} {file}", system.id));
            match firmware() {
                Some(firmware) => firmware.launch_rom(name, system, path, started, env),
                None => bail!("no firmware to run a ROM"),
            }
        }
        Content::Love { path } => {
            run.strategy = Some(Strategy::Love);
            run.launch_target = Some(match love_version() {
                Some(version) => format!("love:{version} {file}"),
                None => format!("love {file}"),
            });
            launch_love(path, args, env, started, run)
        }
    };
    *RUNNING.lock().unwrap_or_else(|p| p.into_inner()) = None;
    result
}

/// Direct games share a process group, stderr capture and exit reporting.
pub(super) fn run_direct(command: &mut Command, started: &Started, run: &mut Run) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    command.stderr(std::process::Stdio::piped());
    let (mut child, spawned) = spawn(command, false, started)
        .with_context(|| format!("running {program} (check the executable and its interpreter)"))?;
    let drain = child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || stderr_tail(pipe)));
    let status = child
        .wait()
        .with_context(|| format!("waiting for {program}"))?;
    let elapsed = spawned.elapsed();
    if let Some(tail) = drain.and_then(|d| d.join().ok()) {
        run.stderr_tail = tail;
    }
    run.exit_code = status.code();
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        run.signal = status.signal();
    }
    if !status.success() && !STOPPED.load(Ordering::SeqCst) {
        // Match Butler's native launcher. Firmware quit shortcuts can kill
        // a game by signal, so keep late exits in diagnostics only.
        if elapsed <= Duration::from_secs(10) {
            bail!("{program} exited with {status}");
        }
        log::warn!("{program} exited with {status} after {elapsed:?}");
    }
    Ok(())
}

/// Tells the firmware the screen is zitch's again.
pub fn game_ended() {
    *RUNNING.lock().unwrap_or_else(|p| p.into_inner()) = None;
    if let Some(firmware) = firmware() {
        firmware.game_ended();
    }
}

/// Whether the hotkey and Start, held, get the user out of a game here:
/// zitch ends its own games on it, and the firmware's emulators quit on
/// the same combo.
pub fn quit_combo() -> bool {
    firmware().is_some_and(|f| f.quit_combo())
}

/// Whether holding the quit combo ends what is running now: on a
/// firmware that asks for it, a game zitch started itself. An emulator
/// behind the firmware's launcher quits on the firmware's own combo, and
/// the launcher is still tidying up when ours would land.
pub fn ends_on_quit_combo() -> bool {
    let running = *RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    matches!(
        running,
        Some(Running {
            launcher: false,
            ..
        })
    ) && firmware().is_some_and(|f| f.quit_combo())
}

/// Request a stop and report whether a process has already started.
/// Before spawn the caller can cancel a pending lock request directly.
pub fn stop() -> bool {
    STOPPED.store(true, Ordering::SeqCst);
    let running = *RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    match running {
        Some(Running {
            group,
            launcher: true,
        }) => end_group_but_leader(group),
        Some(Running { group, .. }) => end_group(group),
        None => return false,
    }
    true
}

/// Ends the running game before zitch exits, waiting for it: a game in
/// a group of its own outlives a quit that signals only zitch's.
pub fn stop_before_exit() {
    STOPPED.store(true, Ordering::SeqCst);
    let Some(running) = *RUNNING.lock().unwrap_or_else(|p| p.into_inner()) else {
        return;
    };
    let pids = if running.launcher {
        emulator_processes(running.group)
    } else {
        members(running.group, true)
    };
    if pids.is_empty() {
        return;
    }
    log::info!("stopping process group {} before exiting", running.group);
    kill(Signal::Term, pids.iter().map(|pid| *pid as i32));
    let deadline = Instant::now() + EXIT_GRACE;
    loop {
        let alive: Vec<u32> = pids.iter().copied().filter(|pid| is_alive(*pid)).collect();
        if alive.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            log::warn!("killing {alive:?}, still up after SIGTERM");
            kill(Signal::Kill, alive.iter().map(|pid| *pid as i32));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What a process gets to leave on SIGTERM before SIGKILL, as muOS's
/// own quit allows; its muxretro takes no notice of SIGTERM.
const TERM_GRACE: Duration = Duration::from_secs(3);

/// [`TERM_GRACE`] when zitch itself is quitting: BananaOS's menu kills
/// zitch 2 s after its own SIGTERM.
const EXIT_GRACE: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy)]
enum Signal {
    Term,
    Kill,
}

/// Sends the signal to each target: a pid, or a process group as its
/// negated id. 0 and -1 (our own group, every process) are refused.
fn kill(signal: Signal, targets: impl IntoIterator<Item = i32>) {
    for target in targets {
        if target.abs() <= 1 {
            log::warn!("not signalling {target}");
            continue;
        }
        #[cfg(unix)]
        {
            let number = match signal {
                Signal::Term => libc::SIGTERM,
                Signal::Kill => libc::SIGKILL,
            };
            // SAFETY: kill takes two integers and touches no memory.
            if unsafe { libc::kill(target, number) } != 0 {
                let error = std::io::Error::last_os_error();
                // Already gone is what we wanted.
                if error.raw_os_error() != Some(libc::ESRCH) {
                    log::warn!("signalling {target}: {error}");
                }
            }
        }
        #[cfg(not(unix))]
        let _ = signal;
    }
}

pub(super) fn end_group(group: u32) {
    log::info!("stopping process group {group}");
    kill(Signal::Term, [-(group as i32)]);
    kill_later(members(group, true));
}

/// muOS runs launch.sh -> mu-general.sh -> muxretro. Both scripts must
/// stay alive to wait for the emulator and finish the firmware cleanup.
fn emulator_processes(group: u32) -> Vec<u32> {
    let mut children = members(group, false);
    let parents: Vec<u32> = children
        .iter()
        .filter_map(|&pid| {
            stat_after_name(pid)?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        })
        .collect();
    children.retain(|pid| {
        let shell = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_owned()))
            .is_some_and(|n| {
                matches!(n.to_str(), Some("sh" | "bash" | "dash" | "ash" | "busybox"))
            });
        !shell || !parents.contains(pid)
    });
    children
}

fn end_group_but_leader(group: u32) {
    log::info!("stopping process group {group} but its leader");
    let members = emulator_processes(group);
    if members.is_empty() {
        // Quit can arrive before the launcher forks the emulator.
        end_group(group);
    } else {
        kill(Signal::Term, members.iter().map(|pid| *pid as i32));
        kill_later(members);
    }
}

/// Kills what is still up at the end of [`TERM_GRACE`].
fn kill_later(pids: Vec<u32>) {
    if pids.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let deadline = Instant::now() + TERM_GRACE;
        loop {
            let alive: Vec<u32> = pids.iter().copied().filter(|pid| is_alive(*pid)).collect();
            if alive.is_empty() {
                return;
            }
            if Instant::now() >= deadline {
                log::warn!("killing {alive:?}, still up after SIGTERM");
                kill(Signal::Kill, alive.iter().map(|pid| *pid as i32));
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// The group's processes, from /proc.
fn members(group: u32, with_leader: bool) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| with_leader || *pid != group)
        .filter(|pid| process_group(*pid) == Some(group))
        .collect()
}

/// A process's stat line past the parenthesised name.
fn stat_after_name(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(stat[stat.rfind(')')? + 1..].to_string())
}

fn process_group(pid: u32) -> Option<u32> {
    stat_after_name(pid)?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

/// Up and not a zombie.
fn is_alive(pid: u32) -> bool {
    stat_after_name(pid).is_some_and(|stat| stat.split_whitespace().next() != Some("Z"))
}

/// A stop spares the firmware script so it can clean up after the emulator.
pub(super) fn spawn_launcher(
    command: &mut Command,
    started: &Started,
) -> std::io::Result<std::process::Child> {
    spawn(command, true, started).map(|(child, _)| child)
}

fn spawn(
    command: &mut Command,
    launcher: bool,
    started: &Started,
) -> std::io::Result<(std::process::Child, Instant)> {
    if STOPPED.load(Ordering::SeqCst) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "launch cancelled",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn()?;
    let at = Instant::now();
    {
        let mut running = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
        *running = Some(Running {
            group: child.id(),
            launcher,
        });
        // A stop that came first: the script has not started anything
        // yet, so it goes too.
        if STOPPED.load(Ordering::SeqCst) {
            end_group(child.id());
        }
    }
    if !launcher && let Some(firmware) = firmware() {
        firmware.game_started(child.id());
    }
    let _ = started.send(at);
    Ok((child, at))
}

/// Copies a game's stderr to ours until it closes, keeping the last
/// [`STDERR_TAIL`] bytes.
pub(super) fn stderr_tail(mut pipe: impl std::io::Read) -> String {
    use std::io::Write;
    let mut kept: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let _ = std::io::stderr().write_all(&buf[..n]);
                kept.extend_from_slice(&buf[..n]);
                if kept.len() > 2 * STDERR_TAIL {
                    kept.drain(..kept.len() - STDERR_TAIL);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&kept);
    crate::report::tail(&text, STDERR_TAIL).to_string()
}

/// Routes a game's own SDL2 into the firmware's; see handheld/sdl-dynapi.c.
/// Deployed next to our binary.
pub(super) const SDL_SHIM: &str = "libzitch-sdl.so";
/// Next to the executable: gl4es as the libGL a Linux build asks for.
pub(super) const GL4ES_DIR: &str = "gl4es";

/// What native and LÖVE games need in their environment here: the
/// SDL shim, gl4es, whatever the firmware adds, and a locale, which the
/// firmwares leave unset and games read without checking.
pub fn game_env() -> Vec<(String, OsString)> {
    let Some(firmware) = firmware() else {
        return Vec::new();
    };
    let mut env = Vec::new();
    let shim = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(SDL_SHIM)))
        .filter(|path| path.is_file());
    match shim {
        Some(shim) => env.push(("SDL_DYNAMIC_API".to_string(), shim.into_os_string())),
        None => log::warn!("{SDL_SHIM} is missing; Linux builds will not find the screen"),
    }
    let gl4es = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(GL4ES_DIR)))
        .filter(|dir| dir.join("libGL.so.1").is_file());
    let inherited = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&inherited)
        .filter(|dir| firmware.keeps_library_dir(dir))
        .collect();
    match gl4es {
        Some(dir) => dirs.insert(0, dir),
        None => log::warn!("{GL4ES_DIR}/libGL.so.1 is missing; desktop GL builds will not start"),
    }
    if let Ok(path) = std::env::join_paths(&dirs) {
        env.push(("LD_LIBRARY_PATH".to_string(), path));
    }
    firmware.game_env(&mut env);
    if std::env::var_os("LANG").is_none() {
        env.push(("LANG".to_string(), "en_US.UTF-8".into()));
    }
    env
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn direct_launch_reports_start_and_immediate_exit() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut run = Run::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir("/").env("ITCHIO_APP", "1").args([
            "-c",
            r#"echo "$PWD:$ITCHIO_APP:$1" >&2; exit 7"#,
            "game",
            "test",
        ]);
        assert!(run_direct(&mut cmd, &tx, &mut run).is_err());
        assert!(rx.try_recv().is_ok());
        assert_eq!(run.exit_code, Some(7));
        assert_eq!(run.stderr_tail.trim(), "/:1:test");
        game_ended();
        let mut missing = Command::new("/nonexistent/zitch-test");
        assert!(run_direct(&mut missing, &tx, &mut run).is_err());
        drop(tx);
        assert!(matches!(rx.recv(), Err(std::sync::mpsc::RecvError)));
    }

    #[test]
    fn stop_spares_the_launcher() {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sh -c 'sleep 30 & wait $!; echo inner'; echo tidy"])
            .stdout(std::process::Stdio::piped())
            .process_group(0);
        let child = command.spawn().unwrap();
        let group = child.id();
        // Both shells need to finish cleanup after the emulator exits.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) && members(group, false).len() < 2 {
            std::thread::sleep(Duration::from_millis(20));
        }
        end_group_but_leader(group);
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "inner\ntidy"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn stop_kills_what_ignores_term() {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "trap '' TERM; echo ready; sleep 30"])
            .stdout(std::process::Stdio::piped())
            .process_group(0);
        let mut child = command.spawn().unwrap();
        let mut ready = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().unwrap()),
            &mut ready,
        )
        .unwrap();
        let started = std::time::Instant::now();
        end_group(child.id());
        while started.elapsed() < TERM_GRACE + std::time::Duration::from_secs(3)
            && child.try_wait().unwrap().is_none()
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(child.try_wait().unwrap().is_some(), "still running");
        assert!(is_alive(std::process::id()));
    }

    #[test]
    fn own_process_group_reads() {
        assert!(process_group(std::process::id()).is_some());
    }
}
