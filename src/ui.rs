//! Drawing. Views read the app state and never mutate it.

use std::sync::Arc;
use std::time::Instant;

use egui::{Color32, CornerRadius, FontId, Rect, Sense, Stroke, TextureHandle, Ui, pos2, vec2};

use crate::actions::{Action, Direction, Page, Tab, wrap_step};
use crate::glyphs::{Glyph, Glyphs, InputMode};
use crate::images::{Animation, CoverLoader, Variant};
use crate::keyboard::{Key, Keyboard};
use crate::model::human_size;
use crate::model::{
    Cave, Game, GameClassification, GameUpdate, InstallState, LaunchFailure, Mark, Prompt,
    UploadExt, game_price, human_duration, human_duration_seconds,
};
use crate::page_info::PageInfo;
use crate::playable::{
    PlayableType, UploadDetail, platform_names, playable_here, scanned_platform_words,
};
use crate::qr::QrCode;
use crate::report::{self, Rating, Report, SavedReport};

// The itch app's palette (renderer/styles.ts): codGray, itemBackground,
// ivory, carnation, gossip, amber.
pub const BG: Color32 = Color32::from_gray(0x15);
const TILE_BG: Color32 = Color32::from_gray(0x1e);
const TILE_HOVER: Color32 = Color32::from_gray(0x2a);
const EMPTY_COVER_ICON: Color32 = Color32::from_gray(0x40);
pub const TEXT: Color32 = Color32::from_rgb(0xff, 0xff, 0xf0);
const ACCENT: Color32 = Color32::from_rgb(0xfa, 0x5c, 0x5c);
const DIM: Color32 = Color32::from_gray(0xba);
/// Text on a control that cannot be used right now.
const DISABLED: Color32 = Color32::from_gray(0x6e);
/// Text on a button that is not the main one.
const TEXT_SOFT: Color32 = Color32::from_rgb(0xe8, 0xe2, 0xdf);
const GREEN: Color32 = Color32::from_rgb(0xb9, 0xe8, 0xa1);
const AMBER: Color32 = Color32::from_rgb(0xff, 0xc2, 0x00);
const ORANGE: Color32 = Color32::from_rgb(0xff, 0x8c, 0x42);
/// The app's secondary button surface: translucent white over whatever
/// is behind, so one style works on the page and on a row.
const SURFACE: Color32 = Color32::from_rgba_premultiplied(0x0b, 0x0b, 0x0b, 0x0b);
const SURFACE_HOVER: Color32 = Color32::from_rgba_premultiplied(0x17, 0x17, 0x17, 0x17);
const BORDER: Color32 = Color32::from_rgba_premultiplied(0x1c, 0x1c, 0x1c, 0x1c);
const BORDER_HOVER: Color32 = Color32::from_rgba_premultiplied(0x33, 0x33, 0x33, 0x33);
const SHADOW: Color32 = Color32::from_rgb(0x1b, 0x19, 0x19);
/// Border of the filter bar's options.
const FILTER_BORDER: Color32 = Color32::from_rgb(0x84, 0x34, 0x42);

const LATO_REGULAR: &[u8] = include_bytes!("../assets/fonts/Lato-Regular.ttf");
const LATO_BOLD: &[u8] = include_bytes!("../assets/fonts/Lato-Bold.ttf");
const LATO_BLACK: &[u8] = include_bytes!("../assets/fonts/Lato-Black.ttf");
/// itch.io's empty cover icons, one per classification (make cover-icons).
const COVER_ICONS: &[u8] = include_bytes!("../assets/fonts/itch-covers.ttf");

/// Lato, the itch app's face, ahead of egui's bundled fonts, which stay
/// for the glyphs Lato lacks.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        ("lato", LATO_REGULAR),
        ("lato-bold", LATO_BOLD),
        ("lato-black", LATO_BLACK),
        ("covers", COVER_ICONS),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
    }
    let fallback = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (family, name) in [
        (egui::FontFamily::Proportional, "lato"),
        (egui::FontFamily::Name("bold".into()), "lato-bold"),
        (egui::FontFamily::Name("black".into()), "lato-black"),
    ] {
        let mut list = vec![name.to_string()];
        list.extend(fallback.iter().cloned());
        fonts.families.insert(family, list);
    }
    fonts.families.insert(
        egui::FontFamily::Name("covers".into()),
        vec!["covers".into()],
    );
    ctx.set_fonts(fonts);
}

fn bold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("bold".into()))
}

fn black(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("black".into()))
}

pub fn visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = TILE_BG;
    visuals.extreme_bg_color = Color32::from_black_alpha(0x66);
    visuals.selection.bg_fill = ACCENT.linear_multiply(0.4);
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    let widgets = &mut visuals.widgets;
    for w in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        w.bg_stroke = Stroke::new(1.0, BORDER);
        w.fg_stroke = Stroke::new(1.0, TEXT);
        w.corner_radius = CornerRadius::same(12);
    }
    widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_HOVER);
    widgets.active.bg_stroke = Stroke::new(1.0, BORDER_HOVER);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals
}

/// Outline of a rectangle with superellipse corners, the `corner-shape:
/// squircle` the itch app uses. `radii` are top-left, top-right,
/// bottom-right, bottom-left.
fn squircle(rect: Rect, radii: [f32; 4]) -> Vec<egui::Pos2> {
    const EXPONENT: f32 = 4.0;
    const STEPS: usize = 10;
    let max = rect.width().min(rect.height()) / 2.0;
    let corners = [
        (rect.left_top(), vec2(1.0, 1.0), std::f32::consts::PI),
        (
            rect.right_top(),
            vec2(-1.0, 1.0),
            std::f32::consts::FRAC_PI_2 * 3.0,
        ),
        (rect.right_bottom(), vec2(-1.0, -1.0), 0.0),
        (
            rect.left_bottom(),
            vec2(1.0, -1.0),
            std::f32::consts::FRAC_PI_2,
        ),
    ];
    let mut points = Vec::with_capacity(4 * (STEPS + 1));
    for ((corner, inward, start), radius) in corners.into_iter().zip(radii) {
        let radius = radius.clamp(0.0, max);
        if radius <= 0.0 {
            points.push(corner);
            continue;
        }
        let center = corner + inward * radius;
        for step in 0..=STEPS {
            let angle = start + std::f32::consts::FRAC_PI_2 * step as f32 / STEPS as f32;
            let (sin, cos) = angle.sin_cos();
            let x = cos.abs().powf(2.0 / EXPONENT) * cos.signum();
            let y = sin.abs().powf(2.0 / EXPONENT) * sin.signum();
            points.push(center + vec2(x, y) * radius);
        }
    }
    points
}

fn fill_squircle(ui: &Ui, rect: Rect, radii: [f32; 4], fill: Color32, stroke: Stroke) {
    ui.painter().add(egui::Shape::convex_polygon(
        squircle(rect, radii),
        fill,
        stroke,
    ));
}

/// A squircle filled with a linear gradient. `angle` follows CSS: 0 runs
/// bottom to top, positive turns clockwise.
fn gradient_squircle(
    ui: &Ui,
    rect: Rect,
    radii: [f32; 4],
    angle_degrees: f32,
    from: Color32,
    to: Color32,
    stroke: Stroke,
) {
    let outline = squircle(rect, radii);
    let (sin, cos) = angle_degrees.to_radians().sin_cos();
    let dir = vec2(sin, -cos);
    let half = vec2(rect.width(), rect.height()) / 2.0;
    let extent = (half.x * dir.x).abs() + (half.y * dir.y).abs();
    let color_at = |p: egui::Pos2| {
        let t = ((p - rect.center()).dot(dir) / (2.0 * extent) + 0.5).clamp(0.0, 1.0);
        from.lerp_to_gamma(to, t)
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.center(), color_at(rect.center()));
    for p in &outline {
        mesh.colored_vertex(*p, color_at(*p));
    }
    let n = outline.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    // The mesh has no feathering; the stroke covers its edge.
    ui.painter().add(egui::Shape::convex_polygon(
        outline,
        Color32::TRANSPARENT,
        stroke,
    ));
}

fn hsl(h: f32, s: f32, l: f32) -> Color32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let byte = |v: f32| ((v + m) * 255.0).round() as u8;
    Color32::from_rgb(byte(r), byte(g), byte(b))
}

/// The controller focus ring, the app's `outline: 2px solid accent;
/// outline-offset: 2px` on keyboard focus.
fn focus_ring(ui: &Ui, rect: Rect, radii: [f32; 4], m: &Metrics) {
    let gap = m.space(2.0);
    let width = m.space(2.0);
    let outer = rect.expand(gap + width / 2.0);
    let radii = radii.map(|r| (r + gap + width / 2.0).max(0.0));
    ui.painter().add(egui::Shape::convex_polygon(
        squircle(outer, radii),
        Color32::TRANSPARENT,
        Stroke::new(width, ACCENT),
    ));
}

/// itch.io covers are 315x250; tiles keep that shape.
const COVER_ASPECT: f32 = 315.0 / 250.0;

/// Sizes for the screen being drawn, recomputed every frame. The design
/// was drawn on a 800x450 canvas and scales with the screen's height, so a
/// TV across the room and a handheld in the hands get the same layout at
/// their own size. Text has floors that matter at 1x density.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub scale: f32,
    /// A damped scale for the frame around the content: margins, spacers,
    /// heading rows, the footer. Tiles and text grow with `scale`, but the
    /// chrome grows slower, so a big screen spends its height on covers
    /// rather than on bars that were already big enough.
    chrome: f32,
    /// Space between the page edge and content.
    pub margin: f32,
    /// Space above the header.
    pub top: f32,
    /// Space above and below the footer's hints.
    pub footer_pad: f32,
    pub tile_width: f32,
    /// Space between tiles in a row.
    pub gap: f32,
    /// Space between the header's logo, glyphs and tabs. Grows with the
    /// screen's width rather than the layout scale, so a narrow handheld
    /// keeps room for the account name at the end of the row.
    pub strip_gap: f32,
    /// Room around a strip for the focus ring, which is painted outside the
    /// cover and would otherwise be clipped at the strip's edges.
    pub ring: f32,
    /// Height of the title line under a tile's cover.
    pub title_height: f32,
    pub header_height: f32,
    /// Height of the hint bar, for things painted over the whole screen
    /// that must stop short of it.
    footer_height: f32,
    pub section_gap: f32,
    pub heading: f32,
    pub title: f32,
    pub dialog: f32,
    pub section: f32,
    pub button: f32,
    pub label: f32,
    pub body: f32,
    pub caption: f32,
    pub badge: f32,
}

impl Metrics {
    const DESIGN_HEIGHT: f32 = 450.0;
    const ICON_MIN_SCALE: f32 = 1.4;
    /// Tiles shrink below the design size rather than show fewer than this
    /// across, so a narrow screen still reads as a carousel.
    const MIN_COLUMNS: f32 = 3.5;

    /// `handheld` trades the frame around the page for content, down to
    /// about what the muOS frontend leaves.
    pub fn for_screen(screen: Rect, handheld: bool) -> Self {
        let scale = (screen.height() / Self::DESIGN_HEIGHT).clamp(0.8, 2.4);
        let chrome = scale.sqrt();
        // Whole points keep widget edges on pixels at 1x density.
        let space = |base: f32| (base * scale).round();
        let frame = |base: f32| (base * chrome).round();
        let ring = space(6.0);
        let margin = if handheld {
            // The focus ring is painted in the margin.
            ring + 4.0
        } else {
            (screen.width() * 0.03).clamp(12.0, 48.0).round()
        };
        let footer_pad = frame(if handheld { 4.0 } else { 8.0 });
        let gap = space(14.0);
        let strip_gap = (screen.width() * 0.017)
            .clamp(space(8.0), space(18.0))
            .round();
        let usable = screen.width() - 2.0 * margin;
        let tile_width = space(170.0)
            .min((usable - Self::MIN_COLUMNS * gap) / Self::MIN_COLUMNS)
            .round();
        let font = |base: f32, floor: f32| (base * scale).max(floor);
        let icon = |base: f32| (base * scale.max(Self::ICON_MIN_SCALE)).round();
        Self {
            scale,
            chrome,
            margin,
            top: frame(if handheld { 6.0 } else { 18.0 }),
            footer_pad,
            tile_width,
            gap,
            strip_gap,
            ring,
            title_height: space(26.0),
            header_height: frame(30.0),
            footer_height: footer_pad * 2.0 + icon(22.0),
            section_gap: frame(16.0),
            heading: font(30.0, 20.0),
            title: font(26.0, 18.0),
            dialog: font(22.0, 16.0),
            section: font(18.0, 14.0),
            button: font(16.0, 13.0),
            label: font(15.0, 12.0),
            body: font(14.0, 12.0),
            caption: font(13.0, 12.0),
            badge: font(9.5, 10.0),
        }
    }

    /// A length from the design canvas, scaled to this screen in whole
    /// points.
    pub fn space(&self, base: f32) -> f32 {
        (base * self.scale).round()
    }

    /// A length of the frame around the content, scaled with the damped
    /// `chrome` factor in whole points.
    pub fn frame(&self, base: f32) -> f32 {
        (base * self.chrome).round()
    }

    /// A glyph or logo size. Icons stop shrinking with the layout below a
    /// 720p-ish scale: a handheld lays out near 1x on a screen a few
    /// inches wide, where a text-sized glyph is a smudge, so they stay
    /// chunky there and fit inside the rows they already have.
    pub fn icon(&self, base: f32) -> f32 {
        (base * self.scale.max(Self::ICON_MIN_SCALE)).round()
    }
}

/// How many tiles before a row's end the next page is asked for, so a
/// steady scroll never reaches the spinner.
const MORE_LOOKAHEAD: usize = 12;
/// Tiles past each end of a row's view whose covers load ahead.
const PREFETCH_TILES: usize = 2;

/// One finger on a page that scrolls both ways. egui's own drag-to-scroll
/// would give the gesture to whichever row it started on and drop the
/// vertical part, so the page decides the axis itself from the first few
/// points of motion.
#[derive(Debug)]
struct Swipe {
    axis: Option<usize>,
    row: Option<usize>,
    travel: egui::Vec2,
}

/// A page's touch scrolling: the drag in progress and the fling after it.
#[derive(Debug, Default)]
struct Touch {
    swipe: Option<Swipe>,
    /// Travel the page has yet to follow. A panel reports on its own
    /// clock, one or two times a frame, so the travel is spread out.
    owed: f32,
    /// Velocity left over from a swipe, in points per second, and the row it
    /// applies to when horizontal.
    fling: egui::Vec2,
    fling_row: Option<usize>,
}

impl Touch {
    fn idle(&self) -> bool {
        self.swipe.is_none() && self.fling == egui::Vec2::ZERO
    }

    fn stop(&mut self) {
        *self = Self::default();
    }

    /// Reads this frame's drag and fling over `rect`. Returns the axis to
    /// scroll, how far the finger moved along it, and the row the gesture
    /// began on, which `row_at` names. Sensed before the page's widgets
    /// are added, so they still receive their clicks.
    fn step(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        id: &str,
        row_at: impl FnOnce(egui::Pos2) -> Option<usize>,
    ) -> Option<(usize, f32, Option<usize>)> {
        if !CUSTOM_SWIPE {
            return None;
        }
        // Sensed from the start, so the first touch finds it in place.
        let drag = ui.interact(rect, ui.id().with(id), Sense::drag());
        if !ui.input(|i| i.has_touch_screen()) {
            return None;
        }
        if drag.drag_started() {
            self.swipe = Some(Swipe {
                axis: None,
                row: drag.interact_pointer_pos().and_then(row_at),
                travel: egui::Vec2::ZERO,
            });
            self.fling = egui::Vec2::ZERO;
            self.owed = 0.0;
        }
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let mut moved = None;
        if drag.dragged()
            && let Some(swipe) = self.swipe.as_mut()
        {
            let delta = drag.drag_delta();
            if swipe.axis.is_none() {
                swipe.travel += delta;
                if swipe.travel.length() > SWIPE_LOCK {
                    swipe.axis = Some(if swipe.travel.x.abs() > swipe.travel.y.abs() {
                        0
                    } else {
                        1
                    });
                }
            }
            if let Some(axis) = swipe.axis {
                self.owed += delta[axis];
                let mut by = self.owed * (1.0 - (-dt * SWIPE_SMOOTHING).exp());
                if (self.owed - by).abs() < 0.5 {
                    by = self.owed;
                } else {
                    ui.ctx().request_repaint();
                }
                self.owed -= by;
                moved = Some((axis, by, swipe.row));
            }
        }
        if drag.drag_stopped()
            && let Some(swipe) = self.swipe.take()
        {
            if let Some(axis) = swipe.axis {
                moved = Some((axis, std::mem::take(&mut self.owed), swipe.row));
            }
            let velocity = ui.input(|i| i.pointer.velocity());
            self.fling = match swipe.axis {
                Some(0) => vec2(velocity.x, 0.0),
                Some(1) => vec2(0.0, velocity.y),
                _ => egui::Vec2::ZERO,
            };
            self.fling_row = swipe.row;
        }
        if self.fling != egui::Vec2::ZERO {
            let owed = moved.map_or(0.0, |(_, by, _)| by);
            for axis in 0..2 {
                let v = &mut self.fling[axis];
                let friction = FLING_FRICTION * dt;
                if friction > v.abs() || v.abs() < FLING_STOP {
                    *v = 0.0;
                } else {
                    *v -= friction * v.signum();
                    moved = Some((axis, owed + *v * dt, self.fling_row));
                }
            }
            ui.ctx().request_repaint();
        }
        moved
    }
}

/// Moves a scroll `offset` by a finger's travel, stopping at the ends.
/// Returns whether it stopped short.
fn drag_scroll(offset: &mut f32, by: f32, max: f32) -> bool {
    let next = *offset - by;
    *offset = next.clamp(0.0, max);
    *offset != next
}

/// Scroll areas under a [`Touch`] leave the finger to it.
fn swipe_source() -> egui::scroll_area::ScrollSource {
    if CUSTOM_SWIPE {
        egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        }
    } else {
        egui::scroll_area::ScrollSource::default()
    }
}

/// The axis-locked swipe on touch screens. Off, egui's own drag-to-scroll
/// takes over, for comparison.
const CUSTOM_SWIPE: bool = true;
const SWIPE_LOCK: f32 = 8.0;
const FLING_FRICTION: f32 = 1000.0;
const FLING_STOP: f32 = 20.0;
/// How fast the page closes on a dragging finger, eased the way
/// [`FOLLOW_SPEED`] is. About half the gap each frame.
const SWIPE_SMOOTHING: f32 = 40.0;
/// How fast a follow-scroll closes on its goal, as the fraction of the
/// remaining distance covered per second (exponential ease-out).
const FOLLOW_SPEED: f32 = 14.0;

/// Moves `current` one frame toward `goal`. A goal that is reached, or that
/// the scroll area refused (`current` did not land where it was sent), is
/// dropped. Returns whether the area should be handed `current` this frame.
fn glide(current: &mut f32, goal: &mut Option<f32>, dt: f32) -> bool {
    let Some(target) = *goal else {
        return false;
    };
    let remaining = target - *current;
    if remaining.abs() < 0.5 {
        *current = target;
        *goal = None;
    } else {
        *current += remaining * (1.0 - (-dt * FOLLOW_SPEED).exp());
    }
    true
}

/// A list's vertical scroll: where it is, and where a follow-scroll is
/// taking it.
#[derive(Default)]
struct VScroll {
    offset: f32,
    /// Where a follow-scroll is heading, while one is under way.
    goal: Option<f32>,
    /// How far the list can scroll, as last laid out, so a swipe stops at
    /// the end instead of overshooting and snapping back.
    max: f32,
    /// The list's visible height, as last laid out.
    view_height: f32,
}

impl VScroll {
    /// The window changed size: offsets scale with everything else.
    fn rescale(&mut self, ratio: f32) {
        self.offset *= ratio;
        self.goal = None;
    }

    /// Starts a follow-scroll to `goal`, as near as the list can get.
    fn head_to(&mut self, goal: f32) {
        self.goal = Some(goal.clamp(0.0, self.max)).filter(|&goal| goal != self.offset);
    }

    /// Sets `area` up for this frame: at the offset a finger `forced`, at
    /// the saved one after the list was `relaid`, or a step toward the
    /// `follow` span, a top and height to bring into view. Returns the
    /// offset a glide sent, for [`Self::record`].
    fn apply(
        &mut self,
        mut area: egui::ScrollArea,
        forced: Option<f32>,
        relaid: bool,
        follow: Option<(f32, f32)>,
        dt: f32,
    ) -> (egui::ScrollArea, Option<f32>) {
        let mut sent = None;
        if let Some(offset) = forced {
            self.goal = None;
            area = area.vertical_scroll_offset(offset);
        } else if relaid {
            area = area.vertical_scroll_offset(self.offset);
        } else {
            if let Some((top, height)) = follow {
                // A span that is not wholly in view goes to the top, the
                // way console home screens settle on a row. Aligning its
                // bottom instead would leave the one above it cut off.
                // Measured from where the list is heading, so quick
                // presses stack up instead of restarting from mid-glide.
                let bottom = top + height;
                let mut offset = self.goal.unwrap_or(self.offset);
                if top < offset || bottom > offset + self.view_height {
                    offset = top;
                }
                self.goal = Some(offset.max(0.0)).filter(|&goal| goal != self.offset);
            }
            if glide(&mut self.offset, &mut self.goal, dt) {
                area = area.vertical_scroll_offset(self.offset);
                sent = Some(self.offset);
            }
        }
        (area, sent)
    }

