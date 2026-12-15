//! An SDL2 window with GLES2 drawing, for machines without a window system.
//! Handheld firmware (muOS and the like) has no X11 or Wayland; its own SDL2
//! build knows how to reach the framebuffer and the Mali driver, so this
//! host links against that SDL2 and lets it open the screen. Controllers
//! come through SDL too, mapped by the firmware's game controller database.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use sdl2::controller::{Axis, Button, GameController};
use sdl2::event::{Event, WindowEvent};
use sdl2::keyboard::{Keycode, Mod};
use sdl2::mouse::MouseButton;

use crate::actions::Action;
use crate::app::{App, Options, Shot};
use crate::backend::{Backend, Waker};
use crate::gamepad::{Gamepad, PadButton, Stick, Triggers, button_action};
use crate::images::CoverLoader;

pub struct Window {
    pub size: (f32, f32),
    pub fullscreen: bool,
    /// Log how often the loop woke and drew, and what asked for it.
    pub frame_stats: bool,
}

/// How often the frame stats are logged.
const STATS_EVERY: Duration = Duration::from_secs(5);

/// What the loop did since the last report, for finding what keeps it
/// awake on a battery.
struct FrameStats {
    since: Instant,
    /// Passes through the interface, drawn or not.
    passes: u32,
    /// Frames put on screen.
    drawn: u32,
    /// Looks at SDL's queue while waiting.
    polls: u32,
    /// Passes that had SDL input.
    input: u32,
    /// Who asked for each pass, by where the request was made.
    causes: std::collections::BTreeMap<String, u32>,
    /// Time in the interface, tessellating, painting and flipping.
    ui: Duration,
    tessellate: Duration,
    paint: Duration,
    swap: Duration,
    /// Waiting for the GPU to finish what a frame painted.
    gpu: Duration,
    /// Meshes and vertices painted.
    meshes: usize,
    vertices: usize,
    /// The longest drawn frame, start to flip.
    longest: Duration,
    /// Draws of the second screen.
    second: u32,
}

impl FrameStats {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            passes: 0,
            drawn: 0,
            polls: 0,
            input: 0,
            causes: Default::default(),
            ui: Duration::ZERO,
            tessellate: Duration::ZERO,
            paint: Duration::ZERO,
            swap: Duration::ZERO,
            gpu: Duration::ZERO,
            meshes: 0,
            vertices: 0,
            longest: Duration::ZERO,
            second: 0,
        }
    }

    fn report(&mut self) {
        if self.since.elapsed() < STATS_EVERY {
            return;
        }
        let secs = self.since.elapsed().as_secs_f32();
        let causes: Vec<String> = self
            .causes
            .iter()
            .map(|(cause, count)| format!("{cause} x{count}"))
            .collect();
        let per = |total: Duration, count: u32| total.as_secs_f32() * 1000.0 / count.max(1) as f32;
        log::info!(
            "frames: {:.1}/s drawn, {:.1}/s passes, {:.1}/s polls, {} with input; ms each: ui {:.1}, tessellate {:.1}, paint {:.1}, gpu {:.1}, swap {:.1}, longest {:.1}; {} meshes, {} vertices a frame; second screen drawn {}; asked by: {}",
            self.drawn as f32 / secs,
            self.passes as f32 / secs,
            self.polls as f32 / secs,
            self.input,
            per(self.ui, self.passes),
            per(self.tessellate, self.drawn),
            per(self.paint, self.drawn),
            per(self.gpu, self.drawn),
            per(self.swap, self.drawn),
            self.longest.as_secs_f32() * 1000.0,
            self.meshes / self.drawn.max(1) as usize,
            self.vertices / self.drawn.max(1) as usize,
            self.second,
            if causes.is_empty() {
                "nothing".to_string()
            } else {
                causes.join(", ")
            },
        );
        *self = Self::new();
    }
}

/// SDL treats a trigger as an axis; past this it counts as pressed.
const TRIGGER_PRESSED: i16 = 16_000;
/// egui asks for a repaint "never" as a very long delay; keep the
/// arithmetic on it finite.
const LONGEST_WAIT: Duration = Duration::from_secs(3600);
/// How often the idle loop pumps SDL for input. SDL's own timed wait can
/// only block on drivers with a window system; on the framebuffer drivers
/// this host exists for it falls back to polling every millisecond, which
/// cost 5% of a core doing nothing. A frame's worth of latency on input
/// is not felt in a menu, and brings idle down to 0.6%.
const POLL: Duration = Duration::from_millis(16);
/// While a game has the screen its input is thrown away, so the pump only
/// has to keep SDL's queue from filling. The backend's wake ends the wait
/// when the game exits.
const HIDDEN_POLL: Duration = Duration::from_secs(1);
/// How long the quit combo is held before the game is ended, and how
/// often the pads are read while it is.
const QUIT_HOLD: Duration = Duration::from_millis(500);
const QUIT_POLL: Duration = Duration::from_millis(100);