    /// Takes in where the area ended up this frame.
    fn record<R>(
        &mut self,
        ctx: &egui::Context,
        output: &egui::scroll_area::ScrollAreaOutput<R>,
        sent: Option<f32>,
    ) {
        self.offset = output.state.offset.y;
        // The area did not land where it was sent: it clamped, so the
        // goal is out of reach.
        if sent.is_some_and(|sent| (sent - self.offset).abs() > 0.5) {
            self.goal = None;
        }
        if self.goal.is_some() {
            ctx.request_repaint();
        }
        self.max = (output.content_size.y - output.inner_rect.height()).max(0.0);
    }
}

/// Whether the sizes changed since a list was last laid out, and by what
/// ratio. Scroll offsets are in points of that layout; every length
/// scales with `m.scale`, so they scale along.
fn relaid(laid_out: &mut Option<Metrics>, m: &Metrics) -> Option<f32> {
    let ratio = match *laid_out {
        Some(old) if old != *m => Some(m.scale / old.scale),
        _ => None,
    };
    *laid_out = Some(*m);
    ratio
}

/// Whether the pointer moved since the last frame. Only then does it take
/// focus, so the keyboard keeps it while the mouse rests on a tile, and a
/// window that opens under the cursor does not start focused on whatever
/// is beneath.
fn pointer_moved_since(ui: &Ui, last: &mut Option<egui::Pos2>) -> bool {
    let pointer = ui.input(|input| input.pointer.latest_pos());
    let moved = matches!((*last, pointer), (Some(a), Some(b)) if a != b);
    *last = pointer;
    moved
}

/// Playback follows focus: the animation at `wanted`, or none.
fn play(
    ctx: &egui::Context,
    covers: &CoverLoader,
    playing: &mut Option<Playing>,
    wanted: Option<&str>,
) {
    if playing.as_ref().map(|p| p.url.as_str()) != wanted {
        *playing = None;
    }
    if let Some(url) = wanted
        && playing.is_none()
        && let Some(animation) = covers.animation(ctx, url)
    {
        let textures = vec![None; animation.frames.len()];
        log::debug!("playing {} frames of {url}", animation.frames.len());
        *playing = Some(Playing {
            url: url.to_string(),
            animation,
            started: Instant::now(),
            textures,
        });
    }
}

struct Playing {
    url: String,
    animation: Arc<Animation>,
    started: Instant,
    /// Uploaded the first time each frame is shown, so starting playback
    /// never sends the whole gif to the GPU in one frame.
    textures: Vec<Option<TextureHandle>>,
}

/// One carousel: a title and the game ids it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub games: Vec<i64>,
    /// Shown in place of the tiles when there are none.
    pub note: Option<String>,
    /// The row has games past the last one listed; reaching the end asks
    /// for them.
    pub more: bool,
    /// The collection this row lists, when it is one.
    pub collection: Option<i64>,
}

/// The home screen's rows of carousels and which tile has focus. Drawing
/// records scroll positions; actions move the focus.
#[derive(Default)]
pub struct Rows {
    pub sections: Vec<Section>,
    pub row: usize,
    /// Where focus sits in each row, so moving down and back up returns to
    /// the same tile, the way console home screens behave.
    cols: Vec<usize>,
    /// Whether the user has moved focus. Until then a rebuild lands on the
    /// first tile; startup loads the library in stages, and chasing the
    /// default focus through each reshuffle strands it somewhere random.
    touched: bool,
    /// Scroll so the focused tile is in view on the next frame.
    pub follow: bool,
    /// The sizes the rows were last laid out with. Scroll offsets are in
    /// points of that layout; when the window is resized they are stale.
    laid_out: Option<Metrics>,
    scroll: VScroll,
    hscroll: Vec<f32>,
    /// Where a row's follow-scroll is heading, while one is under way.
    hgoal: Vec<Option<f32>>,
    /// How far each row can scroll, as last laid out, so a swipe stops at
    /// the ends instead of overshooting and snapping back.
    hmax: Vec<f32>,
    /// Each row's top and height as last laid out, relative to the list's
    /// top, so follow-scrolling uses real measurements.
    row_spans: Vec<(f32, f32)>,
    last_pointer: Option<egui::Pos2>,
    touch: Touch,
    /// The focused tile's animated cover, while it has one.
    playing: Option<Playing>,
}

impl Rows {
    pub fn set_sections(&mut self, sections: Vec<Section>) {
        if sections == self.sections {
            return;
        }
        let focused = self.touched.then(|| self.focused_game()).flatten();
        self.sections = sections;
        // A gesture in flight indexes rows that may no longer exist.
        self.touch.stop();
        self.cols.resize(self.sections.len(), 0);
        self.hscroll.resize(self.sections.len(), 0.0);
        self.hgoal.resize(self.sections.len(), None);
        self.hmax.resize(self.sections.len(), 0.0);
        self.row_spans.resize(self.sections.len(), (0.0, 0.0));
        self.row = self.row.min(self.sections.len().saturating_sub(1));
        for (row, section) in self.sections.iter().enumerate() {
            self.cols[row] = self.cols[row].min(section.games.len().saturating_sub(1));
        }
        // Keep pointing at the same game when the rows reshuffle around it.
        if let Some(id) = focused
            && self.focused_game() != Some(id)
        {
            self.focus_game(id);
        }
    }

    /// The rows at least partly in view, as last laid out.
    pub fn visible(&self) -> impl Iterator<Item = usize> + '_ {
        let top = self.scroll.offset;
        let bottom = top + self.scroll.view_height;
        self.row_spans
            .iter()
            .enumerate()
            .filter(move |(_, (t, h))| *t < bottom && t + h > top)
            .map(|(row, _)| row)
    }

    /// How many rows a page moves: those at least partly in view, since a
    /// handheld's screen may not hold even two whole rows.
    fn page(&self) -> usize {
        self.visible().count().max(1)
    }

    fn col(&self) -> usize {
        self.cols.get(self.row).copied().unwrap_or(0)
    }
}

/// Focus among a list of game tiles, whichever way it lays them out.
pub trait Tiles {
    /// The game id under focus.
    fn focused_game(&self) -> Option<i64>;
    /// The game `step` places along from `id`, when `id` is the focused
    /// game; the list a game's page was opened from.
    fn beside(&self, id: i64, step: i32) -> Option<i64>;
    fn focus_tile(&mut self, row: usize, col: usize);
    /// Focuses a game by id and scrolls to it.
    fn focus_game(&mut self, id: i64);
    fn move_focus(&mut self, direction: Direction);
    /// Focus is on the top row, where Up leaves the list.
    fn at_top(&self) -> bool;
    /// Focus coming down into the list from above it.
    fn focus_top(&mut self);
    /// Focus coming back to the game that had it.
    fn settle(&mut self);
}

impl Tiles for Rows {
    fn focused_game(&self) -> Option<i64> {
        self.sections.get(self.row)?.games.get(self.col()).copied()
    }

    /// Along the focused row.
    fn beside(&self, id: i64, step: i32) -> Option<i64> {
        if self.focused_game() != Some(id) {
            return None;
        }
        let col = self.col().checked_add_signed(step as isize)?;
        self.sections.get(self.row)?.games.get(col).copied()
    }

    /// A row with no games has one slot, its note.
    fn focus_tile(&mut self, row: usize, col: usize) {
        if let Some(section) = self.sections.get(row)
            && col < section.games.len().max(1)
        {
            self.row = row;
            self.cols[row] = col;
            self.touched = true;
        }
    }

    /// Prefers the current row.
    fn focus_game(&mut self, id: i64) {
        let in_current = self
            .sections
            .get(self.row)
            .and_then(|s| s.games.iter().position(|&g| g == id))
            .map(|col| (self.row, col));
        let anywhere = || {
            self.sections
                .iter()
                .enumerate()
                .find_map(|(row, s)| s.games.iter().position(|&g| g == id).map(|c| (row, c)))
        };
        if let Some((row, col)) = in_current.or_else(anywhere) {
            self.focus_tile(row, col);
            self.follow = true;
        }
    }

    fn move_focus(&mut self, direction: Direction) {
        if self.sections.is_empty() {
            return;
        }
        match direction {
            Direction::Left => self.cols[self.row] = self.col().saturating_sub(1),
            Direction::Right => {
                let len = self.sections[self.row].games.len();
                self.cols[self.row] = (self.col() + 1).min(len.saturating_sub(1));
            }
            Direction::Up => self.row = self.row.saturating_sub(1),
            Direction::Down => self.row = (self.row + 1).min(self.sections.len() - 1),
            Direction::PageUp => self.row = self.row.saturating_sub(self.page()),
            Direction::PageDown => self.row = (self.row + self.page()).min(self.sections.len() - 1),
            Direction::Top => self.row = 0,
            Direction::Bottom => self.row = self.sections.len() - 1,
            Direction::Home => self.cols[self.row] = 0,
            Direction::End => {
                self.cols[self.row] = self.sections[self.row].games.len().saturating_sub(1)
            }
        }
        self.touched = true;
        self.follow = true;
    }

    fn at_top(&self) -> bool {
        self.row == 0
    }

    fn focus_top(&mut self) {
        self.row = 0;
        self.settle();
    }

    fn settle(&mut self) {
        self.follow = true;
    }
}

/// Games wrapped onto lines of tiles, and which one has focus. Drawing
/// records the scroll position; actions move the focus.
#[derive(Default)]
pub struct Grid {
    games: Vec<i64>,
    columns: usize,
    index: usize,
    /// Whether the user has moved focus. Until then new games land on
    /// the first tile.
    touched: bool,
    /// Scroll so the focused tile is in view on the next frame.
    pub follow: bool,
    laid_out: Option<Metrics>,
    scroll: VScroll,
    /// A line's height and the distance from one line's top to the
    /// next, as last laid out.
    line_height: f32,
    pitch: f32,
    last_pointer: Option<egui::Pos2>,
    touch: Touch,
    /// The focused tile's animated cover, while it has one.
    playing: Option<Playing>,
}

impl Grid {
    /// Shows `games`, `columns` to a line. Focus stays on the game it
    /// was on.
    pub fn set(&mut self, games: &[i64], columns: usize) {
        let columns = columns.max(1);
        if games == self.games && columns == self.columns {
            return;
        }
        let focused = self.touched.then(|| self.focused_game()).flatten();
        // The focused game's line changes with the columns.
        self.follow |= columns != self.columns;
        self.games = games.to_vec();
        self.columns = columns;
        self.touch.stop();
        self.index = self.index.min(self.games.len().saturating_sub(1));
        if let Some(id) = focused
            && self.focused_game() != Some(id)
        {
            self.focus_game(id);
        }
    }

    /// Back to the first tile with the list at its top, for games
    /// that are a new list and not the old one changed.
    pub fn rewind(&mut self) {
        self.index = 0;
        self.touched = false;
        self.touch.stop();
        self.scroll = VScroll::default();
        // Laid out as if for the first time, which starts at the top.
        self.laid_out = None;
    }

    fn lines(&self) -> usize {
        self.games.len().div_ceil(self.columns.max(1))
    }

    /// How many lines a page moves: those at least partly in view.
    fn page(&self) -> usize {
        if self.pitch <= 0.0 {
            return 1;
        }
        let top = self.scroll.offset;
        let bottom = top + self.scroll.view_height;
        (0..self.lines())
            .map(|line| line as f32 * self.pitch)
            .filter(|line| *line < bottom && line + self.line_height > top)
            .count()
            .max(1)
    }
}

impl Tiles for Grid {
    fn focused_game(&self) -> Option<i64> {
        self.games.get(self.index).copied()
    }

    fn beside(&self, id: i64, step: i32) -> Option<i64> {
        if self.focused_game() != Some(id) {
            return None;
        }
        let index = self.index.checked_add_signed(step as isize)?;
        self.games.get(index).copied()
    }

    fn focus_tile(&mut self, row: usize, col: usize) {
        let index = row * self.columns + col;
        if col < self.columns && index < self.games.len() {
            self.index = index;
            self.touched = true;
        }
    }

    fn focus_game(&mut self, id: i64) {
        if let Some(index) = self.games.iter().position(|&g| g == id) {
            self.index = index;
            self.touched = true;
            self.follow = true;
        }
    }

    fn move_focus(&mut self, direction: Direction) {
        if self.games.is_empty() {
            return;
        }
        let columns = self.columns.max(1);
        let last = self.games.len() - 1;
        let (line, col) = (self.index / columns, self.index % columns);
        let last_line = last / columns;
        // The same column on another line; the last line may be short.
        let on = |line: usize| (line * columns + col).min(last);
        self.index = match direction {
            Direction::Left => self.index - usize::from(col > 0),
            Direction::Right if col + 1 < columns => (self.index + 1).min(last),
            Direction::Right => self.index,
            Direction::Up => on(line.saturating_sub(1)),
            Direction::Down => on((line + 1).min(last_line)),
            Direction::PageUp => on(line.saturating_sub(self.page())),
            Direction::PageDown => on((line + self.page()).min(last_line)),
            Direction::Top => on(0),
            Direction::Bottom => on(last_line),
            Direction::Home => line * columns,
            Direction::End => (line * columns + columns - 1).min(last),
        };
        self.touched = true;
        self.follow = true;
    }

    fn at_top(&self) -> bool {
        self.index < self.columns.max(1)
    }

    fn focus_top(&mut self) {
        let last = self.games.len().saturating_sub(1);
        self.index = (self.index % self.columns.max(1)).min(last);
        self.follow = true;
    }

    fn settle(&mut self) {
        self.follow = true;
    }
}

/// The line above search results: what was typed, and how many matched.
pub fn search_heading(ui: &mut Ui, m: &Metrics, query: &str, found: &str) {
    ui.allocate_ui(vec2(ui.available_width(), m.header_height), |ui| {
        ui.horizontal(|ui| {
            let title = format!("Results for \u{201c}{}\u{201d}", query.trim());
            ui.label(egui::RichText::new(title).font(bold(m.section)).color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(found)
                        .font(FontId::proportional(m.body))
                        .color(DIM),
                );
            });
        });
    });
}

/// The search page with no games to show: a magnifying glass over two
/// centered lines.
pub fn search_empty(ui: &mut Ui, m: &Metrics, title: &str, detail: &str) {
    let center = ui.available_rect_before_wrap().center();
    let size = m.space(56.0);
    let icon = Rect::from_center_size(center - vec2(0.0, m.space(60.0)), vec2(size, size));
    magnifier_icon(ui, icon, Stroke::new(m.space(5.0), DIM));
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        title,
        bold(m.dialog),
        TEXT,
    );
    ui.painter().text(
        center + vec2(0.0, m.space(34.0)),
        egui::Align2::CENTER_CENTER,
        detail,
        FontId::proportional(m.body),
        DIM,
    );
}

fn magnifier_icon(ui: &Ui, rect: Rect, stroke: Stroke) {
    let radius = rect.width() * 0.34;
    let lens = rect.min + vec2(radius, radius) + vec2(stroke.width, stroke.width) / 2.0;
    let reach = std::f32::consts::FRAC_1_SQRT_2;
    ui.painter().circle_stroke(lens, radius, stroke);
    ui.painter()
        .line_segment([lens + vec2(reach, reach) * radius, rect.max], stroke);
}

/// The Library's text box for searching with a real keyboard, as tall as
/// the filters beside it.
pub fn search_box(ui: &mut Ui, m: &Metrics, id: egui::Id, query: &mut String) -> egui::Response {
    let font = FontId::proportional(m.label);
    let pad = vec2(m.label, m.label * 0.5);
    let icon = m.icon(12.0);
    let line = ui
        .painter()
        .layout_no_wrap("Search".to_string(), font.clone(), DIM)
        .size()
        .y;
    let size = vec2(m.space(260.0), pad.y * 2.0 + line);
    let (rect, frame) = ui.allocate_exact_size(size, Sense::click());
    let focused = ui.memory(|memory| memory.has_focus(id));
    ui.painter().rect(
        rect,
        m.space(12.0),
        SURFACE,
        Stroke::new(
            m.space(1.25).max(1.0),
            if focused { ACCENT } else { BORDER_HOVER },
        ),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + pad.x, rect.center().y - icon / 2.0),
        vec2(icon, icon),
    );
    magnifier_icon(
        ui,
        icon_rect,
        Stroke::new(m.space(1.75).max(1.0), if focused { TEXT } else { DIM }),
    );
    let inner = Rect::from_min_max(
        pos2(icon_rect.right() + m.label * 0.5, rect.top() + pad.y),
        pos2(rect.right() - pad.x, rect.bottom() - pad.y),
    );
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(query)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(
                egui::RichText::new("Search")
                    .font(font.clone())
                    .color(DISABLED),
            )
            .desired_width(inner.width())
            .font(font),
    );
    if frame.clicked() {
        edit.request_focus();
    }
    edit
}

/// How many tiles fit side by side in `width`.
pub fn grid_columns(m: &Metrics, width: f32) -> usize {
    (((width + m.gap) / (m.tile_width + m.gap)).floor() as usize).max(1)
}

/// Everything a list of game tiles reads while drawing.
#[derive(Clone, Copy)]
pub struct LibraryView<'a> {
    pub games: &'a std::collections::HashMap<i64, std::sync::Arc<Game>>,
    pub installed: &'a std::collections::HashSet<i64>,
    pub installs: &'a std::collections::HashMap<i64, InstallState>,
    pub updatable: &'a std::collections::HashSet<i64>,
    /// What the player made of each game they tried.
    /// None while the cover marks setting is off.
    pub marks: Option<&'a std::collections::HashMap<i64, Mark>>,
    pub covers: &'a CoverLoader,
    /// Show the vertical scroll bar; a pad or finger has no use for it.
    pub scrollbar: bool,
    /// Controller focus is in the list rather than on the toolbar above.
    pub focused: bool,
}

pub fn library(
    ui: &mut Ui,
    m: &Metrics,
    view: LibraryView,
    rows: &mut Rows,
    actions: &mut Vec<Action>,
) {
    let LibraryView {
        games,
        installed,
        installs,
        updatable,
        marks,
        covers,
        scrollbar,
        focused: view_focused,
    } = view;
    let Metrics {
        tile_width,
        gap,
        ring,
        ..
    } = *m;
    let cover_height = tile_width / COVER_ASPECT;
    let tile_height = cover_height + m.title_height;
    let stride = tile_width + gap;
    let follow = std::mem::take(&mut rows.follow);
    // The window changed size after the offsets were taken: scale them
    // along and hand them to the areas, then follow the focus once this
    // frame's measurements are in.
    let relaid = match relaid(&mut rows.laid_out, m) {
        Some(ratio) => {
            rows.scroll.rescale(ratio);
            for offset in &mut rows.hscroll {
                *offset *= ratio;
            }
            rows.hgoal.fill(None);
            rows.follow = true;
            true
        }
        None => false,
    };

    let viewport_height = ui.available_height();
    rows.scroll.view_height = viewport_height;
    let list_rect = ui.available_rect_before_wrap();
    let no_drag = swipe_source();
    let (set_vscroll, set_hscroll) = swipe(ui, rows, list_rect);
    let area = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_source(no_drag)
        .scroll_bar_visibility(scroll_bar(ui, scrollbar));
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    // A row goes to the top heading and all.
    let span = rows.row_spans.get(rows.row).copied().filter(|_| follow);
    let (area, sent_vscroll) = rows.scroll.apply(area, set_vscroll, relaid, span, dt);

    let pointer_moved = pointer_moved_since(ui, &mut rows.last_pointer) && rows.touch.idle();

    let wanted = rows
        .focused_game()
        .and_then(|id| games.get(&id))
        .and_then(|g| g.animated_cover());
    play(ui.ctx(), covers, &mut rows.playing, wanted);
    let mut playing = rows.playing.take();

    let output = area.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let list_top = ui.min_rect().top();
        for row in 0..rows.sections.len() {
            let row_top = ui.cursor().top() - list_top;
            let section = &rows.sections[row];
            let focused_col = rows.cols[row];
            let is_focused_row = view_focused && row == rows.row;
            ui.allocate_ui(vec2(ui.available_width(), m.header_height), |ui| {
                ui.label(
                    egui::RichText::new(&section.title)
                        .font(bold(m.section))
                        .color(if is_focused_row { TEXT } else { DIM }),
                );
            });

            if section.games.is_empty() && section.more {
                actions.push(Action::MoreGames { row });
            }
            // A row the filters emptied shows its note in a tile's place.
            // The note takes focus like a tile, so Up and Down move one row
            // at a time and the focus ring is never lost.
            if section.games.is_empty() && !section.more {
                let (slot, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), tile_height + 2.0 * ring),
                    Sense::hover(),
                );
                let card =
                    Rect::from_min_size(slot.min + vec2(0.0, ring), vec2(tile_width, cover_height));
                let response = ui.interact(card, ui.id().with(("note", row)), Sense::click());
                if (response.hovered() && pointer_moved) || response.clicked() {
                    actions.push(Action::FocusTile { row, col: 0 });
                }
                let radius = m.space(6.0);
                let fill = if is_focused_row { TILE_HOVER } else { TILE_BG };
                ui.painter().rect_filled(card, radius, fill);
                if is_focused_row {
                    focus_ring(ui, card, [radius; 4], m);
                }
                if let Some(note) = &section.note {
                    let color = if is_focused_row { TEXT } else { DIM };
                    let mut job = egui::text::LayoutJob::simple(
                        note.clone(),
                        FontId::proportional(m.body),
                        color,
                        card.width() - 2.0 * m.space(14.0),
                    );
                    job.halign = egui::Align::Center;
                    let galley = ui.painter().layout_job(job);
                    let top = card.center().y - galley.size().y / 2.0;
                    ui.painter()
                        .galley(pos2(card.center().x, top), galley, color);
                }
                rows.hscroll[row] = 0.0;
                rows.hgoal[row] = None;
                rows.hmax[row] = 0.0;
                rows.row_spans[row] = (row_top, ui.cursor().top() - list_top - row_top);
                ui.add_space(m.section_gap - m.space(6.0));
                continue;
            }

            let mut strip = egui::ScrollArea::horizontal()
                .id_salt(("row", row))
                .auto_shrink([false, false])
                .scroll_source(no_drag)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .max_height(tile_height + 2.0 * ring);
            let mut sent_hscroll = None;
            if let Some((swiped, offset)) = set_hscroll
                && swiped == row
            {
                rows.hgoal[row] = None;
                strip = strip.horizontal_scroll_offset(offset);
            } else if relaid {
                strip = strip.horizontal_scroll_offset(rows.hscroll[row]);
            } else {
                if follow && is_focused_row {
                    let left = ring + focused_col as f32 * stride;
                    let right = left + tile_width;
                    let width = ui.available_width() + 2.0 * ring;
                    let mut offset = rows.hgoal[row].unwrap_or(rows.hscroll[row]);
                    if left - gap < offset {
                        offset = left - gap;
                    } else if right + gap > offset + width {
                        offset = right + gap - width;
                    }
                    // egui shows an offset past the end for a frame before
                    // clamping it, which reads as a shake at the ends of the row.
                    let slots = section.games.len() + usize::from(section.more);
                    let total = slots as f32 * stride - gap + 2.0 * ring;
                    let goal = offset.clamp(0.0, (total - width).max(0.0));
                    rows.hgoal[row] = Some(goal).filter(|&goal| goal != rows.hscroll[row]);
                }
                if glide(&mut rows.hscroll[row], &mut rows.hgoal[row], dt) {
                    strip = strip.horizontal_scroll_offset(rows.hscroll[row]);
                    sent_hscroll = Some(rows.hscroll[row]);
                }
            }
            // The strip's clip region reaches into the page margin on both
            // sides, and the tiles are indented back by the same amount, so
            // they line up with the header while the ring has room.
            let strip_area = ui.available_rect_before_wrap().expand2(vec2(ring, 0.0));
            let mut strip_ui = ui.new_child(egui::UiBuilder::new().max_rect(strip_area));
            let out = strip.show_viewport(&mut strip_ui, |ui, viewport| {
                let count = section.games.len();
                // A row with more to fetch ends in a spinner slot.
                let slots = count + usize::from(section.more);
                let total = slots as f32 * stride - gap + 2.0 * ring;
                let (strip_rect, _) = ui.allocate_exact_size(
                    vec2(total.max(0.0), tile_height + 2.0 * ring),
                    Sense::hover(),
                );
                // Only tiles inside the viewport get drawn; a row can hold
                // the whole library.
                let first = ((viewport.min.x - ring) / stride).floor().max(0.0) as usize;
                let last = (((viewport.max.x - ring) / stride).ceil() as usize).min(slots);
                // Covers a move or two away load behind the ones shown: the
                // next tiles along, and rows just above and below.
                let near = ui.clip_rect().expand2(vec2(
                    PREFETCH_TILES as f32 * stride,
                    tile_height + m.header_height,
                ));
                for (col, id) in section
                    .games
                    .iter()
                    .enumerate()
                    .take(last + PREFETCH_TILES)
                    .skip(first.saturating_sub(PREFETCH_TILES))
                {
                    let rect = Rect::from_min_size(
                        strip_rect.min + vec2(ring + col as f32 * stride, ring),
                        vec2(tile_width, cover_height),
                    );
                    if !ui.is_rect_visible(rect)
                        && near.intersects(rect)
                        && let Some(url) = games.get(id).and_then(|g| tile_cover(g))
                    {
                        covers.prefetch(ui.ctx(), url);
                    }
                }
                // Rows off screen draw nothing.
                if !ui.is_rect_visible(strip_rect) {
                    return;
                }
                if section.more && (last > count || focused_col + MORE_LOOKAHEAD >= count) {
                    actions.push(Action::MoreGames { row });
                }
                if section.more && last > count {
                    let rect = Rect::from_min_size(
                        strip_rect.min + vec2(ring + count as f32 * stride, ring),
                        vec2(tile_width, cover_height),
                    );
                    ui.painter().rect_filled(rect, m.space(6.0), TILE_BG);
                    spinner_at(ui, rect.center(), m.space(28.0), DIM);
                }
                for (col, id) in section.games.iter().enumerate().take(last).skip(first) {
                    let Some(game) = games.get(id) else {
                        continue;
                    };
                    let rect = Rect::from_min_size(
                        strip_rect.min + vec2(ring + col as f32 * stride, ring),
                        vec2(tile_width, tile_height),
                    );
                    let response =
                        ui.interact(rect, ui.id().with(("tile", row, col)), Sense::click());
                    if response.hovered() && pointer_moved {
                        actions.push(Action::FocusTile { row, col });
                    }
                    if response.clicked() {
                        actions.push(Action::FocusTile { row, col });
                        actions.push(Action::Activate);
                    }
                    let focused = is_focused_row && col == focused_col;
                    let animation = if focused { playing.as_mut() } else { None };
                    let tile = Tile {
                        game,
                        focused,
                        installed: installed.contains(&game.id),
                        install: installs.get(&game.id),
                        updatable: updatable.contains(&game.id),
                        mark: marks.and_then(|m| m.get(&game.id).copied()),
                    };
                    // Tiles rise into place one after another as the intro ends.
                    let delay = 60.0 + 70.0 * row.min(3) as f32 + 35.0 * (col - first) as f32;
                    let entered = crate::intro::entered(ui.ctx(), delay, 220.0);
                    let mut rising = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
                    rising.set_opacity(entered);
                    let rect = rect.translate(vec2(0.0, (1.0 - entered) * m.space(26.0)));
                    draw_tile(&rising, m, covers, rect, cover_height, tile, animation);
                }
            });
            // The strip lives in a child ui; move the parent's cursor past it.
            ui.add_space(tile_height + 2.0 * ring);
            rows.hscroll[row] = out.state.offset.x;
            if sent_hscroll.is_some_and(|sent| (sent - out.state.offset.x).abs() > 0.5) {
                rows.hgoal[row] = None;
            }
            if rows.hgoal[row].is_some() {
                ui.ctx().request_repaint();
            }
            rows.hmax[row] = (out.content_size.x - out.inner_rect.width()).max(0.0);
            rows.row_spans[row] = (row_top, ui.cursor().top() - list_top - row_top);
            ui.add_space(m.section_gap - m.space(6.0));
        }
        // Room under the last row so it can settle at the top like any
        // other, instead of stopping short with the row above it cut off.
        if let Some(&(_, height)) = rows.row_spans.last() {
            ui.add_space((viewport_height - height).max(0.0));
        }
    });
    rows.scroll.record(ui.ctx(), &output, sent_vscroll);
    rows.playing = playing;
}

/// Draws a [`Grid`], which scrolls up and down only.
pub fn grid(
    ui: &mut Ui,
    m: &Metrics,
    view: LibraryView,
    grid: &mut Grid,
    actions: &mut Vec<Action>,
) {
    let Metrics {
        tile_width,
        gap,
        ring,
        ..
    } = *m;
    let cover_height = tile_width / COVER_ASPECT;
    let tile_height = cover_height + m.title_height;
    let stride = tile_width + gap;
    // Each line has room for the ring above and below its tiles.
    let line_height = tile_height + 2.0 * ring;
    let pitch = tile_height + gap.max(2.0 * ring);
    grid.line_height = line_height;
    grid.pitch = pitch;
    let follow = std::mem::take(&mut grid.follow);
    // The area remembers its offset from the grid before this one.
    let first = grid.laid_out.is_none();
    let relaid = relaid(&mut grid.laid_out, m);
    if let Some(ratio) = relaid {
        grid.scroll.rescale(ratio);
        grid.follow = true;
    }
    let view_height = ui.available_height();
    grid.scroll.view_height = view_height;

    let list_rect = ui.available_rect_before_wrap();
    let swiped = match grid.touch.step(ui, list_rect, "grid-swipe", |_| None) {
        Some((1, by, _)) => {
            if drag_scroll(&mut grid.scroll.offset, by, grid.scroll.max) {
                grid.touch.fling = egui::Vec2::ZERO;
            }
            Some(grid.scroll.offset)
        }
        // A sideways swipe has nothing to scroll, or to fling.
        _ => {
            grid.touch.fling.x = 0.0;
            None
        }
    };
    // Its own offset, apart from the tab's list on the same page.
    let area = egui::ScrollArea::vertical()
        .id_salt("grid")
        .auto_shrink([false, false])
        .scroll_source(swipe_source())
        .scroll_bar_visibility(scroll_bar(ui, view.scrollbar));
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    let columns = grid.columns.max(1);
    let span = follow.then(|| ((grid.index / columns) as f32 * pitch, line_height));
    let (area, sent) = grid
        .scroll
        .apply(area, swiped, relaid.is_some() || first, span, dt);

    let pointer_moved = pointer_moved_since(ui, &mut grid.last_pointer) && grid.touch.idle();

    let wanted = grid
        .focused_game()
        .and_then(|id| view.games.get(&id))
        .and_then(|g| g.animated_cover());
    play(ui.ctx(), view.covers, &mut grid.playing, wanted);
    let mut playing = grid.playing.take();

    let lines = grid.lines();
    let output = area.show(ui, |ui| {
        // Room under the last line so it can settle at the top like any
        // other, and no further: one line has nowhere to scroll.
        let height = lines as f32 * pitch + (view_height - pitch).max(0.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        // The ring of a tile at either edge reaches into the page margin.
        ui.set_clip_rect(ui.clip_rect().expand2(vec2(ring, 0.0)));
        let clip = ui.clip_rect();
        // Tiles land on the pixels a carousel row's do, which is laid out
        // from the ring's outer edge.
        use egui::emath::GuiRounding as _;
        let pixels = ui.pixels_per_point();
        let left = (rect.left() - ring).round_to_pixels(pixels) + ring;
        let first = ((clip.top() - rect.top()) / pitch).floor().max(0.0) as usize;
        let last = (((clip.bottom() - rect.top()) / pitch).ceil().max(0.0) as usize).min(lines);
        let shown = first * columns..(last * columns).min(grid.games.len());
        // Covers a line away load behind the ones shown.
        let near = first.saturating_sub(1) * columns..((last + 1) * columns).min(grid.games.len());
        for index in near.filter(|index| !shown.contains(index)) {
            if let Some(url) = view
                .games
                .get(&grid.games[index])
                .and_then(|g| tile_cover(g))
            {
                view.covers.prefetch(ui.ctx(), url);
            }
        }
        for index in shown {
            let Some(game) = view.games.get(&grid.games[index]) else {
                continue;
            };
            let (row, col) = (index / columns, index % columns);
            let rect = Rect::from_min_size(
                pos2(
                    left + col as f32 * stride,
                    (rect.top() + row as f32 * pitch).round_to_pixels(pixels) + ring,
                ),
                vec2(tile_width, tile_height),
            );
            let response = ui.interact(rect, ui.id().with(("tile", index)), Sense::click());
            if response.hovered() && pointer_moved {
                actions.push(Action::FocusTile { row, col });
            }
            if response.clicked() {
                actions.push(Action::FocusTile { row, col });
                actions.push(Action::Activate);
            }
            let focused = view.focused && index == grid.index;
            let animation = if focused { playing.as_mut() } else { None };
            let tile = Tile {
                game,
                focused,
                installed: view.installed.contains(&game.id),
                install: view.installs.get(&game.id),
                updatable: view.updatable.contains(&game.id),
                mark: view.marks.and_then(|m| m.get(&game.id).copied()),
            };
            draw_tile(ui, m, view.covers, rect, cover_height, tile, animation);
        }
    });
    grid.scroll.record(ui.ctx(), &output, sent);
    grid.playing = playing;
}

/// Reads this frame's touch drag and fling, returning the vertical offset
/// and the (row, offset) to force on the scroll areas, if any.
fn swipe(ui: &mut Ui, rows: &mut Rows, list_rect: Rect) -> (Option<f32>, Option<(usize, f32)>) {
    let (vscroll, spans) = (rows.scroll.offset, &rows.row_spans);
    let moved = rows.touch.step(ui, list_rect, "home-swipe", |pos| {
        let y = pos.y - list_rect.top() + vscroll;
        spans
            .iter()
            .position(|&(top, height)| y >= top && y < top + height)
    });
    match moved {
        Some((1, by, _)) => {
            if drag_scroll(&mut rows.scroll.offset, by, rows.scroll.max) {
                rows.touch.fling = egui::Vec2::ZERO;
            }
            (Some(rows.scroll.offset), None)
        }
        Some((_, by, Some(row))) => {
            if drag_scroll(&mut rows.hscroll[row], by, rows.hmax[row]) {
                rows.touch.fling = egui::Vec2::ZERO;
            }
            (None, Some((row, rows.hscroll[row])))
        }
        _ => (None, None),
    }
}

struct Tile<'a> {
    game: &'a Game,
    focused: bool,
    installed: bool,
    install: Option<&'a InstallState>,
    updatable: bool,
    mark: Option<Mark>,
}

fn rating_color(rating: Rating) -> Color32 {
    match rating {
        Rating::Perfect => GREEN,
        Rating::Playable => AMBER,
        Rating::MajorIssues => ORANGE,
        Rating::WontRun => ACCENT,
    }
}

/// A round mark on a dark disc, so it reads on any cover: a check for a
/// game that runs great, a bar for one with issues, an exclamation mark
/// for one that barely runs, a cross for one that doesn't, and an empty
/// ring for one only tried.
fn paint_mark(ui: &Ui, m: &Metrics, center: egui::Pos2, mark: Mark) {
    let r = m.space(9.0);
    let painter = ui.painter();
    painter.circle_filled(center, r + m.space(2.0), Color32::from_black_alpha(190));
    let (rating, current) = match mark {
        Mark::Tried => {
            painter.circle_stroke(center, r * 0.6, Stroke::new(m.space(1.5), DIM));
            return;
        }
        Mark::Rated(rating, current) => (rating, current),
    };
    let color = if current {
        rating_color(rating)
    } else {
        rating_color(rating).gamma_multiply(0.5)
    };
    painter.circle_filled(center, r, color);
    let ink = Stroke::new(m.space(2.0), BG);
    let at = |x: f32, y: f32| center + vec2(x, y) * r;
    match rating {
        Rating::Perfect => {
            painter.line_segment([at(-0.45, 0.0), at(-0.1, 0.38)], ink);
            painter.line_segment([at(-0.1, 0.38), at(0.5, -0.35)], ink);
        }
        Rating::Playable => {
            painter.line_segment([at(-0.45, 0.0), at(0.45, 0.0)], ink);
        }
        Rating::MajorIssues => {
            painter.line_segment([at(0.0, -0.5), at(0.0, 0.12)], ink);
            painter.circle_filled(at(0.0, 0.45), ink.width * 0.6, ink.color);
        }
        Rating::WontRun => {
            painter.line_segment([at(-0.38, -0.38), at(0.38, 0.38)], ink);
            painter.line_segment([at(-0.38, 0.38), at(0.38, -0.38)], ink);
        }
    }
}

fn draw_tile(
    ui: &Ui,
    m: &Metrics,
    covers: &CoverLoader,
    rect: Rect,
    cover_height: f32,
    tile: Tile,
    playing: Option<&mut Playing>,
) {
    let Tile {
        game,
        focused,
        installed,
        install,
        updatable,
        mark,
    } = tile;
    let cover = Rect::from_min_size(rect.min, vec2(rect.width(), cover_height));
    let radius = CornerRadius::same(6);
    let painted = match playing {
        Some(playing) => {
            paint_frame(ui, playing, cover, radius);
            true
        }
        None => tile_cover(game)
            .is_some_and(|url| paint_cover(ui, covers, url, Variant::Thumb, cover, radius)),
    };
    if !painted {
        let fill = if focused { TILE_HOVER } else { TILE_BG };
        paint_empty_cover(ui, Some(game), cover, radius, fill);
    }
    if let Some(mark) = mark {
        let inset = m.space(14.0);
        paint_mark(ui, m, cover.right_top() + vec2(-inset, inset), mark);
    }
    if let Some(install) = install {
        let bar = Rect::from_min_max(
            pos2(cover.left(), cover.bottom() - m.space(6.0)),
            cover.right_bottom(),
        );
        progress_bar(ui, bar, install.progress as f32);
    } else if updatable {
        badge(
            ui,
            m,
            pos2(cover.left(), cover.bottom()) + m.space(8.0) * vec2(1.0, -1.0),
            "UPDATE",
            AMBER,
        );
    } else if installed {
        badge(
            ui,
            m,
            pos2(cover.left(), cover.bottom()) + m.space(8.0) * vec2(1.0, -1.0),
            "INSTALLED",
            GREEN,
        );
    }
    if focused {
        focus_ring(ui, cover, [m.space(6.0); 4], m);
    }
    let title_rect = Rect::from_min_max(
        pos2(rect.left(), cover.bottom() + m.space(6.0)),
        pos2(rect.right(), rect.bottom()),
    );
    let galley = ui.painter().layout(
        game.title.clone(),
        FontId::proportional(m.caption),
        if focused { TEXT } else { DIM },
        f32::INFINITY,
    );
    ui.painter()
        .with_clip_rect(title_rect)
        .galley(title_rect.left_top(), galley, DIM);
}

/// Paints the current frame of a playing animation and schedules the next.
fn paint_frame(ui: &Ui, playing: &mut Playing, rect: Rect, radius: CornerRadius) {
    let (index, until_next) = playing.animation.frame_at(playing.started.elapsed());
    let texture = playing.textures[index].get_or_insert_with(|| {
        ui.ctx().load_texture(
            format!("{}#{index}", playing.url),
            Arc::clone(&playing.animation.frames[index]),
            egui::TextureOptions::LINEAR,
        )
    });
    paint_texture(
        ui,
        egui::load::SizedTexture::from_handle(texture),
        rect,
        radius,
    );
    if playing.animation.frames.len() > 1 {
        ui.ctx().request_repaint_after(until_next);
    }
}

/// The still cover a tile draws. stillCoverUrl is the static frame of an
/// animated cover; those gifs run to megabytes and only play while focused.
fn tile_cover(game: &Game) -> Option<&str> {
    game.still_cover_url
        .as_deref()
        .or(game.cover_url.as_deref())
}

/// The icon font's glyph for a classification.
fn empty_cover_glyph(classification: GameClassification) -> char {
    use GameClassification as C;
    match classification {
        C::Assets => '\u{eac7}',
        C::Book => '\u{eac8}',
        C::Comic => '\u{eac9}',
        C::Game => '\u{eaca}',
        C::GameMod => '\u{eacb}',
        C::PhysicalGame => '\u{eacd}',
        C::Soundtrack => '\u{eace}',
        C::Tool => '\u{eacf}',
        C::Other | C::Unknown => '\u{eacc}',
    }
}

/// Fills `rect` in place of a cover. A game with no cover art gets its
/// classification's icon; one whose cover is on the way gets the fill alone.
fn paint_empty_cover(
    ui: &Ui,
    game: Option<&Game>,
    rect: Rect,
    radius: CornerRadius,
    fill: Color32,
) {
    ui.painter().rect_filled(rect, radius, fill);
    let Some(game) = game.filter(|g| tile_cover(g).is_none()) else {
        return;
    };
    // The site draws it 120px tall on a 250px cover.
    let font = FontId::new(
        rect.height() * 0.48,
        egui::FontFamily::Name("covers".into()),
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        empty_cover_glyph(game.classification),
        font,
        EMPTY_COVER_ICON,
    );
}