/// Dark enough not to flash, and unlike any tile the interface draws.
const SCRUB_COLOR: [f32; 4] = [0.02, 0.0, 0.03, 1.0];

/// Wakes the frame loop from another thread, between input polls.
#[derive(Default)]
struct Wake {
    flag: Mutex<bool>,
    ready: Condvar,
}

impl Wake {
    fn signal(&self) {
        *self.flag.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.ready.notify_one();
    }

    /// Sleeps until signalled or `timeout` passes. Whether it was signalled,
    /// now or since the last call.
    fn wait(&self, timeout: Duration) -> bool {
        let mut flag = self.flag.lock().unwrap_or_else(|p| p.into_inner());
        if !*flag {
            flag = self
                .ready
                .wait_timeout(flag, timeout)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        std::mem::take(&mut *flag)
    }
}

/// A handheld's second screen: its own window, drawn only when its
/// interface asks.
struct Second {
    window: sdl2::video::Window,
    /// Frames still owed whatever the interface asks.
    owed: u8,
    /// When its interface next wants drawing.
    due: Option<Instant>,
}

impl Second {
    /// SDL remakes a window's surface at its first swap and loses that
    /// frame, so a fresh screen is drawn more than once.
    const FRESH: u8 = 3;

    fn id() -> egui::ViewportId {
        egui::ViewportId::from_hash_of("second screen")
    }

    /// Opens it on a display.
    fn open(video: &sdl2::VideoSubsystem, display: i32) -> Option<Self> {
        let bounds = video
            .display_bounds(display)
            .inspect_err(|e| log::warn!("second screen: {e}"))
            .ok()?;
        let mut builder = video.window("zitch", bounds.width(), bounds.height());
        builder
            .opengl()
            .position(bounds.x(), bounds.y())
            .fullscreen_desktop();
        let window = builder
            .build()
            .inspect_err(|e| log::warn!("second screen: {e}"))
            .ok()?;
        log::info!("second screen: {}x{}", bounds.width(), bounds.height());
        Some(Self {
            window,
            owed: Self::FRESH,
            due: None,
        })
    }