/// Paints the cover cropped to fill `rect`, or returns false while it is
/// still loading or has failed. Covers off screen are not asked for.
fn paint_cover(
    ui: &Ui,
    covers: &CoverLoader,
    url: &str,
    variant: Variant,
    rect: Rect,
    radius: CornerRadius,
) -> bool {
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let Some(texture) = covers.texture(ui.ctx(), url, variant) else {
        return false;
    };
    paint_texture(
        ui,
        egui::load::SizedTexture::from_handle(&texture),
        rect,
        radius,
    );
    true
}

fn paint_texture(ui: &Ui, texture: egui::load::SizedTexture, rect: Rect, radius: CornerRadius) {
    let image_aspect = texture.size.x / texture.size.y;
    let rect_aspect = rect.width() / rect.height();
    let uv = if image_aspect > rect_aspect {
        let visible = rect_aspect / image_aspect;
        let inset = (1.0 - visible) / 2.0;
        Rect::from_min_max(pos2(inset, 0.0), pos2(1.0 - inset, 1.0))
    } else {
        let visible = image_aspect / rect_aspect;
        let inset = (1.0 - visible) / 2.0;
        Rect::from_min_max(pos2(0.0, inset), pos2(1.0, 1.0 - inset))
    };
    egui::Image::new(texture)
        .uv(uv)
        .corner_radius(radius)
        .paint_at(ui, rect);
}

pub fn subtle(ui: &mut Ui, m: &Metrics, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(FontId::proportional(m.body))
            .color(DIM),
    );
}

/// [`subtle`], but elided with an ellipsis where it would otherwise wrap.
pub fn subtle_truncated(ui: &mut Ui, m: &Metrics, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(FontId::proportional(m.body))
                .color(DIM),
        )
        .truncate(),
    );
}

/// The header's battery, shaped like the muOS frontend's: a heavy outline
/// and a fill to the charge in one colour, green on external power and
/// accent when nearly empty.
pub fn battery(ui: &mut Ui, m: &Metrics, reading: crate::battery::Reading) {
    let height = (m.body * 1.6).round();
    let line = (height / 11.0).round().max(1.0);
    let nub = vec2((line * 1.5).round(), (height * 0.45).round());
    let (rect, response) = ui.allocate_exact_size(
        vec2((height * 1.55).round() + nub.x, height),
        Sense::hover(),
    );
    let color = if reading.charging {
        GREEN
    } else if reading.percent <= 15 {
        ACCENT
    } else {
        DIM
    };
    let body = Rect::from_min_max(rect.min, egui::pos2(rect.max.x - nub.x, rect.max.y));
    let painter = ui.painter();
    painter.rect_stroke(
        body,
        CornerRadius::same((line * 2.0) as u8),
        Stroke::new(line, color),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(
        Rect::from_center_size(egui::pos2(rect.max.x - nub.x / 2.0, rect.center().y), nub),
        CornerRadius::same(1),
        color,
    );
    let inner = body.shrink(line * 2.0);
    let filled = (inner.width() * f32::from(reading.percent) / 100.0).max(line);
    painter.rect_filled(
        Rect::from_min_size(inner.min, vec2(filled, inner.height())),
        CornerRadius::same(line as u8),
        color,
    );
    response.on_hover_text(format!("{}%", reading.percent));
}

pub fn offline(ui: &mut Ui, m: &Metrics) {
    ui.label(
        egui::RichText::new("Offline")
            .font(FontId::proportional(m.body))
            .color(AMBER),
    );
}

/// The header's sign that the library is being fetched.
pub fn syncing(ui: &mut Ui, m: &Metrics) {
    ui.add(egui::Spinner::new().size(m.body).color(DIM));
}

/// The page while the library loads: a spinner over the backend's
/// progress line.
pub fn loading(ui: &mut Ui, m: &Metrics, status: &str) {
    let rect = ui.available_rect_before_wrap();
    centered_spinner(ui, m);
    ui.painter().text(
        rect.center() + vec2(0.0, m.space(40.0)),
        egui::Align2::CENTER_TOP,
        status,
        FontId::proportional(m.caption),
        DIM,
    );
}

/// What the sign-in page shows. No QR means the request is over and
/// `failure` says why.
pub struct LoginView {
    pub qr: Option<QrCode>,
    /// Shown under the code; the phone's page asks the user to compare it.
    pub user_code: Option<String>,
    pub failure: Option<String>,
    /// The checkbox under the instructions; sent with the sign-in.
    pub share_device_info: bool,
    /// The checkbox has controller focus.
    pub focused: bool,
}

impl LoginView {
    /// Whether the checkbox is on screen: only while a code is up.
    pub fn has_checkbox(&self) -> bool {
        self.qr.is_some() && self.failure.is_none()
    }
}

/// White modules around a QR code, which scanners need to find it.
const QR_QUIET: usize = 4;

/// The largest whole-point module that fits the code and its margin in
/// `side`. Whole points put the edges on pixels, which a camera needs.
fn qr_module(qr: &QrCode, side: f32) -> f32 {
    (side / (qr.size + 2 * QR_QUIET) as f32).floor().max(1.0)
}

fn qr_side(qr: &QrCode, module: f32) -> f32 {
    module * (qr.size + 2 * QR_QUIET) as f32
}

/// Paints the code on white from `origin`, returning the area it took.
fn paint_qr(painter: &egui::Painter, qr: &QrCode, origin: egui::Pos2, module: f32) -> Rect {
    let side = qr_side(qr, module);
    let code = Rect::from_min_size(origin, vec2(side, side));
    painter.rect_filled(code, CornerRadius::same(module as u8), Color32::WHITE);
    for y in 0..qr.size {
        for x in 0..qr.size {
            if qr.dark(x, y) {
                let min = origin + vec2((x + QR_QUIET) as f32, (y + QR_QUIET) as f32) * module;
                painter.rect_filled(
                    Rect::from_min_size(min, vec2(module, module)),
                    CornerRadius::ZERO,
                    Color32::BLACK,
                );
            }
        }
    }
    code
}

/// The sign-in page: the QR code beside what to do with it.
pub fn login(ui: &mut Ui, m: &Metrics, login: &LoginView, actions: &mut Vec<Action>) {
    let rect = ui.available_rect_before_wrap();
    let painter = ui.painter();
    let code_font = bold(m.title);
    let code_row = ui.fonts_mut(|f| f.row_height(&code_font)) + m.space(12.0);
    let mut left = rect.left();
    if let Some(qr) = &login.qr {
        // Leaves the text a column and a line under the code.
        let side_max = (rect.height() - code_row).min(rect.width() - m.space(220.0));
        let module = qr_module(qr, side_max);
        let side = qr_side(qr, module);
        let origin = pos2(rect.left(), rect.center().y - (side + code_row) / 2.0).round();
        let code = paint_qr(painter, qr, origin, module);
        if let Some(user_code) = &login.user_code {
            painter.text(
                pos2(code.center().x, code.bottom() + m.space(12.0)),
                egui::Align2::CENTER_TOP,
                user_code,
                code_font,
                TEXT,
            );
        }
        left = code.right() + m.space(32.0);
    }

    let width = (rect.right() - left).max(0.0);
    let mut y = if login.qr.is_some() {
        rect.center().y - rect.height() / 2.0 + m.space(20.0)
    } else {
        rect.top() + m.space(20.0)
    };
    let heading = painter.layout("Sign in to itch.io".into(), bold(m.heading), TEXT, width);
    painter.galley(pos2(left, y), heading.clone(), TEXT);
    y += heading.size().y + m.space(16.0);
    let text = if login.qr.is_some() {
        "Scan the code with your phone, or open itch.io/user/oauth/device and \
         enter the code shown. Approve the sign-in when the codes match."
    } else {
        "The sign-in did not finish."
    };
    let body = painter.layout(text.into(), FontId::proportional(m.body), DIM, width);
    painter.galley(pos2(left, y), body.clone(), DIM);
    y += body.size().y + m.space(24.0);
    if let Some(failure) = &login.failure {
        let galley = painter.layout(failure.clone(), FontId::proportional(m.body), ACCENT, width);
        painter.galley(pos2(left, y), galley, ACCENT);
        return;
    }
    let spinner = m.space(18.0);
    spinner_at(
        ui,
        pos2(left + spinner / 2.0, y + spinner / 2.0),
        spinner,
        DIM,
    );
    ui.painter().text(
        pos2(left + spinner + m.space(10.0), y + spinner / 2.0),
        egui::Align2::LEFT_CENTER,
        "Waiting for approval",
        FontId::proportional(m.caption),
        DIM,
    );
    y += spinner + m.space(24.0);

    let icon = m.icon(12.0);
    let galley = ui.painter().layout_no_wrap(
        "Send itch.io my device info".into(),
        FontId::proportional(m.caption),
        TEXT,
    );
    let pad = m.space(4.0);
    let size = vec2(
        icon + m.caption * 0.5 + galley.size().x + pad * 2.0,
        icon.max(galley.size().y) + pad * 2.0,
    );
    let rect = Rect::from_min_size(pos2(left - pad, y - pad), size);
    let response = ui.allocate_rect(rect, Sense::click());
    let icon_rect = Rect::from_min_size(pos2(left, rect.center().y - icon / 2.0), vec2(icon, icon));
    if login.share_device_info {
        checkbox_icon(ui, icon_rect, TEXT);
    } else {
        checkbox_box(ui, icon_rect, TEXT.gamma_multiply(0.5));
    }
    ui.painter().galley(
        pos2(
            icon_rect.right() + m.caption * 0.5,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        TEXT,
    );
    if login.focused {
        focus_ring(ui, rect, [m.space(6.0); 4], m);
    }
    if response.clicked() {
        actions.push(Action::SetShareDeviceInfo(!login.share_device_info));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
}

/// The page when the library could not load at all.
pub fn failed(ui: &mut Ui, m: &Metrics, text: &str) {
    let rect = ui.available_rect_before_wrap();
    let width = rect.width() - 2.0 * m.space(40.0);
    let galley = ui.painter().layout(
        text.to_string(),
        FontId::proportional(m.body),
        ACCENT,
        width.max(0.0),
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, ACCENT);
}

/// A failure with no page of its own, over the bottom of the page.
pub fn notice(ctx: &egui::Context, m: &Metrics, page: Rect, text: &str) {
    let width = (page.width() * 0.8).min(m.space(640.0));
    egui::Area::new(egui::Id::new("notice"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .anchor(
            egui::Align2::CENTER_BOTTOM,
            egui::pos2(page.center().x, page.max.y - m.space(12.0)) - ctx.content_rect().max
                + vec2(ctx.content_rect().width() / 2.0, 0.0),
        )
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(TILE_BG)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0, BORDER))
                .inner_margin(egui::Margin::symmetric(
                    m.space(16.0) as i8,
                    m.space(10.0) as i8,
                ))
                .show(ui, |ui| {
                    ui.set_max_width(width);
                    ui.label(
                        egui::RichText::new(text)
                            .font(FontId::proportional(m.body))
                            .color(ACCENT),
                    );
                });
        });
}

pub fn centered_spinner(ui: &mut Ui, m: &Metrics) {
    let rect = ui.available_rect_before_wrap();
    spinner_at(ui, rect.center(), m.space(32.0), DIM);
}

/// A spinner of `size` centered on `center`.
fn spinner_at(ui: &Ui, center: egui::Pos2, size: f32, color: Color32) {
    egui::Spinner::new()
        .size(size)
        .color(color)
        .paint_at(ui, Rect::from_center_size(center, vec2(size, size)));
}

/// A small label anchored by its bottom-left corner.
fn badge(ui: &Ui, m: &Metrics, bottom_left: egui::Pos2, text: &str, fill: Color32) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: black(m.badge),
            color: BG,
            extra_letter_spacing: m.badge * 0.06,
            ..Default::default()
        },
    );
    let galley = ui.painter().layout_job(job);
    let pad = m.space(6.0) * vec2(1.0, 0.5);
    let size = galley.size() + 2.0 * pad;
    let rect = Rect::from_min_size(bottom_left - vec2(0.0, size.y), size);
    fill_squircle(ui, rect, [m.space(4.0); 4], fill, Stroke::NONE);
    ui.painter().galley(rect.min + pad, galley, BG);
}

/// What the detail page offers for a game, in button order.
pub fn game_buttons(
    game: &Game,
    caves: &[&Cave],
    install: Option<&InstallState>,
    running: bool,
    update: Option<&GameUpdate>,
    online: bool,
) -> Vec<(&'static str, Action)> {
    if running {
        let Some(cave) = caves.first() else {
            return Vec::new();
        };
        return vec![
            ("Back to game", Action::BackToGame),
            (
                "Quit game",
                Action::QuitGame {
                    cave_id: cave.id.clone(),
                },
            ),
        ];
    }
    if let Some(install) = install {
        if install.cancelling {
            return Vec::new();
        }
        if install.error.is_some() {
            return vec![
                ("Retry", Action::RetryInstall { game_id: game.id }),
                ("Dismiss", Action::CancelInstall { game_id: game.id }),
            ];
        }
        return vec![("Cancel", Action::CancelInstall { game_id: game.id })];
    }
    match caves.first() {
        Some(cave) => {
            let mut buttons = vec![(
                "Play",
                Action::Play {
                    cave_id: cave.id.clone(),
                },
            )];
            if let Some(update) = update.filter(|_| online) {
                let label = if update.direct {
                    "Update"
                } else if update.choices.len() > 1 {
                    "Newer uploads"
                } else {
                    "Newer upload"
                };
                buttons.push((
                    label,
                    Action::Update {
                        cave_id: cave.id.clone(),
                    },
                ));
            }
            buttons.push((
                "More",
                Action::GameOptions {
                    cave_id: cave.id.clone(),
                },
            ));
            buttons
        }
        // Butler only installs uploads tagged for this platform, so the
        // button follows the same tags rather than failing on the press.
        None if online && playable_here(game) => {
            vec![("Install", Action::Install { game_id: game.id })]
        }
        None => Vec::new(),
    }
}

/// The game's scanned platforms, the ones this device runs in green.
fn platform_line(ui: &mut Ui, m: &Metrics, words: &[(String, bool)]) {
    let mut job = platform_job(FontId::proportional(m.caption), words);
    job.wrap.max_width = ui.available_width();
    ui.label(job);
}

fn text_format(font: &FontId, color: Color32) -> egui::TextFormat {
    egui::TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    }
}

/// Platform words joined by commas, the ones this device runs in green.
fn platform_job(font: FontId, words: &[(String, bool)]) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for (i, (word, here)) in words.iter().enumerate() {
        if i > 0 {
            job.append(", ", 0.0, text_format(&font, DIM));
        }
        job.append(
            word,
            0.0,
            text_format(&font, if *here { GREEN } else { DIM }),
        );
    }
    job
}

/// Everything the detail page reads while drawing.
#[derive(Clone, Copy)]
pub struct GameView<'a> {
    pub game: &'a Game,
    pub covers: &'a CoverLoader,
    pub caves: &'a [&'a Cave],
    pub install: Option<&'a InstallState>,
    pub running: bool,
    /// When the running game was launched.
    pub running_since: Option<Instant>,
    pub update: Option<&'a GameUpdate>,
    pub online: bool,
    pub focused_button: usize,
    /// Why the last launch failed, shown under the buttons.
    pub failure: Option<&'a LaunchFailure>,
    /// Why the last install failed, shown the same way.
    pub install_failure: Option<&'a str>,
    /// Screenshots and the rest from the game's data.json, once fetched.
    pub info: Option<&'a PageInfo>,
    /// The data.json is being fetched; a placeholder holds its place.
    pub info_loading: bool,
    /// The screenshot with focus, instead of a button.
    pub focused_shot: Option<usize>,
    /// Where to scroll this frame, after focus moved.
    pub scroll: Option<DetailScroll>,
    /// Counts openings of a game page, so each starts scrolled to the top.
    pub visit: u64,
    /// The player's compatibility report, and whether it was of the build
    /// installed now.
    pub reported: Option<(&'a SavedReport, bool)>,
    /// Whether the game is in the library; `None` until that has loaded.
    pub owned: Option<bool>,
}

/// Where the game page scrolls when focus moves between its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailScroll {
    /// Back to the top, for the buttons.
    Top,
    /// The screenshots and what follows them, on entering them.
    Screenshots,
    /// Just enough to show the focused screenshot.
    Shot,
    /// To the bottom, for what is below the screenshots.
    End,
}

/// Where the open game's page is scrolled, eased the way the library's
/// rows are. Kept for one opening of a page.
#[derive(Default)]
pub struct PageScroll {
    scroll: VScroll,
    hscroll: f32,
    hgoal: Option<f32>,
    /// How far the screenshots can scroll, as last laid out.
    hmax: f32,
    /// Where the screenshots were last drawn on screen.
    strip: Option<Rect>,
    touch: Touch,
    /// The Screenshots heading's top and the bottom of the page info,
    /// relative to the page's top, as last laid out.
    heading_top: Option<f32>,
    info_bottom: f32,
}

pub fn game_detail(
    ui: &mut Ui,
    m: &Metrics,
    view: GameView,
    page: &mut PageScroll,
    actions: &mut Vec<Action>,
) {
    let GameView {
        covers,
        focused_button,
        info,
        info_loading,
        focused_shot,
        scroll,
        visit,
        ..
    } = view;
    let shots = info.map_or(0, |info| info.screenshots.len());
    let focused_shot = focused_shot.filter(|&i| i < shots);
    let focused_button = if focused_shot.is_some() {
        usize::MAX
    } else {
        focused_button
    };
    let view_height = ui.available_height();
    let goal = match scroll {
        Some(DetailScroll::Top) => Some(0.0),
        // From the heading down to the last line, as much as fits.
        Some(DetailScroll::Screenshots) => page
            .heading_top
            .map(|top| top.min((page.info_bottom - view_height).max(0.0))),
        Some(DetailScroll::End) => Some(page.scroll.max),
        Some(DetailScroll::Shot) | None => None,
    };
    if let Some(goal) = goal {
        page.scroll.head_to(goal);
    }
    let strip = page.strip.take();
    let page_rect = ui.available_rect_before_wrap();
    let moved = page.touch.step(ui, page_rect, "game-swipe", |pos| {
        strip.is_some_and(|strip| strip.contains(pos)).then_some(0)
    });
    let mut swiped = None;
    match moved {
        Some((1, by, _)) => {
            if drag_scroll(&mut page.scroll.offset, by, page.scroll.max) {
                page.touch.fling = egui::Vec2::ZERO;
            }
            swiped = Some(page.scroll.offset);
        }
        Some((_, by, Some(_))) => {
            if drag_scroll(&mut page.hscroll, by, page.hmax) {
                page.touch.fling = egui::Vec2::ZERO;
            }
            // A goal already at the offset makes `glide` send it as is.
            page.hgoal = Some(page.hscroll);
        }
        _ => {}
    }
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    let area = egui::ScrollArea::vertical()
        .id_salt(("game", visit))
        .auto_shrink([false, false])
        .scroll_source(swipe_source())
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    let (area, sent) = page.scroll.apply(area, swiped, false, None, dt);
    let output = area.show(ui, |ui| {
        ui.push_id(visit, |ui| {
            let page_top = ui.min_rect().top();
            game_summary(
                ui,
                m,
                GameView {
                    focused_button,
                    ..view
                },
                actions,
            );
            page.heading_top = None;
            if let Some(info) = info {
                let heading = page_info(
                    ui,
                    m,
                    PageInfoView {
                        info,
                        covers,
                        focused_shot,
                        scroll,
                    },
                    page,
                    actions,
                );
                page.heading_top = heading.map(|top| top - page_top);
            } else if info_loading {
                page_info_placeholder(ui, m);
            }
            page.info_bottom = ui.min_rect().bottom() - page_top;
        })
    });
    page.scroll.record(ui.ctx(), &output, sent);
    if page.hgoal.is_some() {
        ui.ctx().request_repaint();
    }
}

/// What [`page_info`] draws from.
struct PageInfoView<'a> {
    info: &'a PageInfo,
    covers: &'a CoverLoader,
    focused_shot: Option<usize>,
    scroll: Option<DetailScroll>,
}

/// The cover beside the title, status and buttons.
fn game_summary(ui: &mut Ui, m: &Metrics, view: GameView, actions: &mut Vec<Action>) {
    let GameView {
        game,
        covers,
        caves,
        install,
        running,
        running_since,
        update,
        online,
        focused_button,
        failure,
        install_failure,
        reported,
        owned,
        ..
    } = view;
    let buttons = game_buttons(game, caves, install, running, update, online);
    let width = ui.available_width();
    let cover_width = (width * 0.42).min(m.space(420.0));
    let cover_height = cover_width / COVER_ASPECT;
    let column_gap = m.space(28.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = column_gap;
        let (cover, _) = ui.allocate_exact_size(vec2(cover_width, cover_height), Sense::hover());
        let radius = CornerRadius::same(8);
        let url = tile_cover(game);
        // The tile's thumb stands in until the larger cover is made.
        let painted = url.is_some_and(|url| {
            paint_cover(ui, covers, url, Variant::Detail, cover, radius)
                || paint_cover(ui, covers, url, Variant::Thumb, cover, radius)
        });
        if !painted {
            paint_empty_cover(ui, Some(game), cover, radius, TILE_BG);
        }
        ui.vertical(|ui| {
            ui.set_max_width(width - cover_width - column_gap);
            ui.label(
                egui::RichText::new(&game.title)
                    .font(black(m.title))
                    .color(TEXT),
            );
            if let Some(text) = game.short_text.as_deref().filter(|t| !t.is_empty()) {
                ui.add_space(m.space(4.0));
                ui.label(
                    egui::RichText::new(text)
                        .font(FontId::proportional(m.body))
                        .color(DIM),
                );
            }
            if let Some(words) = scanned_platform_words(game).filter(|w| !w.is_empty()) {
                ui.add_space(m.space(6.0));
                platform_line(ui, m, &words);
            }
            ui.add_space(m.space(12.0));
            match (install, caves.first()) {
                (Some(install), _) => {
                    let line = if let Some(error) = &install.error {
                        format!("Failed: {error}")
                    } else if install.cancelling {
                        "Cancelling".to_string()
                    } else if install.bps > 0.0 {
                        format!(
                            "{}, {:.0}%, {}/s, {} left",
                            install.stage,
                            install.progress * 100.0,
                            human_size(install.bps as i64),
                            human_duration_seconds(install.eta_seconds as i64),
                        )
                    } else {
                        format!("{}, {:.0}%", install.stage, install.progress * 100.0)
                    };
                    ui.label(
                        egui::RichText::new(line)
                            .font(FontId::proportional(m.caption))
                            .color(ACCENT),
                    );
                    ui.add_space(m.space(8.0));
                    let (bar, _) = ui.allocate_exact_size(
                        vec2(ui.available_width().min(m.space(420.0)), progress_height(m)),
                        Sense::hover(),
                    );
                    progress_bar(ui, bar, install.progress as f32);
                }
                (None, Some(_)) if running => {
                    let line = match running_since {
                        Some(since) => format!(
                            "Running for {}",
                            human_duration(since.elapsed().as_secs() as i64)
                        ),
                        None => "Running".to_string(),
                    };
                    ui.label(
                        egui::RichText::new(line)
                            .font(FontId::proportional(m.caption))
                            .color(GREEN),
                    );
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs(30));
                }
                (None, Some(cave)) => {
                    let mut line = String::from("Installed");
                    if let Some(info) = &cave.install_info {
                        line.push_str(&format!(", {}", human_size(info.installed_size)));
                    }
                    if let Some(upload) = &cave.upload {
                        line.push_str(&format!(", {}", upload.name()));
                    }
                    ui.label(
                        egui::RichText::new(line)
                            .font(FontId::proportional(m.caption))
                            .color(GREEN),
                    );
                    if let Some(stats) = &cave.stats
                        && stats.seconds_run > 0
                    {
                        subtle(
                            ui,
                            m,
                            &format!("Played {}", human_duration(stats.seconds_run)),
                        );
                    }
                    if let Some(update) = update {
                        let name = update
                            .choices
                            .first()
                            .and_then(|c| c.upload.as_ref())
                            .map_or("newer version", UploadExt::name);
                        // A direct update is the installed upload, newer.
                        // An indirect one is butler's guess that another
                        // upload took its place, so it gets a quieter line.
                        let (line, color) = if update.direct {
                            (format!("Update available: {name}"), AMBER)
                        } else if update.choices.len() > 1 {
                            (
                                format!(
                                    "{} newer uploads, maybe replacements",
                                    update.choices.len()
                                ),
                                DIM,
                            )
                        } else {
                            (format!("Newer upload, maybe a replacement: {name}"), DIM)
                        };
                        ui.label(
                            egui::RichText::new(line)
                                .font(FontId::proportional(m.caption))
                                .color(color),
                        );
                    }
                }
                (None, None) if !playable_here(game) => {
                    let platforms = platform_names(game);
                    let line = if platforms.is_empty() {
                        "No download for this device".to_string()
                    } else {
                        format!(
                            "No download for this device; available for {}",
                            platforms.join(", ")
                        )
                    };
                    subtle(ui, m, &line);
                }
                (None, None) if online => subtle(ui, m, "Not installed"),
                (None, None) => subtle(ui, m, "Not installed; offline"),
            }
            if install.is_none()
                && caves.is_empty()
                && owned == Some(false)
                && let Some(price) = game_price(game)
            {
                let line = if game.has_demo == Some(true) {
                    format!("Not in your library; {price} on itch.io, demo available")
                } else {
                    format!("Not in your library; {price} on itch.io")
                };
                subtle(ui, m, &line);
            }
            if let Some((saved, current)) = reported {
                let mut line = format!("You reported: {}", saved.rating.label());
                for id in &saved.flags {
                    if let Some(flag) = report::flag(id) {
                        line.push_str(&format!(" \u{b7} {}", flag.label));
                    }
                }
                let color = if current {
                    rating_color(saved.rating)
                } else {
                    line.push_str(" \u{b7} for an older build");
                    DIM
                };
                if !saved.sent {
                    line.push_str(" \u{b7} not sent yet");
                }
                ui.label(
                    egui::RichText::new(line)
                        .font(FontId::proportional(m.caption))
                        .color(color),
                );
            }
            ui.add_space(m.space(20.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.space(12.0);
                // An operation in flight is a readout where the main action
                // was, as in the app; the buttons that remain are secondary.
                if let Some(install) = install.filter(|i| i.error.is_none() && !i.cancelling) {
                    let text = format!("{} {:.0}%", install.stage, install.progress * 100.0);
                    status_readout(ui, m, &text);
                }
                for (index, (label, action)) in buttons.iter().enumerate() {
                    let response = pill(ui, m, label, index == focused_button, index == 0);
                    if takes_focus(&response, pointer_moved(ui), index == focused_button) {
                        actions.push(Action::FocusButton(index));
                    }
                    if response.clicked() {
                        actions.push(action.clone());
                    }
                }
            });
            if let Some(error) = install_failure {
                ui.add_space(m.space(20.0));
                ui.label(
                    egui::RichText::new(format!("Couldn't install: {error}"))
                        .font(bold(m.caption))
                        .color(ACCENT),
                );
            }
            if let Some(failure) = failure {
                ui.add_space(m.space(20.0));
                ui.label(
                    egui::RichText::new(format!("Couldn't launch: {}", failure.message))
                        .font(bold(m.caption))
                        .color(ACCENT),
                );
                if !failure.log.is_empty() {
                    ui.add_space(m.space(6.0));
                    let text = failure.log.join("\n");
                    egui::ScrollArea::vertical()
                        .max_height(m.space(120.0))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(text)
                                    .font(FontId::monospace(m.caption * 0.9))
                                    .color(DIM),
                            );
                        });
                }
            }
        });
    });
}

/// Screenshots, tags and the lines under them, below the top of the page.
/// Returns the top of the Screenshots heading, when there is one.
fn page_info(
    ui: &mut Ui,
    m: &Metrics,
    view: PageInfoView,
    page: &mut PageScroll,
    actions: &mut Vec<Action>,
) -> Option<f32> {
    let PageInfoView {
        info,
        covers,
        focused_shot,
        scroll,
    } = view;
    ui.add_space(m.space(20.0));
    let mut heading = None;
    if !info.screenshots.is_empty() {
        let label = ui.label(
            egui::RichText::new("Screenshots")
                .font(bold(m.section))
                .color(if focused_shot.is_some() { TEXT } else { DIM }),
        );
        ui.add_space(m.space(10.0) - m.ring);
        heading = Some(label.rect.top());
        let strip = Strip {
            urls: &info.screenshots,
            covers,
            focused: focused_shot,
            scroll,
        };
        screenshot_strip(ui, m, strip, page, actions);
        ui.add_space(m.space(10.0) - m.ring);
    }
    if !info.tags.is_empty() {
        tag_chips(ui, m, &info.tags);
        ui.add_space(m.space(8.0));
    }
    for line in [info.authors_line(), info.price_line()]
        .into_iter()
        .flatten()
    {
        ui.label(
            egui::RichText::new(line)
                .font(FontId::proportional(m.body))
                .color(DIM),
        );
        ui.add_space(m.space(2.0));
    }
    // Room below the last line, kept clear of the footer when scrolled to.
    ui.add_space(m.space(12.0));
    heading
}

/// Where the page info will go while it is fetched: the Screenshots
/// heading with a spinner, over empty tiles the size the screenshots take.
fn page_info_placeholder(ui: &mut Ui, m: &Metrics) {
    ui.add_space(m.space(20.0));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = m.space(10.0);
        ui.label(
            egui::RichText::new("Screenshots")
                .font(bold(m.section))
                .color(DIM),
        );
        ui.add(egui::Spinner::new().size(m.space(16.0)).color(DIM));
    });
    ui.add_space(m.space(10.0));
    let height = screenshot_height(m);
    let width = (height * 4.0 / 3.0).round();
    let gap = m.space(12.0);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(row.expand2(vec2(m.ring, 0.0)));
    let mut left = row.left();
    while left < row.right() + m.ring {
        let tile = Rect::from_min_size(pos2(left, row.top()), vec2(width, height));
        painter.rect_filled(tile, CornerRadius::same(m.space(8.0) as u8), TILE_BG);
        left += width + gap;
    }
    ui.add_space(m.space(12.0));
}

/// Height of a screenshot in the strip.
fn screenshot_height(m: &Metrics) -> f32 {
    m.space(196.0)
}

/// What the screenshot strip shows and which one has focus.
struct Strip<'a> {
    urls: &'a [String],
    covers: &'a CoverLoader,
    focused: Option<usize>,
    scroll: Option<DetailScroll>,
}

/// The game's screenshots in a row that scrolls sideways. Only those in
/// view, and the next one along, are loaded.
fn screenshot_strip(
    ui: &mut Ui,
    m: &Metrics,
    strip: Strip<'_>,
    page: &mut PageScroll,
    actions: &mut Vec<Action>,
) {
    let Strip {
        urls,
        covers,
        focused,
        scroll,
    } = strip;
    let height = screenshot_height(m);
    let gap = m.space(12.0);
    let ring = m.ring;
    let radii = [m.space(8.0); 4];
    // Out into the page margin by the ring, so the first screenshot lines
    // up with the cover and its ring is not clipped.
    let mut area = ui.available_rect_before_wrap();
    area.min.x -= ring;
    area.max.x += ring;
    area.max.y = area.min.y + height + 2.0 * ring;
    // Until it loads, a screenshot holds a 4:3 space.
    let widths: Vec<f32> = covers
        .screenshot_sizes(urls)
        .into_iter()
        .map(|size| (height * size.map_or(4.0 / 3.0, |s| s.x / s.y.max(1.0))).round())
        .collect();
    if let Some(index) = focused
        && matches!(scroll, Some(DetailScroll::Screenshots | DetailScroll::Shot))
    {
        // As a library row follows its focused tile: just far enough to
        // show it with a gap either side, measured from where the row is
        // heading so quick presses stack up.
        let left = ring + widths[..index].iter().sum::<f32>() + gap * index as f32;
        let right = left + widths[index];
        let width = area.width();
        let total = widths.iter().sum::<f32>() + gap * (widths.len() - 1) as f32 + 2.0 * ring;
        let mut offset = page.hgoal.unwrap_or(page.hscroll);
        if left - gap < offset {
            offset = left - gap;
        } else if right + gap > offset + width {
            offset = right + gap - width;
        }
        let goal = offset.clamp(0.0, (total - width).max(0.0));
        page.hgoal = Some(goal).filter(|&goal| goal != page.hscroll);
    }
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    let mut strip = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("screenshot-strip")
            .max_rect(area),
    );
    let mut row = egui::ScrollArea::horizontal()
        .id_salt("screenshots")
        .auto_shrink([false, true])
        .scroll_source(swipe_source())
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    let mut sent = None;
    if glide(&mut page.hscroll, &mut page.hgoal, dt) {
        row = row.horizontal_scroll_offset(page.hscroll);
        sent = Some(page.hscroll);
    }
    let output = row.show(&mut strip, |ui| {
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(ring as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let mut previous_shown = false;
                    for (index, url) in urls.iter().enumerate() {
                        let size = vec2(widths[index], height);
                        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                        let shown = ui.is_rect_visible(rect);
                        let texture = if shown {
                            covers.screenshot(ui.ctx(), url)
                        } else {
                            if previous_shown {
                                covers.prefetch_screenshot(ui.ctx(), url);
                            }
                            None
                        };
                        previous_shown = shown;
                        match texture {
                            Some(texture) if shown => paint_texture(
                                ui,
                                egui::load::SizedTexture::from_handle(&texture),
                                rect,
                                CornerRadius::same(radii[0] as u8),
                            ),
                            _ => {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(radii[0] as u8),
                                    TILE_BG,
                                );
                            }
                        }
                        if focused == Some(index) {
                            focus_ring(ui, rect, radii, m);
                        }
                        if response.clicked() {
                            actions.push(Action::ViewScreenshot(index));
                        }
                        response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    }
                });
            });
    });
    page.hscroll = output.state.offset.x;
    if sent.is_some_and(|sent| (sent - output.state.offset.x).abs() > 0.5) {
        page.hgoal = None;
    }
    page.hmax = (output.content_size.x - output.inner_rect.width()).max(0.0);
    page.strip = Some(area);
    // Only the column's own width: the page's layout grows to whatever is
    // allocated, and the ring's room in the margin would shift everything
    // after the strip left.
    ui.advance_cursor_after_rect(area.shrink2(vec2(ring, 0.0)));
}

/// Tags as small outlined chips, wrapping onto as many lines as needed.
fn tag_chips(ui: &mut Ui, m: &Metrics, tags: &[String]) {
    let font = FontId::proportional(m.caption);
    let pad = vec2(m.space(9.0), m.space(3.0));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(m.space(6.0), m.space(6.0));
        for tag in tags {
            let galley = ui.painter().layout_no_wrap(tag.clone(), font.clone(), DIM);
            let size = galley.size() + 2.0 * pad;
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same((size.y / 2.0) as u8),
                Stroke::new(1.0, BORDER),
                egui::StrokeKind::Inside,
            );
            ui.painter().galley(rect.min + pad, galley, DIM);
        }
    });
}

/// The screenshots being looked at full screen.
pub struct ScreenshotView {
    pub urls: Vec<String>,
    pub index: usize,
}

/// One screenshot as large as the page allows, with the way to the others.
pub fn screenshot_viewer(
    ctx: &egui::Context,
    m: &Metrics,
    screen: Rect,
    page: Rect,
    view: &ScreenshotView,
    covers: &CoverLoader,
    actions: &mut Vec<Action>,
) {
    let Some(url) = view.urls.get(view.index) else {
        return;
    };
    egui::Area::new(egui::Id::new("screenshot-viewer"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            // The whole screen takes clicks, so nothing under the viewer
            // can be pressed; outside the screenshot closes it.
            let backdrop = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(page, 0.0, Color32::from_gray(0x0c));
            if backdrop.clicked() {
                actions.push(Action::CloseScreenshot);
            }
            let pad = m.space(12.0);
            let button = m.space(40.0);
            let several = view.urls.len() > 1;
            let side = if several { button + pad } else { 0.0 };
            let room = page.shrink2(vec2(pad + side, pad));
            for neighbour in [view.index.wrapping_sub(1), view.index + 1] {
                if let Some(url) = view.urls.get(neighbour) {
                    covers.prefetch_screenshot(ctx, url);
                }
            }
            let shown = match covers.screenshot(ctx, url) {
                Some(texture) => {
                    let size = texture.size_vec2();
                    let fit = (room.width() / size.x).min(room.height() / size.y);
                    let rect = Rect::from_center_size(room.center(), size * fit);
                    ui.allocate_rect(rect, Sense::click());
                    paint_texture(
                        ui,
                        egui::load::SizedTexture::from_handle(&texture),
                        rect,
                        CornerRadius::same(m.space(6.0) as u8),
                    );
                    rect
                }
                None => {
                    let spinner = m.space(32.0);
                    egui::Spinner::new().size(spinner).color(DIM).paint_at(
                        ui,
                        Rect::from_center_size(room.center(), vec2(spinner, spinner)),
                    );
                    room
                }
            };
            if !several {
                return;
            }
            let inset = m.space(8.0);
            badge(
                ui,
                m,
                shown.left_bottom() + vec2(inset, -inset),
                &format!("{} / {}", view.index + 1, view.urls.len()),
                TEXT,
            );
            let arrows = [
                (page.left() + pad, view.index.checked_sub(1), -1.0),
                (
                    page.right() - pad - button,
                    Some(view.index + 1).filter(|&i| i < view.urls.len()),
                    1.0,
                ),
            ];
            for (left, target, direction) in arrows {
                let Some(target) = target else {
                    continue;
                };
                let rect = Rect::from_min_size(
                    pos2(left, page.center().y - button / 2.0),
                    vec2(button, button),
                );
                let response = ui.allocate_rect(rect, Sense::click());
                round_chevron(ui, m, rect, response.hovered(), direction);
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    actions.push(Action::ViewScreenshot(target));
                }
            }
        });
}