    fn wants_drawing(&self) -> bool {
        self.owed > 0 || self.due.is_some_and(|due| due <= Instant::now())
    }
}

/// Runs the interface until the window closes.
pub fn run(
    backend: Backend,
    covers: CoverLoader,
    waker: Waker,
    mut options: Options,
    shot: Option<Shot>,
    window: Window,
) -> Result<()> {
    // Touches arrive as touches, placed by `Input`, not as SDL's mouse.
    sdl2::hint::set("SDL_TOUCH_MOUSE_EVENTS", "0");
    let sdl = sdl2::init().map_err(|e| anyhow!("initialising SDL: {e}"))?;
    let video = sdl.video().map_err(|e| anyhow!("SDL video: {e}"))?;
    let controllers = sdl
        .game_controller()
        .map_err(|e| anyhow!("SDL controllers: {e}"))?;
    log::info!("SDL video driver: {}", video.current_video_driver());
    {
        let attr = video.gl_attr();
        attr.set_context_profile(sdl2::video::GLProfile::GLES);
        attr.set_context_version(2, 0);
        attr.set_double_buffer(true);
        attr.set_depth_size(0);
    }
    // A handheld with two screens has the interface on the second display,
    // the one with the touchscreen, and the logo on the first.
    let touch_display = (window.fullscreen
        && video.num_video_displays().unwrap_or(0) >= 2
        && crate::handheld::firmware().is_some_and(|f| f.second_screen()))
    .then(|| video.display_bounds(1).ok())
    .flatten();
    let mut builder = video.window("zitch", window.size.0 as u32, window.size.1 as u32);
    builder.opengl();
    match touch_display {
        Some(bounds) => builder.position(bounds.x(), bounds.y()),
        None => builder.position_centered(),
    };
    if window.fullscreen {
        builder.fullscreen_desktop();
    }
    let sdl_window = builder.build().context("opening the window")?;
    let gl_context = sdl_window
        .gl_create_context()
        .map_err(|e| anyhow!("creating a GLES2 context: {e}"))?;
    sdl_window
        .gl_make_current(&gl_context)
        .map_err(|e| anyhow!("making the GL context current: {e}"))?;
    if let Err(error) = video.gl_set_swap_interval(1) {
        log::warn!("no vsync: {error}");
    }
    let gl = unsafe {
        egui_glow::glow::Context::from_loader_function(|name| {
            video.gl_get_proc_address(name) as *const _
        })
    };
    let (renderer, version) = {
        use egui_glow::glow::{self, HasContext as _};
        unsafe {
            (
                gl.get_parameter_string(glow::RENDERER),
                gl.get_parameter_string(glow::VERSION),
            )
        }
    };
    if window.frame_stats {
        log::info!("gl: {renderer} | {version}");
    }
    let mut painter = egui_glow::Painter::new(Arc::new(gl), "", None, false)
        .map_err(|e| anyhow!("setting up the egui painter: {e}"))?;
    video.text_input().start();

    let ctx = egui::Context::default();
    let mut second = touch_display.and_then(|_| Second::open(&video, 0));
    // The second screen is a window of its own, not one inside the first.
    ctx.set_embed_viewports(second.is_none());
    // Background frames owed to the first screen while the second has
    // the intro, enough to fill a fresh window's buffers.
    let mut dark_owed = Second::FRESH;
    if crate::handheld::firmware().is_some_and(|f| !f.smooth_edges()) {
        log::info!("edge smoothing is off on this firmware");
        ctx.tessellation_options_mut(|o| o.feathering = false);
    } else if slow_small_triangles(&renderer, &version) {
        log::info!("{renderer} on {version} is slow with small triangles; edge smoothing is off");
        ctx.tessellation_options_mut(|o| o.feathering = false);
    }
    // The backend and the cover loader wake the frame loop through `wake`;
    // a delayed request is served by the loop's own timeout.
    let wake = Arc::new(Wake::default());
    let waker_wake = Arc::clone(&wake);
    ctx.set_request_repaint_callback(move |info| {
        if info.delay.is_zero() {
            waker_wake.signal();
        }
    });
    waker.attach(&ctx);

    let (gamepad, pad_tx) = Gamepad::external();
    options.gamepad = Some(gamepad);
    // One screen, one program: a game takes it whole.
    options.handoff = true;
    let mut app = App::new(backend, covers, &ctx, options, shot);
    if second.is_some() {
        app.has_second_screen();
    }

    let mut pads = Pads::new();
    let mut event_pump = sdl
        .event_pump()
        .map_err(|e| anyhow!("SDL event pump: {e}"))?;
    let mut input = Input::default();
    let started = Instant::now();
    let mut wait = Duration::ZERO;
    let mut shots: Vec<egui::UserData> = Vec::new();
    // Set while a game has the screen: the interface keeps running but
    // draws nothing and lets the controller through to the game. Minimize
    // is the closest thing egui has for a window that owns the screen.
    let mut hidden = false;
    // Set when the window comes back from behind a game. The game drew to
    // the same screen memory, and Mali's transaction elimination skips
    // tiles it thinks are unchanged since its last frame there, so the
    // first frame back only lands where the interface itself changed.
    // Two frames of a colour nothing else uses, one per buffer, make every
    // tile different from what the GPU remembers.
    let mut scrub = false;
    let mut stats = window.frame_stats.then(FrameStats::new);
    // The finger that woke blank screens, until it lifts.
    let mut waking_finger = false;
    // Idle screens already show black.
    let mut blank = false;
    // Where the firmware has no way out of a game that leaves zitch up:
    // when the hotkey and Start went down together behind a game, and
    // whether that hold has ended the game already.
    let mut quit_held: Option<Instant> = None;
    let mut quit_sent = false;

    'frames: loop {
        let deadline = [
            pads.stick.deadline(),
            pads.dpad.deadline(),
            pads.triggers.deadline(),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(deadline) = deadline {
            wait = wait.min(deadline.saturating_duration_since(Instant::now()));
        }
        if quit_held.is_some() {
            wait = wait.min(QUIT_POLL);
        }
        let due = Instant::now() + wait.min(LONGEST_WAIT);
        let mut poll_events = || {
            event_pump
                .poll_iter()
                .filter_map(|event| pads.frame_event(event, hidden))
                .collect::<Vec<_>>()
        };
        let mut events = poll_events();
        while events.is_empty() {
            let now = Instant::now();
            let poll = if hidden { HIDDEN_POLL } else { POLL };
            if now >= due || wake.wait(poll.min(due - now)) {
                break;
            }
            events = poll_events();
            if let Some(stats) = &mut stats {
                stats.polls += 1;
                stats.report();
            }
        }
        if let Some(stats) = &mut stats {
            stats.passes += 1;
            stats.input += u32::from(!events.is_empty());
        }
        let (w, _) = sdl_window.size();
        let (pw, ph) = sdl_window.drawable_size();
        let native_ppp = if w > 0 { pw as f32 / w as f32 } else { 1.0 };
        let ppp = ctx.pixels_per_point();
        // SDL reports the pointer in window units; egui wants points.
        let to_points = native_ppp / ppp;
        for event in events {
            let event = match event {
                FrameEvent::Axis(action) => {
                    if app.screens_off() {
                        app.wake_screens();
                    } else {
                        let _ = pad_tx.send(action);
                    }
                    continue;
                }
                FrameEvent::Sdl(event) => event,
            };
            match event {
                Event::Quit { .. } => break 'frames,
                Event::ControllerDeviceAdded { which, .. } => {
                    if pads.open(&controllers, which) {
                        let _ = pad_tx.connected();
                    }
                }
                Event::ControllerDeviceRemoved { which, .. } => pads.close(which),
                _ if hidden => {}
                // The press that wakes blank screens does nothing else.
                Event::ControllerButtonDown { button, .. } if app.screens_off() => {
                    app.wake_screens();
                    let _ = pads.press(button);
                }
                Event::KeyDown { .. } if app.screens_off() => app.wake_screens(),
                Event::FingerDown { .. } if app.screens_off() => {
                    app.wake_screens();
                    waking_finger = true;
                }
                Event::FingerMotion { .. } if waking_finger => {}
                Event::FingerUp { .. } if waking_finger => waking_finger = false,
                Event::ControllerButtonDown { button, .. } => {
                    if let Some(action) = pads.press(button) {
                        let _ = pad_tx.send(action);
                    }
                }
                Event::ControllerButtonUp { button, .. } => pads.release(button),
                other => input.translate(other, to_points, egui::vec2(pw as f32, ph as f32) / ppp),
            }
        }
        if hidden && pads.quit_combo_held() && crate::handheld::ends_on_quit_combo() {
            let since = *quit_held.get_or_insert_with(Instant::now);
            if since.elapsed() >= QUIT_HOLD && !std::mem::replace(&mut quit_sent, true) {
                log::info!("quit combo held; ending the game");
                app.quit_handed_off();
            }
        } else {
            quit_held = None;
            quit_sent = false;
        }
        for direction in pads.repeat() {
            if !hidden {
                let _ = pad_tx.send(Action::MoveFocus(direction));
            }
        }

        let screen =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(pw as f32, ph as f32) / ppp);
        let viewport = egui::ViewportInfo {
            native_pixels_per_point: Some(native_ppp),
            inner_rect: Some(screen),
            outer_rect: Some(screen),
            focused: Some(true),
            fullscreen: Some(window.fullscreen),
            ..Default::default()
        };
        let raw = egui::RawInput {
            viewport_id: egui::ViewportId::ROOT,
            viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
            screen_rect: Some(screen),
            max_texture_side: Some(painter.max_texture_side()),
            time: Some(started.elapsed().as_secs_f64()),
            events: std::mem::take(&mut input.events),
            focused: true,
            ..Default::default()
        };
        let frame_started = Instant::now();
        let output = ctx.run_ui(raw, |ui| {
            app.update_logic(ui.ctx());
            app.update_ui(ui);
            if second.is_some() {
                // Keeps the second screen's state alive between its draws.
                ui.ctx().show_viewport_deferred(
                    Second::id(),
                    egui::ViewportBuilder::default(),
                    |_, _| {},
                );
            }
        });
        if let Some(stats) = &mut stats {
            stats.ui += frame_started.elapsed();
            for cause in ctx.repaint_causes() {
                let file = cause.file.rsplit('/').next().unwrap_or(cause.file);
                *stats
                    .causes
                    .entry(format!("{file}:{}", cause.line))
                    .or_default() += 1;
            }
            stats.report();
        }
        let egui::FullOutput {
            platform_output,
            mut textures_delta,
            shapes,
            pixels_per_point,
            viewport_output,
        } = output;
        wait = Duration::MAX;
        let mut close = false;
        if let Some(root) = viewport_output.get(&egui::ViewportId::ROOT) {
            wait = root.repaint_delay;
            for command in &root.commands {
                match command {
                    egui::ViewportCommand::Close => close = true,
                    egui::ViewportCommand::Screenshot(data) => shots.push(data.clone()),
                    egui::ViewportCommand::Minimized(minimized) => {
                        if hidden && !*minimized {
                            scrub = true;
                            wait = Duration::ZERO;
                            // Input queued up to now was for the game, such
                            // as the press that quit it; the queue is only
                            // read once a second while hidden.
                            let stale = event_pump.poll_iter().count();
                            if stale > 0 {
                                log::debug!("dropped {stale} events queued while hidden");
                            }
                        }
                        hidden = *minimized;
                    }
                    // Focus and the rest mean nothing on a single-window
                    // screen.
                    _ => {}
                }
            }
        }
        if let Some(second) = &mut second
            && let Some(out) = viewport_output.get(&Second::id())
            && let Some(due) = Instant::now().checked_add(out.repaint_delay)
        {
            second.due = Some(second.due.map_or(due, |at| at.min(due)));
            wait = wait.min(out.repaint_delay);
        }
        for command in platform_output.commands {
            if let egui::OutputCommand::OpenUrl(url) = command
                && let Err(error) = open::that_detached(&url.url)
            {
                log::warn!("opening {}: {error}", url.url);
            }
        }
        // Keep processing input and backend events while the game owns the
        // panels. Hold the display across both swaps when drawing a frame.
        let frame = crate::handheld::try_frame();
        if frame.is_none() && close {
            break;
        }
        if (hidden && !close) || frame.is_none() {
            keep_textures(&mut painter, &textures_delta);
            continue;
        }
        if app.screens_off() && !close {
            keep_textures(&mut painter, &textures_delta);
            if !std::mem::replace(&mut blank, true) {
                painter.clear([pw, ph], [0.0, 0.0, 0.0, 1.0]);
                sdl_window.gl_swap_window();
                if let Some(second) = &second
                    && second.window.gl_make_current(&gl_context).is_ok()
                {
                    let (w, h) = second.window.drawable_size();
                    painter.clear([w, h], [0.0, 0.0, 0.0, 1.0]);
                    second.window.gl_swap_window();
                }
                if let Err(error) = sdl_window.gl_make_current(&gl_context) {
                    log::warn!("back to the first screen: {error}");
                }
            }
            continue;
        }
        if std::mem::take(&mut blank)
            && let Some(second) = &mut second
        {
            second.owed = Second::FRESH;
        }
        'first: {
            if app.first_screen_dark() {
                keep_textures(&mut painter, &textures_delta);
                if dark_owed > 0 {
                    dark_owed -= 1;
                    painter.clear([pw, ph], crate::ui::BG.to_normalized_gamma_f32());
                    sdl_window.gl_swap_window();
                }
                break 'first;
            }
            dark_owed = 0;
            let tessellate_started = Instant::now();
            let primitives = ctx.tessellate(shapes, pixels_per_point);
            if let Some(stats) = &mut stats {
                stats.tessellate += tessellate_started.elapsed();
            }
            if std::mem::take(&mut scrub) {
                if let Some(second) = &mut second {
                    second.owed = Second::FRESH;
                }
                for _ in 0..2 {
                    painter.clear([pw, ph], SCRUB_COLOR);
                    sdl_window.gl_swap_window();
                }
            }
            let paint_started = Instant::now();
            painter.clear([pw, ph], [0.0, 0.0, 0.0, 1.0]);
            painter.paint_and_update_textures(
                [pw, ph],
                pixels_per_point,
                &primitives,
                &mut textures_delta,
            );
            if let Some(stats) = &mut stats {
                stats.paint += paint_started.elapsed();
                let gpu_started = Instant::now();
                unsafe {
                    egui_glow::glow::HasContext::finish(&**painter.gl());
                }
                stats.gpu += gpu_started.elapsed();
                stats.meshes += primitives.len();
                stats.vertices += primitives
                    .iter()
                    .map(|p| match &p.primitive {
                        egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                        egui::epaint::Primitive::Callback(_) => 0,
                    })
                    .sum::<usize>();
            }
            for data in shots.drain(..) {
                let image = painter.read_screen_rgba([pw, ph]);
                input.events.push(egui::Event::Screenshot {
                    viewport_id: egui::ViewportId::ROOT,
                    user_data: data,
                    image: Arc::new(image),
                });
                wait = Duration::ZERO;
            }
            let swap_started = Instant::now();
            sdl_window.gl_swap_window();
            if let Some(stats) = &mut stats {
                stats.drawn += 1;
                stats.swap += swap_started.elapsed();
                stats.longest = stats.longest.max(frame_started.elapsed());
            }
        }
        if let Some(second) = &mut second
            && app.second_screen_live()
        {
            second.owed = second.owed.max(1);
        }
        if let Some(second) = second.as_mut().filter(|s| s.wants_drawing()) {
            second.owed = second.owed.saturating_sub(1);
            let (w, h) = second.window.drawable_size();
            let screen = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32, h as f32) / native_ppp,
            );
            let info = |parent| egui::ViewportInfo {
                parent,
                native_pixels_per_point: Some(native_ppp),
                inner_rect: Some(screen),
                outer_rect: Some(screen),
                focused: Some(false),
                fullscreen: Some(true),
                ..Default::default()
            };
            let raw = egui::RawInput {
                viewport_id: Second::id(),
                viewports: [
                    (egui::ViewportId::ROOT, info(None)),
                    (Second::id(), info(Some(egui::ViewportId::ROOT))),
                ]
                .into_iter()
                .collect(),
                screen_rect: Some(screen),
                max_texture_side: Some(painter.max_texture_side()),
                time: Some(started.elapsed().as_secs_f64()),
                focused: false,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| app.update_second(ui));
            second.due = output
                .viewport_output
                .get(&Second::id())
                .and_then(|out| Instant::now().checked_add(out.repaint_delay));
            let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
            if let Err(error) = second.window.gl_make_current(&gl_context) {
                log::warn!("second screen: {error}");
            } else {
                painter.clear([w, h], [0.0, 0.0, 0.0, 1.0]);
                painter.paint_and_update_textures(
                    [w, h],
                    output.pixels_per_point,
                    &primitives,
                    &mut output.textures_delta,
                );
                second.window.gl_swap_window();
                if let Some(stats) = &mut stats {
                    stats.second += 1;
                }
            }
            if let Err(error) = sdl_window.gl_make_current(&gl_context) {
                log::warn!("back to the first screen: {error}");
            }
            if second.owed > 0 {
                wait = Duration::ZERO;
            } else if let Some(due) = second.due {
                wait = wait.min(due.saturating_duration_since(Instant::now()));
            }
        }
        if close {
            break;
        }
    }
    app.on_close();
    painter.destroy();
    Ok(())
}