/// A spinner and a bold label, the height of a pill.
fn status_readout(ui: &mut Ui, m: &Metrics, text: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), bold(m.button), TEXT);
    let icon = m.space(22.0);
    let height = galley.size().y.max(m.space(24.0)) + 2.0 * m.space(7.0);
    let size = vec2(
        icon + m.space(12.0) + galley.size().x + m.space(12.0),
        height,
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    spinner_at(
        ui,
        pos2(rect.left() + icon / 2.0, rect.center().y),
        icon,
        ACCENT,
    );
    ui.painter().galley(
        pos2(
            rect.left() + icon + m.space(12.0),
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        TEXT_SOFT,
    );
}

fn pill(ui: &mut Ui, m: &Metrics, label: &str, focused: bool, primary: bool) -> egui::Response {
    pill_with(ui, m, label, focused, primary, false, false)
}

/// `busy` puts a spinner before the label and dims it: the button's work
/// is under way and pressing it again does nothing. `disabled` dims it
/// further with no spinner: nothing can be done here for now, though it
/// still takes focus so the footer can say why.
fn pill_with(
    ui: &mut Ui,
    m: &Metrics,
    label: &str,
    focused: bool,
    primary: bool,
    busy: bool,
    disabled: bool,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), bold(m.button), TEXT);
    let spinner = if busy { m.space(18.0) } else { 0.0 };
    let spinner_gap = if busy { m.space(9.0) } else { 0.0 };
    let content_width = spinner + spinner_gap + galley.size().x;
    let size = vec2(
        content_width + 2.0 * m.space(20.0),
        galley.size().y.max(m.space(24.0)) + 2.0 * m.space(7.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let radii = [m.space(16.0); 4];
    let border = Stroke::new(m.space(1.25).max(1.0), FILTER_BORDER);
    ui.painter().add(egui::Shape::convex_polygon(
        squircle(rect.translate(vec2(0.0, m.space(1.0))), radii),
        SHADOW,
        Stroke::NONE,
    ));
    let color = if primary {
        // The app's .primary: a 10deg gradient a shade darker than the
        // accent, lightening one step on hover; focus does the same.
        let (from, to, edge) = if focused {
            (
                hsl(355.0, 0.5, 0.36),
                hsl(355.0, 0.5, 0.54),
                hsl(355.0, 0.45, 0.62),
            )
        } else {
            (
                hsl(355.0, 0.5, 0.32),
                hsl(355.0, 0.5, 0.48),
                hsl(355.0, 0.4, 0.52),
            )
        };
        gradient_squircle(
            ui,
            rect,
            radii,
            10.0,
            from,
            to,
            Stroke::new(border.width, edge),
        );
        TEXT
    } else {
        let (fill, edge) = if focused {
            (SURFACE_HOVER, BORDER_HOVER)
        } else {
            (SURFACE, BORDER)
        };
        fill_squircle(ui, rect, radii, fill, Stroke::new(border.width, edge));
        if disabled {
            DISABLED
        } else if busy {
            DIM
        } else if focused {
            TEXT
        } else {
            TEXT_SOFT
        }
    };
    if focused {
        focus_ring(ui, rect, radii, m);
    }
    let left = rect.center().x - content_width / 2.0;
    if busy {
        let spinner_rect = Rect::from_center_size(
            pos2(left + spinner / 2.0, rect.center().y),
            vec2(spinner, spinner),
        );
        egui::Spinner::new()
            .size(spinner)
            .color(DIM)
            .paint_at(ui, spinner_rect);
    }
    // Laid out again: a galley's own color wins over the one passed here.
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), bold(m.button), color);
    ui.painter().galley(
        pos2(
            left + spinner + spinner_gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    if busy || disabled {
        response
    } else {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

/// A full-width choice with its name over a line of detail: platforms
/// green where they run here, then the notes. The size sits at the end
/// of the name line so a long platform list cannot push it out.
fn choice_card(
    ui: &mut Ui,
    m: &Metrics,
    label: &str,
    detail: &UploadDetail,
    focused: bool,
) -> egui::Response {
    let pad = vec2(m.space(16.0), m.space(9.0));
    let inner = ui.available_width() - 2.0 * pad.x;
    let name_color = if focused { TEXT } else { TEXT_SOFT };
    let font = FontId::proportional(m.caption);
    let size_text = detail
        .size
        .as_ref()
        .map(|size| ui.painter().layout_no_wrap(size.clone(), font.clone(), DIM));
    let size_gap = m.space(10.0);
    let name_width = size_text
        .as_ref()
        .map_or(inner, |g| inner - g.size().x - size_gap);
    let name = one_line(ui, label, bold(m.button), name_color, name_width);
    let mut job = platform_job(font.clone(), &detail.platforms);
    if detail.platforms.is_empty() {
        job.append("no platforms listed", 0.0, text_format(&font, DIM));
    }
    for note in &detail.notes {
        job.append(" · ", 0.0, text_format(&font, DIM));
        job.append(note, 0.0, text_format(&font, DIM));
    }
    job.wrap.max_width = inner;
    job.wrap.max_rows = 2;
    let info = ui.painter().layout_job(job);
    let gap = m.space(3.0);
    let size = vec2(
        ui.available_width(),
        name.size().y + gap + info.size().y + 2.0 * pad.y,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let radii = [m.space(12.0); 4];
    let border = m.space(1.25).max(1.0);
    let (fill, edge) = if focused {
        (SURFACE_HOVER, BORDER_HOVER)
    } else {
        (SURFACE, BORDER)
    };
    fill_squircle(ui, rect, radii, fill, Stroke::new(border, edge));
    if focused {
        focus_ring(ui, rect, radii, m);
    }
    let top = rect.min + pad;
    let name_height = name.size().y;
    ui.painter().galley(top, name, name_color);
    if let Some(size_text) = size_text {
        let pos = pos2(
            rect.max.x - pad.x - size_text.size().x,
            top.y + name_height - size_text.size().y,
        );
        ui.painter().galley(pos, size_text, DIM);
    }
    ui.painter()
        .galley(top + vec2(0.0, name_height + gap), info, DIM);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A control on the row above a tab's list. Every button and every filter
/// option is one focus stop, numbered left to right across the row.
pub enum ToolbarControl {
    Button {
        label: &'static str,
        /// Its work is under way; drawn with a spinner and inert.
        busy: bool,
        /// Nothing can be done here for now; drawn dimmed and inert.
        disabled: bool,
    },
    /// Joined filter options, each with whether it is on.
    Filters(Vec<(&'static str, bool)>),
}

impl ToolbarControl {
    fn stops(&self) -> usize {
        match self {
            Self::Button { .. } => 1,
            Self::Filters(options) => options.len(),
        }
    }
}

/// The row of controls above a tab's list. `focused` is the stop with
/// controller focus; the response's indices are stops too.
pub fn toolbar(
    ui: &mut Ui,
    m: &Metrics,
    controls: &[ToolbarControl],
    focused: Option<usize>,
) -> ToolbarResponse {
    let mut out = ToolbarResponse {
        clicked: None,
        hovered: None,
        rect: Rect::NOTHING,
    };
    let pointer_moved = pointer_moved(ui);
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = m.space(10.0);
        let mut first = 0;
        for control in controls {
            let local = focused
                .filter(|&f| f >= first && f < first + control.stops())
                .map(|f| f - first);
            match control {
                ToolbarControl::Button {
                    label,
                    busy,
                    disabled,
                } => {
                    let response =
                        pill_with(ui, m, label, local.is_some(), false, *busy, *disabled);
                    if response.hovered() && pointer_moved && local.is_none() {
                        out.hovered = Some(first);
                    }
                    if response.clicked() && !busy && !disabled {
                        out.clicked = Some(first);
                    }
                }
                ToolbarControl::Filters(options) => {
                    let response = filter_group(ui, m, options, local);
                    if let Some(index) = response.hovered {
                        out.hovered = Some(first + index);
                    }
                    if let Some(index) = response.clicked {
                        out.clicked = Some(first + index);
                    }
                }
            }
            first += control.stops();
        }
    });
    out.rect = row.response.rect;
    out
}

/// How tall every progress bar is.
fn progress_height(m: &Metrics) -> f32 {
    m.space(6.0)
}

/// The app's styles.progress: a grey track and an accent fill with
/// diagonal stripes.
fn progress_bar(ui: &Ui, rect: Rect, fraction: f32) {
    let radius = CornerRadius::same((rect.height() / 2.0) as u8);
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::from_rgba_unmultiplied(165, 165, 165, 120),
    );
    let filled = Rect::from_min_size(
        rect.min,
        vec2(rect.width() * fraction.clamp(0.0, 1.0), rect.height()),
    );
    if filled.width() <= 0.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(filled);
    painter.rect_filled(filled, radius, ACCENT);
    painter.rect_filled(filled, radius, Color32::from_white_alpha(0x1a));
    // Stripes at -60deg: each is a parallelogram spanning the bar's height.
    let period = (rect.height() * 2.0).max(8.0);
    let skew = rect.height() / 60f32.to_radians().tan();
    let mut x = filled.left() - skew;
    while x < filled.right() {
        let points = vec![
            pos2(x, filled.bottom()),
            pos2(x + period / 2.0, filled.bottom()),
            pos2(x + period / 2.0 + skew, filled.top()),
            pos2(x + skew, filled.top()),
        ];
        painter.add(egui::Shape::convex_polygon(
            points,
            Color32::from_white_alpha(0x4d),
            Stroke::NONE,
        ));
        x += period;
    }
}

/// A modal question. Keyboard and controller focus go to it while it is
/// up; the mouse can also pick a button. It dims the whole `screen` and centers itself in
/// `page`, the part above the footer, whose hints are drawn over the dim.
/// How dark the screen goes behind an overlay.
const DIM_ALPHA: u8 = 170;

/// Dims the whole screen behind an overlay and takes its clicks, so
/// nothing under it can be pressed. The response says when the dim
/// itself was clicked, for overlays that close on it.
fn backdrop(ctx: &egui::Context, id: &str, screen: Rect, alpha: u8) -> egui::Response {
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(alpha));
            response
        })
        .inner
}

/// Keeps an overlay's layer above its dim. A press on the dim raises it,
/// and egui remembers the order.
fn over(ctx: &egui::Context, dim: &egui::Response, overlay: &egui::Response) {
    ctx.set_sublayer(dim.layer_id, overlay.layer_id);
}

/// A card centered in `page`, the part above the footer, over a dimmed
/// `screen`. `body` draws inside it and is told how tall the card may
/// grow, so what it draws under its heading can scroll within that.
/// A click on the dim goes back, as the Back button does.
fn modal(
    ctx: &egui::Context,
    m: &Metrics,
    screen: Rect,
    page: Rect,
    id: &str,
    actions: &mut Vec<Action>,
    body: impl FnOnce(&mut Ui, &mut Vec<Action>, f32),
) {
    let dim = backdrop(ctx, &format!("{id}-dim"), screen, DIM_ALPHA);
    if dim.clicked() {
        actions.push(Action::Back);
    }
    let width = (page.width() * 0.6).clamp(m.space(320.0), m.space(560.0));
    let margin = m.space(24.0);
    let shown = egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .anchor(
            egui::Align2::CENTER_CENTER,
            page.center() - ctx.content_rect().center(),
        )
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(TILE_BG)
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0, BORDER))
                .inner_margin(margin)
                .show(ui, |ui| {
                    ui.set_width(width);
                    body(ui, actions, page.height() * 0.9 - 2.0 * margin);
                });
        });
    over(ctx, &dim, &shown.response);
    // A centered area and a shrinking list settle over a few frames. A host
    // that redraws only on input would show the first frame's layout, so
    // ask for frames until the dialog holds still.
    let key = egui::Id::new(id).with("rect");
    let rect = shown.response.rect;
    if ctx.data(|d| d.get_temp::<Rect>(key)) != Some(rect) {
        ctx.data_mut(|d| d.insert_temp(key, rect));
        ctx.request_repaint();
    }
}

/// The rest of a modal's content, scrolling inside the `height` the card
/// has left. The scroll bar stays visible whatever the input: on a pad it
/// is the one cue that the dialog goes on below.
fn modal_rest(
    ui: &mut Ui,
    m: &Metrics,
    height: f32,
    salt: impl std::hash::Hash + std::fmt::Debug,
    content: impl FnOnce(&mut Ui),
) {
    let height = height.max(m.space(60.0));
    // An area's ui is bounded by the dialog's size from the previous
    // frame, so a scroll area placed straight in it would only get last
    // frame's leftover and chase its own tail. Hand it the height as its
    // own rect instead.
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, true])
            .max_height(height)
            .scroll_bar_visibility(scroll_bar(ui, true))
            .show(ui, content);
    });
}

/// Whether the pointer moved this frame. A moving pointer takes focus
/// from the keyboard or pad; one resting on a row leaves it alone.
fn pointer_moved(ui: &Ui) -> bool {
    ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO)
}

/// Whether hovering this widget should move focus onto it.
fn takes_focus(response: &egui::Response, pointer_moved: bool, focused: bool) -> bool {
    response.hovered() && pointer_moved && !focused
}

pub fn prompt(
    ctx: &egui::Context,
    m: &Metrics,
    screen: Rect,
    page: Rect,
    prompt: &Prompt,
    actions: &mut Vec<Action>,
) {
    modal(
        ctx,
        m,
        screen,
        page,
        "prompt",
        actions,
        |ui, actions, budget| {
            // The dialog never outgrows the screen: under the title, the body
            // and the choices scroll together inside what is left of it.
            let top = ui.cursor().top();
            ui.label(
                egui::RichText::new(&prompt.title)
                    .font(bold(m.dialog))
                    .color(TEXT),
            );
            ui.add_space(m.space(10.0));
            let moved = pointer_moved(ui);
            let rest = budget - (ui.cursor().top() - top);
            modal_rest(ui, m, rest, "content", |ui| {
                if let Some((line, fraction)) = &prompt.progress {
                    ui.label(
                        egui::RichText::new(line)
                            .font(FontId::proportional(m.caption))
                            .color(ACCENT),
                    );
                    ui.add_space(m.space(8.0));
                    let (bar, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), progress_height(m)),
                        Sense::hover(),
                    );
                    progress_bar(ui, bar, *fraction);
                    ui.add_space(m.space(14.0));
                }
                if !prompt.body.is_empty() {
                    ui.label(
                        egui::RichText::new(&prompt.body)
                            .font(FontId::proportional(m.caption))
                            .color(DIM),
                    );
                    ui.add_space(m.space(18.0));
                }
                // Room for the focus ring, painted outside the pill.
                ui.add_space(m.ring);
                let choices = |ui: &mut Ui| {
                    ui.spacing_mut().item_spacing = m.space(1.0) * vec2(12.0, 10.0);
                    for (index, label) in prompt.choices.iter().enumerate() {
                        let focused = index == prompt.focus;
                        let primary = prompt.primary == Some(index);
                        let response = match prompt.details.get(index) {
                            Some(detail) => choice_card(ui, m, label, detail, focused),
                            None => pill(ui, m, label, focused, primary),
                        };
                        if focused {
                            ui.scroll_to_rect(response.rect.expand(m.ring), None);
                        }
                        if takes_focus(&response, moved, focused) {
                            actions.push(Action::PromptFocus(index));
                        }
                        if response.clicked() {
                            actions.push(Action::Answer {
                                prompt: prompt.id,
                                choice: Some(index),
                            });
                        }
                    }
                };
                if prompt.stacked {
                    ui.vertical(choices);
                } else {
                    ui.horizontal_wrapped(choices);
                }
                ui.add_space(m.ring);
            });
        },
    );
}

/// How a game runs here, as the player reports it: a rating, then what
/// went wrong.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportView {
    pub game: String,
    /// The screenshot script's stand-in, which is never sent.
    pub sample: bool,
    /// The report as it will be sent; its rating follows focus until one
    /// is picked.
    pub draft: Report,
    /// A rating is picked and the second step shows.
    pub picked: bool,
    /// On the ratings, an index into [`Rating::ALL`]. After, an index into
    /// [`report::flags`] while the rating asks for them, then Send, then
    /// Cancel.
    pub focus: usize,
}

/// What a [`ReportView`] row does when activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportRow {
    Rating(Rating),
    Flag(&'static str),
    Send,
    Cancel,
}

impl ReportView {
    pub fn new(game: String, draft: Report) -> Self {
        let focus = Rating::ALL
            .iter()
            .position(|r| *r == draft.rating)
            .unwrap_or(0);
        Self {
            game,
            sample: false,
            draft,
            picked: false,
            focus,
        }
    }

    fn flag_rows(&self) -> usize {
        if self.draft.rating.asks_flags() {
            report::flags().count()
        } else {
            0
        }
    }

    pub fn rows(&self) -> usize {
        if self.picked {
            self.flag_rows() + 2
        } else {
            Rating::ALL.len()
        }
    }

    pub fn row(&self, index: usize) -> Option<ReportRow> {
        if !self.picked {
            return Rating::ALL.get(index).copied().map(ReportRow::Rating);
        }
        let flags = self.flag_rows();
        match index {
            i if i < flags => report::flags().nth(i).map(|(_, f)| ReportRow::Flag(f.id)),
            i if i == flags => Some(ReportRow::Send),
            i if i == flags + 1 => Some(ReportRow::Cancel),
            _ => None,
        }
    }

    pub fn focused(&self) -> Option<ReportRow> {
        self.row(self.focus)
    }

    /// Moves focus: up and down through the rows, left and right between
    /// flag groups, and between Send and Cancel.
    pub fn step(&mut self, direction: Direction) {
        let last = self.rows().saturating_sub(1);
        let flags = self.flag_rows();
        let group_of = |i: usize| report::flags().nth(i).map(|(g, _)| g);
        self.focus = match direction {
            Direction::Up | Direction::Down => wrap_step(self.focus, last + 1, direction),
            Direction::Left | Direction::Right if self.picked && self.focus < flags => {
                let group = group_of(self.focus).unwrap_or(0);
                let target = if direction == Direction::Right {
                    group + 1
                } else {
                    group.saturating_sub(1)
                };
                match (0..flags).find(|&i| group_of(i) == Some(target)) {
                    Some(first) => first,
                    // Right from the last group reaches Send.
                    None if direction == Direction::Right => flags,
                    None => self.focus,
                }
            }
            Direction::Left if self.picked && self.focus == flags + 1 => flags,
            Direction::Right if self.picked && self.focus == flags => flags + 1,
            Direction::Home | Direction::PageUp | Direction::Top => 0,
            Direction::End | Direction::PageDown | Direction::Bottom => last,
            _ => self.focus,
        };
        if !self.picked {
            self.draft.rating = Rating::ALL[self.focus];
        }
    }

    /// Takes the focused rating and moves on to what went wrong, or
    /// straight to Send when the rating asks nothing more.
    pub fn pick(&mut self) {
        self.draft.rating = Rating::ALL[self.focus.min(Rating::ALL.len() - 1)];
        self.picked = true;
        self.focus = 0;
    }

    /// Back to the ratings, keeping the flags checked so far.
    pub fn unpick(&mut self) {
        self.picked = false;
        self.focus = Rating::ALL
            .iter()
            .position(|r| *r == self.draft.rating)
            .unwrap_or(0);
    }

    pub fn toggle(&mut self, flag: &'static str) {
        match self.draft.flags.iter().position(|f| *f == flag) {
            Some(index) => {
                self.draft.flags.remove(index);
            }
            None => self.draft.flags.push(flag),
        }
    }

    /// The report to send: flags only for a rating that asks for them,
    /// in screen order.
    pub fn finish(&self) -> Report {
        let mut report = self.draft.clone();
        report.flags = if report.rating.asks_flags() {
            report::flags()
                .map(|(_, f)| f.id)
                .filter(|id| self.draft.flags.contains(id))
                .collect()
        } else {
            Vec::new()
        };
        report
    }
}

pub fn report(
    ctx: &egui::Context,
    m: &Metrics,
    screen: Rect,
    page: Rect,
    view: &ReportView,
    actions: &mut Vec<Action>,
) {
    modal(
        ctx,
        m,
        screen,
        page,
        "report",
        actions,
        |ui, actions, budget| {
            let top = ui.cursor().top();
            let title = if view.picked {
                view.draft.rating.label()
            } else {
                "How did it run?"
            };
            ui.label(egui::RichText::new(title).font(bold(m.dialog)).color(TEXT));
            ui.add_space(m.space(4.0));
            let subtitle = if view.picked && view.draft.rating.asks_flags() {
                "What went wrong?"
            } else {
                view.game.as_str()
            };
            subtle_truncated(ui, m, subtitle);
            ui.add_space(m.space(10.0));
            // The note stays in view under the scrolling rows.
            let note = "Includes device details and the game's error output.";
            let note_height = m.caption + m.space(14.0);
            let rest = budget - (ui.cursor().top() - top) - note_height;
            let moved = pointer_moved(ui);
            let mut row_response = |response: egui::Response, index: usize| {
                if takes_focus(&response, moved, index == view.focus) {
                    actions.push(Action::ReportFocus(index));
                }
                if response.clicked() {
                    actions.push(Action::ReportFocus(index));
                    actions.push(Action::Activate);
                }
            };
            modal_rest(ui, m, rest, ("report", view.picked), |ui| {
                ui.add_space(m.ring);
                if !view.picked {
                    ui.spacing_mut().item_spacing = m.space(1.0) * vec2(12.0, 10.0);
                    for (index, rating) in Rating::ALL.iter().enumerate() {
                        let focused = index == view.focus;
                        let response = ui
                            .horizontal(|ui| {
                                ui.add_space(m.ring);
                                pill(ui, m, rating.label(), focused, false)
                            })
                            .inner;
                        if focused {
                            ui.scroll_to_rect(response.rect.expand(m.ring), None);
                        }
                        row_response(response, index);
                    }
                } else {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut index = 0;
                    if view.draft.rating.asks_flags() {
                        for group in report::FLAG_GROUPS {
                            group_heading(ui, m, group.label);
                            for flag in group.flags {
                                let checked = view.draft.flags.contains(&flag.id);
                                let response = check_row(
                                    ui,
                                    m,
                                    ("flag", index),
                                    flag.label,
                                    checked,
                                    index == view.focus,
                                );
                                row_response(response, index);
                                index += 1;
                            }
                        }
                        ui.add_space(m.space(16.0));
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = m.space(12.0);
                        ui.add_space(m.ring);
                        for (offset, label) in ["Send", "Cancel"].iter().enumerate() {
                            let row = index + offset;
                            let focused = row == view.focus;
                            let response = pill(ui, m, label, focused, offset == 0);
                            if focused {
                                ui.scroll_to_rect(response.rect.expand(m.ring), None);
                            }
                            row_response(response, row);
                        }
                    });
                }
                ui.add_space(m.ring);
            });
            ui.add_space(m.space(10.0));
            ui.label(
                egui::RichText::new(note)
                    .font(FontId::proportional(m.caption))
                    .color(DIM),
            );
        },
    );
}

/// A game's page as a QR code, to open on a phone.
pub struct QrView {
    pub game_id: i64,
    title: String,
    /// The address under the code, without its scheme.
    address: String,
    code: QrCode,
}

impl QrView {
    pub fn new(game: &Game) -> Option<QrView> {
        let code = QrCode::encode(&game.url)?;
        let address = game.url.trim_start_matches("https://");
        Some(QrView {
            game_id: game.id,
            title: game.title.clone(),
            address: address.trim_start_matches("http://").to_string(),
            code,
        })
    }
}

/// One row of text, cut short with an ellipsis past `width`.
fn one_line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, width);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// The QR code dialog: the game's title, its page as a code, and the
/// address under it. Like `prompt`, it dims `screen` and centers in `page`.
pub fn qr(
    ctx: &egui::Context,
    m: &Metrics,
    screen: Rect,
    page: Rect,
    view: &QrView,
    actions: &mut Vec<Action>,
) {
    egui::Area::new(egui::Id::new("qr"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            let dim = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(170));
            let pad = m.space(20.0);
            let gap = m.space(12.0);
            let max_inner = (page.width() * 0.9 - 2.0 * pad).max(0.0);
            let title = one_line(ui, &view.title, bold(m.dialog), TEXT, max_inner);
            let address = one_line(
                ui,
                &view.address,
                FontId::proportional(m.caption),
                DIM,
                max_inner,
            );
            let text_height = title.size().y + address.size().y + 2.0 * gap;
            let side_max = (page.height() * 0.92 - 2.0 * pad - text_height).min(max_inner);
            let module = qr_module(&view.code, side_max);
            let side = qr_side(&view.code, module);
            let inner = side.max(title.size().x).max(address.size().x);
            let size = vec2(inner + 2.0 * pad, side + text_height + 2.0 * pad);
            let card = Rect::from_min_size((page.center() - size / 2.0).round(), size);
            // Clicks on the card stay on it; the dim around it closes.
            ui.allocate_rect(card, Sense::click());
            if dim.clicked() {
                actions.push(Action::HideQr);
            }
            let painter = ui.painter();
            fill_squircle(
                ui,
                card,
                [m.space(14.0); 4],
                TILE_BG,
                Stroke::new(1.0, BORDER),
            );
            let mut y = card.top() + pad;
            painter.galley(
                pos2(card.center().x - title.size().x / 2.0, y),
                title.clone(),
                TEXT,
            );
            y += title.size().y + gap;
            paint_qr(
                painter,
                &view.code,
                pos2(card.center().x - side / 2.0, y).round(),
                module,
            );
            y += side + gap;
            painter.galley(
                pos2(card.center().x - address.size().x / 2.0, y),
                address,
                DIM,
            );
        });
}