/// Nothing is drawn, but egui's textures move on (the font atlas grows,
/// covers arrive) and the painter has to follow or the next visible frame
/// draws with stale ones.
fn keep_textures(painter: &mut egui_glow::Painter, delta: &egui::TexturesDelta) {
    for (id, deltas) in &delta.set {
        for delta in deltas {
            painter.set_texture(*id, delta);
        }
    }
    for id in &delta.free {
        painter.free_texture(*id);
    }
}

/// Mesa 25.0 and 25.1 sort triangles into bins too big for a Mali with
/// two tiler levels (G31, G52 r1), and each small triangle costs a bin's
/// worth of tiles. Smoothed edges are most of our small triangles.
fn slow_small_triangles(renderer: &str, version: &str) -> bool {
    let two_levels = ["Mali-G31", "Mali-G52 r1"]
        .iter()
        .any(|gpu| renderer.contains(gpu));
    let mesa = version.split_once("Mesa ").map_or("", |(_, mesa)| mesa);
    renderer.contains("Panfrost")
        && two_levels
        && (mesa.starts_with("25.0.") || mesa.starts_with("25.1."))
}

/// Keyboard, mouse and touch state between frames, as egui events.
#[derive(Default)]
struct Input {
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
    pointer: egui::Pos2,
    /// The finger that is also the pointer.
    finger: Option<i64>,
}