/// The pointer's way to the QR code, beside the back button.
pub fn qr_button(ui: &mut Ui, m: &Metrics) -> egui::Response {
    let (rect, response) = header_button(ui, m);
    let size = rect.width();
    let (fill, edge) = if response.hovered() {
        (SURFACE_HOVER, BORDER_HOVER)
    } else {
        (SURFACE, BORDER)
    };
    ui.painter().circle(
        rect.center(),
        size / 2.0,
        fill,
        Stroke::new(m.space(1.25).max(1.0), edge),
    );
    // Three finder squares and a dot: a QR code's corners.
    let cell = m.space(6.0);
    let icon = Rect::from_center_size(rect.center(), vec2(2.5 * cell, 2.5 * cell));
    let stroke = Stroke::new(m.space(1.5).max(1.0), TEXT);
    for corner in [
        icon.left_top(),
        icon.right_top() - vec2(cell, 0.0),
        icon.left_bottom() - vec2(0.0, cell),
    ] {
        let square = Rect::from_min_size(corner, vec2(cell, cell));
        ui.painter()
            .rect_stroke(square, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
    }
    ui.painter().rect_filled(
        Rect::from_min_size(
            icon.right_bottom() - vec2(cell, cell) * 0.6,
            vec2(cell, cell) * 0.6,
        ),
        CornerRadius::ZERO,
        TEXT,
    );
    response
        .on_hover_text("QR code")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The Playable types page: Everything, then a checkbox for each type
/// under its group's heading. `row` is the focused one, 0 for Everything.
pub fn playable_types(
    ui: &mut Ui,
    m: &Metrics,
    types: &[PlayableType],
    hidden: &[String],
    row: usize,
    actions: &mut Vec<Action>,
) {
    let note = "Playable here shows games of the checked types.";
    list_page(ui, m, "Playable types", Some(note), |ui, moved| {
        let all_on = types.iter().all(|t| !hidden.contains(&t.id));
        let mut group = None;
        let rows = std::iter::once(("Everything", all_on, None)).chain(
            types
                .iter()
                .map(|t| (t.label.as_str(), !hidden.contains(&t.id), Some(t))),
        );
        for (index, (label, checked, kind)) in rows.enumerate() {
            if let Some(kind) = kind
                && group != Some(kind.group)
            {
                group = Some(kind.group);
                group_heading(ui, m, kind.group.label());
            }
            let response = check_row(ui, m, ("type", index), label, checked, index == row);
            if takes_focus(&response, moved, index == row) {
                actions.push(Action::FocusTypeRow(index));
            }
            if response.clicked() {
                actions.push(Action::FocusTypeRow(index));
                actions.push(Action::Activate);
            }
        }
    });
}

/// A page of rows under a heading. The rows scroll, reaching a ring's
/// width into the margins so focus rings paint uncut; `rows` is told
/// whether the pointer moved this frame.
fn list_page(
    ui: &mut Ui,
    m: &Metrics,
    title: &str,
    note: Option<&str>,
    rows: impl FnOnce(&mut Ui, bool),
) {
    ui.label(egui::RichText::new(title).font(bold(m.heading)).color(TEXT));
    if let Some(note) = note {
        ui.add_space(m.space(4.0));
        subtle(ui, m, note);
    }
    ui.add_space(m.space(10.0));
    let rect = ui.available_rect_before_wrap().expand2(vec2(m.ring, 0.0));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let moved = pointer_moved(ui);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(scroll_bar(ui, false))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(m.ring);
            rows(ui, moved);
            ui.add_space(m.ring);
        });
}

/// A small heading above a group of rows on a list page.
fn group_heading(ui: &mut Ui, m: &Metrics, label: &str) {
    ui.add_space(m.space(10.0));
    ui.horizontal(|ui| {
        ui.add_space(m.ring + m.space(8.0));
        ui.label(egui::RichText::new(label).font(bold(m.caption)).color(DIM));
    });
    ui.add_space(m.space(4.0));
}

/// A row on a list page that takes focus, scrolled into view when
/// focused. Leaves room for the focus ring on either side.
fn list_row(
    ui: &mut Ui,
    m: &Metrics,
    id: impl std::hash::Hash + std::fmt::Debug,
    focused: bool,
) -> (Rect, egui::Response) {
    let width = ui.available_width() - 2.0 * m.ring;
    let height = m.space(32.0);
    let (outer, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height + m.space(2.0)),
        Sense::hover(),
    );
    let rect = Rect::from_min_size(
        pos2(outer.left() + m.ring, outer.top()),
        vec2(width.min(m.space(420.0)), height),
    );
    let response = ui.interact(rect, ui.id().with(id), Sense::click());
    if focused || response.hovered() {
        fill_squircle(ui, rect, [m.space(6.0); 4], TILE_HOVER, Stroke::NONE);
    }
    if focused {
        focus_ring(ui, rect, [m.space(6.0); 4], m);
        ui.scroll_to_rect(rect.expand(m.ring), None);
    }
    (rect, response)
}

/// A checkbox and its label on a [`list_row`].
fn check_row(
    ui: &mut Ui,
    m: &Metrics,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    checked: bool,
    focused: bool,
) -> egui::Response {
    let (rect, response) = list_row(ui, m, id, focused);
    let icon = m.icon(14.0);
    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + m.space(8.0), rect.center().y - icon / 2.0),
        vec2(icon, icon),
    );
    if checked {
        checkbox_icon(ui, icon_rect, TEXT);
    } else {
        checkbox_box(ui, icon_rect, TEXT.gamma_multiply(0.5));
    }
    ui.painter().text(
        pos2(icon_rect.right() + m.space(10.0), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(m.body),
        if checked { TEXT } else { DIM },
    );
    response
}

/// A label with a chevron on a [`list_row`], for a row that opens
/// another page.
fn link_row(
    ui: &mut Ui,
    m: &Metrics,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    focused: bool,
) -> egui::Response {
    let (rect, response) = list_row(ui, m, id, focused);
    ui.painter().text(
        pos2(rect.left() + m.space(8.0), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(m.body),
        TEXT,
    );
    chevron(
        ui.painter(),
        pos2(rect.right() - m.space(14.0), rect.center().y),
        m.space(5.0),
        1.0,
        Stroke::new(m.space(2.0).max(1.5), DIM),
    );
    response
}

/// One row of the Settings page.
pub struct SettingRow {
    pub group: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
}

pub enum SettingKind {
    /// On or off; A sends `action`.
    Toggle { on: bool, action: Action },
    /// Opens another page.
    Link(Page),
}

/// The Settings page: the rows under their group headings, then the
/// About lines. `row` is the focused row.
pub fn settings(
    ui: &mut Ui,
    m: &Metrics,
    rows: &[SettingRow],
    about: &[(&str, String)],
    row: usize,
    actions: &mut Vec<Action>,
) {
    list_page(ui, m, "Settings", None, |ui, moved| {
        let mut group = None;
        for (index, setting) in rows.iter().enumerate() {
            if group != Some(setting.group) {
                group = Some(setting.group);
                group_heading(ui, m, setting.group);
            }
            let focused = index == row;
            let id = ("setting", index);
            let response = match &setting.kind {
                SettingKind::Toggle { on, .. } => check_row(ui, m, id, setting.label, *on, focused),
                SettingKind::Link(_) => link_row(ui, m, id, setting.label, focused),
            };
            if takes_focus(&response, moved, focused) {
                actions.push(Action::FocusSettingsRow(index));
            }
            if response.clicked() {
                actions.push(Action::FocusSettingsRow(index));
                actions.push(Action::Activate);
            }
        }
        if !about.is_empty() {
            group_heading(ui, m, "About");
            for (label, value) in about {
                let (rect, _) = ui
                    .allocate_exact_size(vec2(ui.available_width(), m.space(28.0)), Sense::hover());
                let left = rect.left() + m.ring + m.space(8.0);
                ui.painter().text(
                    pos2(left, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(m.body),
                    DIM,
                );
                ui.painter().text(
                    pos2(left + m.space(72.0), rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    value,
                    FontId::proportional(m.body),
                    TEXT,
                );
            }
        }
    });
}

/// How far the drawer has slid in, 0 to 1, animating toward `open`.
fn drawer_open(ctx: &egui::Context, open: bool) -> f32 {
    ctx.animate_bool_with_time(egui::Id::new("drawer-open"), open, 0.15)
}

fn drawer_width(m: &Metrics, screen: Rect) -> f32 {
    (screen.width() * 0.34).clamp(m.space(200.0), m.space(320.0))
}

/// One row of the menu drawer.
pub struct MenuItem {
    pub label: String,
    pub action: Action,
    /// Its work is under way; drawn with a spinner.
    pub busy: bool,
    /// Nothing can be done here for now; drawn dimmed.
    pub disabled: bool,
}

/// The menu drawer: a list down the left edge over a dimmed page, sliding
/// in and out. `focus` is `None` while it is closed, when this only draws
/// the tail of the closing animation.
pub fn drawer(
    ctx: &egui::Context,
    m: &Metrics,
    screen: Rect,
    items: &[MenuItem],
    focus: Option<usize>,
    butler_version: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let open = drawer_open(ctx, focus.is_some());
    if open <= 0.0 {
        return;
    }
    let width = drawer_width(m, screen);
    let dim = backdrop(ctx, "drawer-dim", screen, (DIM_ALPHA as f32 * open) as u8);
    if dim.clicked() && focus.is_some() {
        actions.push(Action::Back);
    }
    let panel = Rect::from_min_size(
        egui::pos2(screen.min.x - width * (1.0 - open), screen.min.y),
        vec2(width, screen.height()),
    );
    let shown = egui::Area::new(egui::Id::new("drawer"))
        .order(egui::Order::Foreground)
        .fixed_pos(panel.min)
        .show(ctx, |ui| {
            ui.painter().rect_filled(panel, 0.0, TILE_BG);
            ui.painter()
                .vline(panel.max.x, panel.y_range(), Stroke::new(1.0, BORDER));
            let pad = m.space(16.0);
            let mut cursor = panel.min.y + m.header_height;
            let row_height = m.space(32.0);
            for (index, item) in items.iter().enumerate() {
                let row =
                    Rect::from_min_size(egui::pos2(panel.min.x, cursor), vec2(width, row_height));
                let response = ui.allocate_rect(row, Sense::click());
                let focused = focus == Some(index);
                if takes_focus(&response, pointer_moved(ui), focused) {
                    actions.push(Action::MenuFocus(index));
                }
                if focused {
                    ui.painter().rect_filled(row, 0.0, TILE_HOVER);
                    ui.painter().rect_filled(
                        Rect::from_min_size(row.min, vec2(m.space(4.0), row_height)),
                        0.0,
                        ACCENT,
                    );
                }
                let color = match (item.disabled, focused) {
                    (true, true) => DIM,
                    (true, false) => DISABLED,
                    (false, true) => TEXT,
                    (false, false) => DIM,
                };
                let text = ui.painter().text(
                    egui::pos2(row.min.x + pad + m.space(4.0), row.center().y),
                    egui::Align2::LEFT_CENTER,
                    &item.label,
                    bold(m.button),
                    color,
                );
                if item.busy {
                    let size = m.space(18.0);
                    let spinner = Rect::from_center_size(
                        egui::pos2(text.right() + m.space(9.0) + size / 2.0, row.center().y),
                        vec2(size, size),
                    );
                    egui::Spinner::new()
                        .size(size)
                        .color(DIM)
                        .paint_at(ui, spinner);
                }
                // A click is a pick, as Confirm is, so the same rows keep
                // the drawer open.
                if response.clicked() {
                    actions.push(Action::MenuFocus(index));
                    actions.push(Action::Activate);
                }
                cursor += row_height;
            }
            let version = Rect::from_min_max(
                egui::pos2(panel.min.x + pad, cursor),
                egui::pos2(panel.max.x - pad, panel.max.y - m.footer_height - pad),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(version)
                    .layout(egui::Layout::bottom_up(egui::Align::Min)),
            );
            let caption = |text: String| {
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(FontId::proportional(m.caption))
                        .color(DIM),
                )
                .truncate()
            };
            // Bottom-up: butler goes in first so zitch ends up above it.
            if let Some(butler) = butler_version {
                let butler = butler.strip_prefix('v').unwrap_or(butler);
                child.add(caption(format!("butler {butler}")));
            }
            child.add(caption(
                concat!("zitch ", env!("ZITCH_VERSION")).to_string(),
            ));
        });
    over(ctx, &dim, &shown.response);
}

/// Covers everything with one line while the app hands the screen to a
/// game or shuts down, so the last frame drawn says what is happening.
/// `hint` is a smaller line under it.
pub fn curtain(ctx: &egui::Context, m: &Metrics, screen: Rect, text: &str, hint: Option<&str>) {
    egui::Area::new(egui::Id::new("curtain"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(200));
            ui.painter().text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                text,
                bold(m.dialog),
                TEXT,
            );
            if let Some(hint) = hint {
                ui.painter().text(
                    screen.center() + vec2(0.0, m.dialog * 1.6),
                    egui::Align2::CENTER_CENTER,
                    hint,
                    FontId::proportional(m.caption),
                    DIM,
                );
            }
        });
}

/// The hint bar along the bottom: a glyph and a word for each thing the
/// current page lets the user do.
/// `raised` paints the hints above any modal's dim, so they stay readable
/// while a dialog names them; the bar's own fill stays under it. With the
/// `drawer` open they line up against the right edge, clear of it.
pub fn footer(
    ui: &mut Ui,
    m: &Metrics,
    glyphs: &Glyphs,
    mode: InputMode,
    hints: &[(Vec<Glyph>, String)],
    raised: bool,
    drawer: bool,
) {
    egui::Panel::bottom("footer")
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(BG)
                .inner_margin(egui::Margin::symmetric(m.margin as i8, m.footer_pad as i8)),
        )
        .show_separator_line(false)
        .show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            // The hints slide up from under the screen as the intro ends.
            let entered = crate::intro::entered(ui.ctx(), 120.0, 220.0);
            let drop = vec2(0.0, (1.0 - entered) * m.space(44.0));
            let mut builder = egui::UiBuilder::new().max_rect(rect.translate(drop));
            if raised {
                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("footer-hints"));
                builder = builder.layer_id(layer);
            }
            let mut child = ui.new_child(builder);
            footer_hints(&mut child, m, glyphs, mode, hints, raised && drawer);
            ui.allocate_rect(child.min_rect().translate(-drop), Sense::hover());
        });
}

/// Right alignment packs the hints against the far edge; they still read
/// left to right.
fn footer_hints(
    ui: &mut Ui,
    m: &Metrics,
    glyphs: &Glyphs,
    mode: InputMode,
    hints: &[(Vec<Glyph>, String)],
    right_aligned: bool,
) {
    let glyph = |ui: &mut Ui, glyph: Glyph| {
        if let Some(texture) = glyphs.get(mode, glyph) {
            let size = m.icon(22.0);
            ui.add(
                egui::Image::new(egui::load::SizedTexture::from_handle(texture))
                    .fit_to_exact_size(vec2(size, size)),
            );
        }
    };
    let label = |ui: &mut Ui, label: &str| {
        ui.label(
            egui::RichText::new(label)
                .font(FontId::proportional(m.caption))
                .color(DIM),
        );
    };
    let layout = if right_aligned {
        egui::Layout::right_to_left(egui::Align::Center)
    } else {
        egui::Layout::left_to_right(egui::Align::Center)
    };
    ui.with_layout(layout, |ui| {
        ui.spacing_mut().item_spacing.x = m.space(8.0);
        if right_aligned {
            // Laid from the right, so the last hint goes first and each
            // hint's label before its glyphs.
            for (keys, text) in hints.iter().rev() {
                label(ui, text);
                for key in keys.iter().rev() {
                    glyph(ui, *key);
                }
                ui.add_space(m.space(14.0));
            }
        } else {
            for (keys, text) in hints {
                for key in keys {
                    glyph(ui, *key);
                }
                label(ui, text);
                ui.add_space(m.space(14.0));
            }
        }
    });
}

/// The place of a round button in the header: as tall as the tab strip,
/// so the header keeps its height, and pressed from a little around it,
/// for a fingertip.
fn header_button(ui: &mut Ui, m: &Metrics) -> (Rect, egui::Response) {
    let size = tab_strip_height(ui, m);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let response = ui.interact(rect.expand(m.space(4.0)), id, Sense::click());
    (rect, response)
}