impl Input {
    /// A touch, and the pointer events egui's own hosts add for the first
    /// finger down.
    fn touch(
        &mut self,
        device: i64,
        finger: i64,
        phase: egui::TouchPhase,
        pos: egui::Pos2,
        force: f32,
    ) {
        self.events.push(egui::Event::Touch {
            device_id: egui::TouchDeviceId(device as u64),
            id: egui::TouchId(finger as u64),
            phase,
            pos,
            force: Some(force),
        });
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        match phase {
            egui::TouchPhase::Start if self.finger.is_none() => {
                self.finger = Some(finger);
                self.pointer = pos;
                self.events.push(egui::Event::PointerMoved(pos));
                self.events.push(button(true));
            }
            egui::TouchPhase::Move if self.finger == Some(finger) => {
                self.pointer = pos;
                self.events.push(egui::Event::PointerMoved(pos));
            }
            egui::TouchPhase::End | egui::TouchPhase::Cancel if self.finger == Some(finger) => {
                self.finger = None;
                self.events.push(button(false));
                self.events.push(egui::Event::PointerGone);
            }
            _ => {}
        }
    }

    /// `screen` is the window's size in points.
    fn translate(&mut self, event: Event, to_points: f32, screen: egui::Vec2) {
        match event {
            Event::FingerDown {
                touch_id,
                finger_id,
                x,
                y,
                pressure,
                ..
            } => self.touch(
                touch_id,
                finger_id,
                egui::TouchPhase::Start,
                egui::pos2(x * screen.x, y * screen.y),
                pressure,
            ),
            Event::FingerMotion {
                touch_id,
                finger_id,
                x,
                y,
                pressure,
                ..
            } => self.touch(
                touch_id,
                finger_id,
                egui::TouchPhase::Move,
                egui::pos2(x * screen.x, y * screen.y),
                pressure,
            ),
            Event::FingerUp {
                touch_id,
                finger_id,
                x,
                y,
                pressure,
                ..
            } => self.touch(
                touch_id,
                finger_id,
                egui::TouchPhase::End,
                egui::pos2(x * screen.x, y * screen.y),
                pressure,
            ),
            Event::KeyDown {
                keycode: Some(keycode),
                keymod,
                repeat,
                ..
            } => {
                self.modifiers = modifiers(keymod);
                if let Some(key) = key(keycode) {
                    self.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat,
                        modifiers: self.modifiers,
                    });
                }
            }
            Event::KeyUp {
                keycode: Some(keycode),
                keymod,
                ..
            } => {
                self.modifiers = modifiers(keymod);
                if let Some(key) = key(keycode) {
                    self.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: false,
                        repeat: false,
                        modifiers: self.modifiers,
                    });
                }
            }
            Event::TextInput { text, .. } => {
                if !text.is_empty() {
                    self.events.push(egui::Event::Text(text));
                }
            }
            Event::MouseMotion { x, y, .. } => {
                self.pointer = egui::pos2(x as f32, y as f32) * to_points;
                self.events.push(egui::Event::PointerMoved(self.pointer));
            }
            Event::MouseButtonDown {
                mouse_btn, x, y, ..
            }
            | Event::MouseButtonUp {
                mouse_btn, x, y, ..
            } => {
                let pressed = matches!(event, Event::MouseButtonDown { .. });
                let button = match mouse_btn {
                    MouseButton::Left => egui::PointerButton::Primary,
                    MouseButton::Right => egui::PointerButton::Secondary,
                    MouseButton::Middle => egui::PointerButton::Middle,
                    MouseButton::X1 => egui::PointerButton::Extra1,
                    MouseButton::X2 => egui::PointerButton::Extra2,
                    MouseButton::Unknown => return,
                };
                self.pointer = egui::pos2(x as f32, y as f32) * to_points;
                self.events.push(egui::Event::PointerButton {
                    pos: self.pointer,
                    button,
                    pressed,
                    modifiers: self.modifiers,
                });
            }
            Event::MouseWheel {
                precise_x,
                precise_y,
                ..
            } => self.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(precise_x, precise_y),
                phase: egui::TouchPhase::Move,
                modifiers: self.modifiers,
            }),
            Event::Window {
                win_event: WindowEvent::Leave,
                ..
            } => self.events.push(egui::Event::PointerGone),
            _ => {}
        }
    }
}

fn modifiers(keymod: Mod) -> egui::Modifiers {
    let ctrl = keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
    egui::Modifiers {
        alt: keymod.intersects(Mod::LALTMOD | Mod::RALTMOD),
        ctrl,
        shift: keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD),
        mac_cmd: false,
        command: ctrl,
    }
}

fn key(keycode: Keycode) -> Option<egui::Key> {
    use egui::Key;
    Some(match keycode {
        Keycode::Up => Key::ArrowUp,
        Keycode::Down => Key::ArrowDown,
        Keycode::Left => Key::ArrowLeft,
        Keycode::Right => Key::ArrowRight,
        Keycode::Return | Keycode::KpEnter => Key::Enter,
        Keycode::Escape => Key::Escape,
        Keycode::Tab => Key::Tab,
        Keycode::Backspace => Key::Backspace,
        Keycode::Delete => Key::Delete,
        Keycode::Space => Key::Space,
        Keycode::Home => Key::Home,
        Keycode::End => Key::End,
        Keycode::PageUp => Key::PageUp,
        Keycode::PageDown => Key::PageDown,
        // Letters and digits share egui's names.
        other => Key::from_name(&other.name())?,
    })
}

enum FrameEvent {
    Sdl(Event),
    Axis(Action),
}

/// Open controllers and their held state. Buttons that mean a direction
/// repeat while held, the same as a stick.
struct Pads {
    open: Vec<GameController>,
    stick: Stick,
    dpad: Stick,
    stick_pos: (f32, f32),
    dpad_pos: (f32, f32),
    left_trigger: bool,
    right_trigger: bool,
    triggers: Triggers,
}