/// A round back button with a painted chevron.
pub fn back_button(ui: &mut Ui, m: &Metrics) -> egui::Response {
    let (rect, response) = header_button(ui, m);
    round_chevron(ui, m, rect, response.hovered(), -1.0);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A chevron centered on `c`, `arm` tall above and below it, pointing
/// left for a negative `direction`, right for a positive one.
fn chevron(painter: &egui::Painter, c: egui::Pos2, arm: f32, direction: f32, stroke: Stroke) {
    let back = -direction.signum() * arm * 0.5;
    let points = vec![
        pos2(c.x + back, c.y - arm),
        pos2(c.x - back, c.y),
        pos2(c.x + back, c.y + arm),
    ];
    painter.add(egui::Shape::line(points, stroke));
}

/// A round button filling `rect` with a chevron pointing left for a
/// negative `direction`, right for a positive one.
fn round_chevron(ui: &Ui, m: &Metrics, rect: Rect, hovered: bool, direction: f32) {
    let (fill, edge) = if hovered {
        (SURFACE_HOVER, BORDER_HOVER)
    } else {
        (SURFACE, BORDER)
    };
    ui.painter().circle(
        rect.center(),
        rect.width() / 2.0,
        fill,
        Stroke::new(m.space(1.25).max(1.0), edge),
    );
    chevron(
        ui.painter(),
        rect.center(),
        m.space(7.0),
        direction,
        Stroke::new(3.0, TEXT),
    );
}

/// What the pointer did to a group of toolbar controls this frame.
pub struct ToolbarResponse {
    pub clicked: Option<usize>,
    /// The control the pointer moved onto.
    pub hovered: Option<usize>,
    /// The row the controls took up.
    pub rect: Rect,
}

/// A joined group of filter options. `focused` is the option with
/// controller focus.
fn filter_group(
    ui: &mut Ui,
    m: &Metrics,
    options: &[(&str, bool)],
    focused: Option<usize>,
) -> ToolbarResponse {
    let mut out = ToolbarResponse {
        clicked: None,
        hovered: None,
        rect: Rect::NOTHING,
    };
    let pointer_moved = pointer_moved(ui);
    let radius = m.space(12.0);
    let border = m.space(1.25).max(1.0);
    let icon = m.icon(12.0);
    let pad = vec2(m.label, m.label * 0.5);
    let group = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut ring = None;
        for (index, &(label, active)) in options.iter().enumerate() {
            let galley =
                ui.painter()
                    .layout_no_wrap(label.to_string(), FontId::proportional(m.label), TEXT);
            let size = vec2(
                pad.x * 2.0 + icon + m.label * 0.5 + galley.size().x,
                pad.y * 2.0 + galley.size().y,
            );
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            let first = index == 0;
            let last = index + 1 == options.len();
            let radii = [
                if first { radius } else { 0.0 },
                if last { radius } else { 0.0 },
                if last { radius } else { 0.0 },
                if first { radius } else { 0.0 },
            ];
            let (from, to) = if active {
                (hsl(355.0, 0.43, 0.33), hsl(355.0, 0.43, 0.22))
            } else {
                (hsl(355.0, 0.43, 0.17), hsl(355.0, 0.43, 0.11))
            };
            // Options share their inner borders; the stroke is drawn once
            // per option and overlaps by a border width.
            let shape = if first {
                rect
            } else {
                Rect::from_min_max(rect.min - vec2(border, 0.0), rect.max)
            };
            gradient_squircle(
                ui,
                shape,
                radii,
                180.0,
                from,
                to,
                Stroke::new(border, FILTER_BORDER),
            );
            let icon_rect = Rect::from_min_size(
                pos2(rect.left() + pad.x, rect.center().y - icon / 2.0),
                vec2(icon, icon),
            );
            if active {
                checkbox_icon(ui, icon_rect, TEXT);
            } else {
                funnel_icon(ui, icon_rect, TEXT.gamma_multiply(0.2));
            }
            let text_pos = pos2(
                icon_rect.right() + m.label * 0.5,
                rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(text_pos, galley, TEXT);
            if focused == Some(index) {
                ring = Some((rect, radii));
            }
            if response.hovered() && pointer_moved && focused != Some(index) {
                out.hovered = Some(index);
            }
            if response.clicked() {
                out.clicked = Some(index);
            }
            response.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        // After every option, so the next one does not cover the ring.
        if let Some((rect, radii)) = ring {
            focus_ring(ui, rect, radii, m);
        }
    });
    out.rect = group.response.rect;
    out
}

/// The box alone: an unchecked checkbox.
fn checkbox_box(ui: &Ui, rect: Rect, color: Color32) {
    let w = (rect.width() * 0.11).max(1.5);
    ui.painter().rect_stroke(
        rect.shrink(w / 2.0),
        CornerRadius::same((rect.width() * 0.15) as u8),
        Stroke::new(w, color),
        egui::StrokeKind::Inside,
    );
}

fn checkbox_icon(ui: &Ui, rect: Rect, color: Color32) {
    checkbox_box(ui, rect, color);
    let w = (rect.width() * 0.11).max(1.5);
    let p = |x: f32, y: f32| rect.min + vec2(x, y) * rect.width();
    ui.painter().add(egui::Shape::line(
        vec![p(0.27, 0.52), p(0.44, 0.69), p(0.74, 0.36)],
        Stroke::new(w, color),
    ));
}

fn funnel_icon(ui: &Ui, rect: Rect, color: Color32) {
    let w = (rect.width() * 0.11).max(1.5);
    let p = |x: f32, y: f32| rect.min + vec2(x, y) * rect.width();
    ui.painter().add(egui::Shape::closed_line(
        vec![
            p(0.1, 0.18),
            p(0.9, 0.18),
            p(0.6, 0.55),
            p(0.6, 0.82),
            p(0.4, 0.92),
            p(0.4, 0.55),
        ],
        Stroke::new(w, color),
    ));
}

/// The itch logo at the head of the page, and where it sits. Its place
/// is kept empty while the intro still carries the logo there.
pub fn logo(ui: &mut Ui, m: &Metrics, glyphs: &Glyphs, shown: bool) -> Option<Rect> {
    let texture = glyphs.logo()?;
    let height = m.icon(24.0);
    let size = texture.size_vec2();
    let size = vec2(height * size.x / size.y, height);
    let rect = if shown {
        ui.add(
            egui::Image::new(egui::load::SizedTexture::from_handle(texture))
                .fit_to_exact_size(size),
        )
        .rect
    } else {
        ui.allocate_exact_size(size, Sense::hover()).0
    };
    ui.add_space(m.strip_gap);
    Some(rect)
}

/// The on-screen keyboard, filling the page: the `text` being typed across
/// the top with a `note` at its right, and the keys under it. A key is
/// pressed as the finger lands on it.
pub fn keyboard(
    ui: &mut Ui,
    m: &Metrics,
    keyboard: &Keyboard,
    text: &str,
    note: &str,
    actions: &mut Vec<Action>,
) {
    let area = ui.available_rect_before_wrap();
    let painter = ui.painter().clone();
    // Square keys: 44 sets of rounded corners are slow to draw.
    let radius = 0.0;
    let pad = m.space(14.0);
    let field = Rect::from_min_size(area.min, vec2(area.width(), m.space(44.0)));
    painter.rect_filled(field, CornerRadius::same(radius as u8), TILE_BG);
    let note = painter.layout_no_wrap(note.to_string(), FontId::proportional(m.caption), DIM);
    let note_left = field.right() - pad - note.size().x;
    painter.galley(
        egui::pos2(note_left, field.center().y - note.size().y / 2.0),
        note,
        DIM,
    );
    let (shown, color) = if text.is_empty() {
        ("Search your games", DISABLED)
    } else {
        (text, TEXT)
    };
    let typed = painter.layout_no_wrap(shown.to_string(), bold(m.dialog), color);
    let cursor = vec2(m.space(3.0), typed.size().y);
    let gap = m.space(6.0);
    let room = note_left - pad - field.left() - pad;
    let width = if text.is_empty() { 0.0 } else { typed.size().x };
    // The end of a long text stays in view.
    let left = field.left() + pad - (width + cursor.x + gap - room).max(0.0);
    let line = field.center().y - typed.size().y / 2.0;
    let clipped = painter.with_clip_rect(Rect::from_min_max(
        egui::pos2(field.left() + pad, field.top()),
        egui::pos2(field.left() + pad + room, field.bottom()),
    ));
    // The hint follows the cursor; typed text leads it.
    let after = if text.is_empty() { cursor.x + gap } else { 0.0 };
    clipped.galley(egui::pos2(left + after, line), typed, color);
    clipped.rect_filled(
        Rect::from_min_size(egui::pos2(left + width, line), cursor),
        0.0,
        ACCENT,
    );

    let top = field.bottom() + m.space(12.0);
    let cols = crate::keyboard::COLS as f32;
    let rows = crate::keyboard::ROWS as f32;
    let key_width = (area.width() - gap * (cols - 1.0)) / cols;
    let key_height = ((area.bottom() - top - gap * (rows - 1.0)) / rows).min(key_width * 1.25);
    let pressed = ui.input(|i| i.pointer.any_pressed());
    for (key, row, cols) in keyboard.keys() {
        let rect = Rect::from_min_size(
            egui::pos2(
                area.left() + cols.start as f32 * (key_width + gap),
                top + row as f32 * (key_height + gap),
            ),
            vec2(cols.len() as f32 * (key_width + gap) - gap, key_height),
        );
        let response = ui.allocate_rect(rect, Sense::click());
        if pressed && response.is_pointer_button_down_on() {
            actions.push(Action::KeyboardKey {
                row,
                col: cols.start,
            });
        }
        let focused = keyboard.has_focus(row, &cols);
        let fill = if focused { TILE_HOVER } else { TILE_BG };
        let flash = keyboard.flash(row, &cols);
        if flash > 0.0 {
            ui.ctx().request_repaint();
        }
        let fill = fill.lerp_to_gamma(FILTER_BORDER, flash);
        painter.rect_filled(rect, CornerRadius::same(radius as u8), fill);
        if focused {
            focus_ring(ui, rect, [radius; 4], m);
        }
        let (label, font) = match key {
            Key::Char(c) => (c.to_string(), bold(m.dialog)),
            Key::Symbols if keyboard.symbols => ("abc".to_string(), bold(m.button)),
            Key::Symbols => ("#+=".to_string(), bold(m.button)),
            Key::Space => ("Space".to_string(), bold(m.button)),
            Key::Delete => ("Del".to_string(), bold(m.button)),
            Key::Done => ("Done".to_string(), bold(m.button)),
        };
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font,
            TEXT,
        );
    }
}

/// A handheld's second screen: the logo on the page's background.
/// Returns where the logo sits.
pub fn second_screen(ui: &mut Ui, glyphs: &Glyphs) -> Option<Rect> {
    let screen = ui.max_rect();
    ui.painter().rect_filled(screen, 0.0, BG);
    let texture = glyphs.logo()?;
    let size = texture.size_vec2();
    let width = (screen.width() * 0.4).round();
    let rect = Rect::from_center_size(screen.center(), vec2(width, width * size.y / size.x));
    ui.painter().image(
        texture.id(),
        rect,
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    Some(rect)
}

/// The strip's height, for the page that hides it.
pub fn tab_strip_height(ui: &Ui, m: &Metrics) -> f32 {
    ui.fonts_mut(|f| f.row_height(&bold(m.section))) + 2.0 * tab_pad_y(m)
}

/// Room above and below a tab's label. The underline sits inside the
/// lower half, and the label is centered, so the row's middle is the
/// text's middle and the logo and key glyphs line up with it.
fn tab_pad_y(m: &Metrics) -> f32 {
    m.frame(6.0)
}

pub fn tab_strip(
    ui: &mut Ui,
    m: &Metrics,
    glyphs: &Glyphs,
    mode: InputMode,
    active: Option<Tab>,
    downloading: usize,
    // The bumpers switch tabs; dimmed while they do something else.
    bumpers: bool,
) -> Option<Tab> {
    let mut picked = None;
    // A row of the strip's full height from the start, so the glyph placed
    // before the tabs is centered on the same line as they are. A plain
    // `horizontal` starts one text line tall and grows as items land.
    let row = vec2(ui.available_width(), tab_strip_height(ui, m));
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = m.strip_gap;
            let text_height = ui.fonts_mut(|f| f.row_height(&bold(m.section)));
            let glyph = |ui: &mut Ui, glyph: Glyph| {
                if let Some(texture) = glyphs.get(mode, glyph) {
                    // The bumper art is a wide, short button filling half its
                    // box's height; a key fills the whole box.
                    let base = if mode == InputMode::Gamepad {
                        24.0
                    } else {
                        17.0
                    };
                    let size = m.icon(base).min(text_height + 2.0 * tab_pad_y(m));
                    let tint = if bumpers { 255 } else { 50 };
                    ui.add(
                        egui::Image::new(egui::load::SizedTexture::from_handle(texture))
                            .fit_to_exact_size(vec2(size, size))
                            .tint(Color32::from_white_alpha(tint)),
                    );
                }
            };
            glyph(ui, Glyph::TabLeft);
            for tab in Tab::ALL {
                let selected = Some(tab) == active;
                let color = if selected { TEXT } else { DIM };
                let galley =
                    ui.painter()
                        .layout_no_wrap(tab.label().to_string(), bold(m.section), color);
                let count = (tab == Tab::Downloads && downloading > 0).then(|| {
                    ui.painter().layout_no_wrap(
                        downloading.to_string(),
                        FontId::proportional(m.caption),
                        BG,
                    )
                });
                let pad = m.space(3.0);
                let pad_y = tab_pad_y(m);
                let count_width = count
                    .as_ref()
                    .map_or(0.0, |c| c.size().x + m.space(12.0) + m.space(8.0));
                let size = vec2(
                    galley.size().x + 2.0 * pad + count_width,
                    galley.size().y + 2.0 * pad_y,
                );
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let text_height = galley.size().y;
                let text_pos = pos2(rect.left() + pad, rect.center().y - text_height / 2.0);
                let text_right = text_pos.x + galley.size().x;
                ui.painter().galley(text_pos, galley, color);
                if let Some(count) = count {
                    let height = text_height * 0.8;
                    let pill = Rect::from_min_size(
                        pos2(text_right + m.space(8.0), rect.center().y - height / 2.0),
                        vec2(count.size().x + m.space(12.0), height),
                    );
                    ui.painter().rect_filled(
                        pill,
                        CornerRadius::same((height / 2.0) as u8),
                        ACCENT,
                    );
                    ui.painter()
                        .galley(pill.center() - count.size() / 2.0, count, BG);
                }
                if selected {
                    let grown = crate::intro::entered(ui.ctx(), 200.0, 220.0);
                    let line = Rect::from_center_size(
                        pos2(rect.center().x, rect.bottom() - m.space(1.5)),
                        vec2(rect.width() * grown, m.space(3.0)),
                    );
                    ui.painter()
                        .rect_filled(line, CornerRadius::same(2), ACCENT);
                }
                if response.clicked() {
                    picked = Some(tab);
                }
                response.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            glyph(ui, Glyph::TabRight);
        },
    );
    picked
}

/// A quiet line in the middle of an otherwise empty page.
pub fn placeholder(ui: &mut Ui, m: &Metrics, text: &str) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::proportional(m.dialog),
        DIM,
    );
}

/// One entry on the Downloads tab, already worded by the app.
pub struct DownloadRow<'a> {
    pub game: Option<&'a Game>,
    pub title: String,
    pub detail: String,
    /// 0 to 1 while butler is working on it.
    pub progress: Option<f32>,
    pub failed: bool,
    pub section: DownloadSection,
    /// An update row whose update is the installed upload, newer; the
    /// toolbar offers to take them all at once.
    pub direct_update: bool,
    pub buttons: Vec<(&'static str, Action)>,
}

/// The lists on the Downloads tab, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadSection {
    /// Installed games butler found a newer version of.
    Updates,
    /// What butler is fetching or about to.
    Queue,
    /// Downloads that ended, well or not.
    Finished,
}

impl DownloadSection {
    pub fn title(self) -> &'static str {
        match self {
            DownloadSection::Updates => "Updates available",
            DownloadSection::Queue => "Downloads",
            DownloadSection::Finished => "Recent activity",
        }
    }
}

/// Where controller focus rests on the Downloads tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadFocus {
    /// A button on a row.
    Row { row: usize, button: usize },
    /// A button on the toolbar above the list, reached by going up from
    /// the first row.
    Toolbar(usize),
}

pub struct DownloadsView<'a> {
    pub rows: &'a [DownloadRow<'a>],
    pub covers: &'a CoverLoader,
    /// The buttons above the list; they scroll with it.
    pub toolbar: &'a [ToolbarControl],
    pub focus: DownloadFocus,
    pub scrollbar: bool,
}

/// egui's default bar is invisible until the pointer moves; the thin style
/// stays visible so a mouse user can see how far down the page goes.
fn scroll_bar(ui: &mut Ui, shown: bool) -> egui::scroll_area::ScrollBarVisibility {
    if shown {
        ui.style_mut().spacing.scroll = egui::style::ScrollStyle::thin();
        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
    } else {
        egui::scroll_area::ScrollBarVisibility::AlwaysHidden
    }
}

/// Returns what the pointer did to the toolbar.
pub fn downloads(
    ui: &mut Ui,
    m: &Metrics,
    view: DownloadsView,
    actions: &mut Vec<Action>,
) -> ToolbarResponse {
    let thumb_width = m.space(110.0);
    let thumb_height = (thumb_width / COVER_ASPECT).round();
    let pad = m.space(12.0);
    let row_height = thumb_height + 2.0 * pad;
    let radius = CornerRadius::same(6);
    // The list reaches a ring's width into the page margins and its content
    // stands that far in, so rings paint uncut and the toolbar, headings
    // and rows sit on the gutter like the other tabs' content.
    let rect = ui.available_rect_before_wrap().expand2(vec2(m.ring, 0.0));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(rect));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(scroll_bar(ui, view.scrollbar))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // Room for the focus ring, which is painted outside the row.
            ui.add_space(m.ring);
            let toolbar_focus = match view.focus {
                DownloadFocus::Toolbar(index) => Some(index),
                DownloadFocus::Row { .. } => None,
            };
            let toolbar = ui
                .horizontal(|ui| {
                    ui.add_space(m.ring);
                    toolbar(ui, m, view.toolbar, toolbar_focus)
                })
                .inner;
            if toolbar_focus.is_some() {
                ui.scroll_to_rect(toolbar.rect.expand(m.ring), None);
            }
            if view.rows.is_empty() {
                placeholder(ui, m, "Nothing downloading");
                return toolbar;
            }
            ui.add_space(m.frame(12.0));
            ui.spacing_mut().item_spacing.y = m.space(10.0);
            for (index, row) in view.rows.iter().enumerate() {
                let first_of_kind = index == 0 || view.rows[index - 1].section != row.section;
                if first_of_kind {
                    if index > 0 {
                        ui.add_space(m.section_gap);
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(m.ring);
                        ui.label(
                            egui::RichText::new(row.section.title())
                                .font(bold(m.section))
                                .color(TEXT),
                        );
                    });
                }
                let focused_row =
                    matches!(view.focus, DownloadFocus::Row { row, .. } if row == index);
                let width = ui.available_width() - 2.0 * m.ring;
                let (rect, response) =
                    ui.allocate_exact_size(vec2(width, row_height), Sense::hover());
                let rect = rect.translate(vec2(m.ring, 0.0));
                if takes_focus(&response, pointer_moved(ui), focused_row) {
                    actions.push(Action::FocusDownload {
                        row: index,
                        button: 0,
                    });
                }
                // A row under the pointer is already in view; scrolling it
                // would move the list under the mouse and shift the hover.
                if focused_row && !response.hovered() {
                    ui.scroll_to_rect(rect.expand(m.ring), None);
                }
                if focused_row {
                    focus_ring(ui, rect, [m.space(6.0); 4], m);
                }
                ui.painter().rect_filled(rect, radius, TILE_BG);

                let thumb = Rect::from_min_size(
                    rect.left_top() + vec2(pad, pad),
                    vec2(thumb_width, thumb_height),
                );
                let url = row.game.and_then(tile_cover);
                if !url.is_some_and(|url| {
                    paint_cover(ui, view.covers, url, Variant::Thumb, thumb, radius)
                }) {
                    paint_empty_cover(ui, row.game, thumb, radius, TILE_HOVER);
                }

                // Buttons hug the right edge; the first one is leftmost.
                let button_rect = Rect::from_min_max(
                    pos2(rect.right() - m.space(320.0), rect.top()),
                    pos2(rect.right() - pad, rect.bottom()),
                );
                let mut buttons_left = button_rect.right();
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(button_rect)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = m.space(10.0);
                        for (button, (label, action)) in row.buttons.iter().enumerate().rev() {
                            let focused = view.focus == DownloadFocus::Row { row: index, button };
                            let response = pill(ui, m, label, focused, false);
                            buttons_left = buttons_left.min(response.rect.left());
                            if takes_focus(&response, pointer_moved(ui), focused) {
                                actions.push(Action::FocusDownload { row: index, button });
                            }
                            if response.clicked() {
                                actions.push(action.clone());
                            }
                        }
                    },
                );

                let text_left = thumb.right() + m.space(16.0);
                let text_right = buttons_left - m.space(16.0);
                let text_width = (text_right - text_left).max(0.0);
                let title = one_line(ui, &row.title, bold(m.title), TEXT, text_width);
                let detail_color = if row.failed { ACCENT } else { DIM };
                let detail = ui.painter().layout(
                    row.detail.clone(),
                    FontId::proportional(m.body),
                    detail_color,
                    text_width,
                );
                let bar_height = if row.progress.is_some() {
                    m.space(6.0) + m.space(10.0)
                } else {
                    0.0
                };
                let block = title.size().y + m.space(6.0) + detail.size().y + bar_height;
                let mut y = rect.top() + (rect.height() - block) / 2.0;
                ui.painter().galley(pos2(text_left, y), title.clone(), TEXT);
                y += title.size().y + m.space(6.0);
                ui.painter()
                    .galley(pos2(text_left, y), detail.clone(), detail_color);
                y += detail.size().y + m.space(10.0);
                if let Some(progress) = row.progress {
                    let bar = Rect::from_min_size(
                        pos2(text_left, y),
                        vec2(text_width, progress_height(m)),
                    );
                    progress_bar(ui, bar, progress);
                }
            }
            ui.add_space(m.ring);
            toolbar
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::{Grid, Rows, Section, Tiles};
    use crate::actions::Direction;

    fn section(games: &[i64]) -> Section {
        Section {
            title: String::new(),
            games: games.to_vec(),
            note: games.is_empty().then(|| "No games".to_string()),
            more: false,
            collection: None,
        }
    }

    #[test]
    fn note_rows_take_focus_one_at_a_time() {
        let mut rows = Rows::default();
        rows.set_sections(vec![
            section(&[]),
            section(&[1]),
            section(&[]),
            section(&[]),
            section(&[2]),
        ]);
        rows.focus_top();
        assert_eq!(rows.row, 0);
        for row in 1..5 {
            rows.move_focus(Direction::Down);
            assert_eq!(rows.row, row);
        }
        assert_eq!(rows.focused_game(), Some(2));
        rows.focus_tile(2, 0);
        assert_eq!(rows.row, 2);
        rows.focus_tile(1, 1);
        assert_eq!(rows.row, 2);
    }

    #[test]
    fn grid_focus_keeps_its_column_between_lines() {
        let mut grid = Grid::default();
        // 1 2 3
        // 4 5 6
        // 7
        grid.set(&[1, 2, 3, 4, 5, 6, 7], 3);
        assert!(grid.at_top());
        grid.move_focus(Direction::Right);
        grid.move_focus(Direction::Right);
        grid.move_focus(Direction::Right);
        assert_eq!(grid.focused_game(), Some(3));
        grid.move_focus(Direction::Down);
        assert_eq!(grid.focused_game(), Some(6));
        assert!(!grid.at_top());
        grid.move_focus(Direction::Down);
        assert_eq!(grid.focused_game(), Some(7));
        grid.move_focus(Direction::Left);
        assert_eq!(grid.focused_game(), Some(7));
        grid.move_focus(Direction::Up);
        assert_eq!(grid.focused_game(), Some(4));
        grid.move_focus(Direction::End);
        assert_eq!(grid.focused_game(), Some(6));
        grid.focus_top();
        assert_eq!(grid.focused_game(), Some(3));
    }

    #[test]
    fn grid_focus_stays_on_its_game_when_the_games_change() {
        let mut grid = Grid::default();
        grid.set(&[1, 2, 3, 4], 2);
        grid.focus_tile(1, 1);
        assert_eq!(grid.focused_game(), Some(4));
        grid.set(&[9, 4, 1], 3);
        assert_eq!(grid.focused_game(), Some(4));
        assert_eq!(grid.beside(4, 1), Some(1));
        assert_eq!(grid.beside(4, -1), Some(9));
        grid.set(&[9], 3);
        assert_eq!(grid.focused_game(), Some(9));
    }
}