impl Pads {
    /// SDL announces the controllers already attached with device-added
    /// events at startup, so they are all opened from the event loop.
    fn new() -> Self {
        Self {
            open: Vec::new(),
            stick: Stick::default(),
            dpad: Stick::default(),
            stick_pos: (0.0, 0.0),
            dpad_pos: (0.0, 0.0),
            left_trigger: false,
            right_trigger: false,
            triggers: Triggers::default(),
        }
    }

    /// Opens a newly seen controller; true when it is one and is new.
    fn open(&mut self, controllers: &sdl2::GameControllerSubsystem, index: u32) -> bool {
        if !controllers.is_game_controller(index) {
            log::info!("joystick {index} has no controller mapping");
            return false;
        }
        match controllers.open(index) {
            Ok(pad)
                if self
                    .open
                    .iter()
                    .any(|p| p.instance_id() == pad.instance_id()) =>
            {
                false
            }
            Ok(pad) => {
                log::info!("gamepad: {}", pad.name());
                self.open.push(pad);
                true
            }
            Err(error) => {
                log::warn!("opening controller {index}: {error}");
                false
            }
        }
    }

    fn close(&mut self, id: u32) {
        self.open.retain(|pad| pad.instance_id() != id);
        log::info!("gamepad disconnected");
    }

    /// Whether a pad has the firmware's hotkey button and Start down.
    fn quit_combo_held(&self) -> bool {
        self.open
            .iter()
            .any(|pad| pad.button(Button::Guide) && pad.button(Button::Start))
    }

    fn press(&mut self, button: Button) -> Option<Action> {
        let pad = match button {
            Button::DPadUp => return self.dpad_set(0.0, 1.0),
            Button::DPadDown => return self.dpad_set(0.0, -1.0),
            Button::DPadLeft => return self.dpad_set(-1.0, 0.0),
            Button::DPadRight => return self.dpad_set(1.0, 0.0),
            Button::A => PadButton::South,
            Button::B => PadButton::East,
            Button::Y => PadButton::North,
            Button::X => PadButton::West,
            Button::LeftShoulder => PadButton::LeftBumper,
            Button::RightShoulder => PadButton::RightBumper,
            Button::Guide => PadButton::Guide,
            Button::Start => PadButton::Start,
            _ => return None,
        };
        button_action(pad)
    }

    fn release(&mut self, button: Button) {
        if matches!(
            button,
            Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight
        ) {
            self.dpad_set(0.0, 0.0);
        }
    }

    fn dpad_set(&mut self, x: f32, y: f32) -> Option<Action> {
        self.dpad_pos = (x, y);
        self.dpad.update(x, y).map(Action::MoveFocus)
    }

    /// A resting stick can send dozens of events a second. Track releases
    /// and repeats even while waiting, but only wake for an actual move.
    /// Queue it in order with buttons and other input. SDL also reports
    /// the raw joystick motion, which we never use.
    fn frame_event(&mut self, event: Event, hidden: bool) -> Option<FrameEvent> {
        match event {
            Event::JoyAxisMotion { .. } => None,
            Event::ControllerAxisMotion { .. } if hidden => None,
            Event::ControllerAxisMotion { axis, value, .. } => {
                self.axis(axis, value).map(FrameEvent::Axis)
            }
            other => Some(FrameEvent::Sdl(other)),
        }
    }

    fn axis(&mut self, axis: Axis, value: i16) -> Option<Action> {
        let unit = value as f32 / i16::MAX as f32;
        match axis {
            Axis::LeftX => self.stick_pos.0 = unit,
            // SDL's y grows downward; the stick logic wants up positive.
            Axis::LeftY => self.stick_pos.1 = -unit,
            Axis::TriggerLeft | Axis::TriggerRight => {
                let held = if axis == Axis::TriggerLeft {
                    &mut self.left_trigger
                } else {
                    &mut self.right_trigger
                };
                let pressed = value > TRIGGER_PRESSED;
                if pressed == *held {
                    return None;
                }
                *held = pressed;
                return self
                    .triggers
                    .update(self.left_trigger, self.right_trigger)
                    .map(Action::MoveFocus);
            }
            _ => return None,
        }
        self.stick
            .update(self.stick_pos.0, self.stick_pos.1)
            .map(Action::MoveFocus)
    }

    /// Repeats due now for anything still held.
    fn repeat(&mut self) -> Vec<crate::actions::Direction> {
        let mut moves = Vec::new();
        if self.stick.deadline().is_some() {
            moves.extend(self.stick.update(self.stick_pos.0, self.stick_pos.1));
        }
        if self.dpad.deadline().is_some() {
            moves.extend(self.dpad.update(self.dpad_pos.0, self.dpad_pos.1));
        }
        if self.triggers.deadline().is_some() {
            moves.extend(self.triggers.update(self.left_trigger, self.right_trigger));
        }
        moves
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Axis, Event, FrameEvent, Pads, slow_small_triangles};
    use crate::actions::Direction;

    fn motion(axis: Axis, value: i16) -> Event {
        Event::ControllerAxisMotion {
            timestamp: 0,
            which: 0,
            axis,
            value,
        }
    }

    #[test]
    fn stick_noise_and_release_do_not_wake_the_frame_loop() {
        let mut pads = Pads::new();
        let raw = Event::JoyAxisMotion {
            timestamp: 0,
            which: 0,
            axis_idx: 0,
            value: 113,
        };
        assert!(pads.frame_event(raw, false).is_none());
        assert!(pads.frame_event(motion(Axis::LeftX, 113), false).is_none());
        assert!(matches!(
            pads.frame_event(motion(Axis::LeftX, i16::MAX), false),
            Some(FrameEvent::Axis(Action::MoveFocus(Direction::Right)))
        ));
        assert!(pads.stick.deadline().is_some());
        assert!(pads.frame_event(motion(Axis::LeftX, 0), false).is_none());
        assert!(pads.stick.deadline().is_none());
    }

    #[test]
    fn trigger_only_wakes_for_a_page_move_while_visible() {
        let mut pads = Pads::new();
        let press = || motion(Axis::TriggerRight, i16::MAX);
        assert!(pads.frame_event(press(), true).is_none());
        assert!(pads.triggers.deadline().is_none());
        assert!(matches!(
            pads.frame_event(press(), false),
            Some(FrameEvent::Axis(Action::MoveFocus(Direction::PageDown)))
        ));
        assert!(pads.frame_event(press(), false).is_none());
        assert!(
            pads.frame_event(motion(Axis::TriggerRight, 0), false)
                .is_none()
        );
        assert!(pads.triggers.deadline().is_none());
    }

    #[test]
    fn smoothing_goes_off_only_on_the_slow_mesa() {
        let g52 = "Mali-G52 r1 (Panfrost)";
        assert!(slow_small_triangles(g52, "OpenGL ES 3.1 Mesa 25.0.7"));
        assert!(slow_small_triangles(g52, "OpenGL ES 3.1 Mesa 25.1.3"));
        assert!(slow_small_triangles(
            "Mali-G31 (Panfrost)",
            "OpenGL ES 3.1 Mesa 25.0.7"
        ));
        assert!(!slow_small_triangles(g52, "OpenGL ES 3.1 Mesa 25.2.0"));
        assert!(!slow_small_triangles(g52, "OpenGL ES 3.1 Mesa 24.3.4"));
        assert!(!slow_small_triangles(
            "Mali-G610 (Panfrost)",
            "OpenGL ES 3.1 Mesa 25.0.7"
        ));
        assert!(!slow_small_triangles(
            "Mali-G31",
            "OpenGL ES 3.2 v1.r16p0-01rel0.2b9c7c5d0f2b3a5c7e8d9f0a1b2c3d4e"
        ));
    }
}
