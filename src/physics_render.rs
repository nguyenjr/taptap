use crate::hand_art::{HandArtParams, HandStyle, HAND_STYLES};
use crate::spring::Spring;
use crate::tap_effect::{ImpactIntensity, TapEffect};
use rand::RngExt;
use resvg::usvg::{Options, Resolvers, Tree};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke,
    Transform,
};

pub const CANVAS_SIZE: u32 = 512;
pub const HOTSPOT_X: i32 = 180;
pub const HOTSPOT_Y: i32 = 150;

/// Extra margin around tracked draw bounds, covering antialiasing and
/// filtering bleed at the edges.
const DIRTY_PADDING: i32 = 2;

const SVG_TIP_X: f32 = 90.0;
const SVG_TIP_Y: f32 = 22.0;
const BASE_ANGLE_DEG: f32 = -22.0;
const BASE_HAND_SCALE: f32 = 0.45;
const COMBO_HEAT_GAIN: f32 = 1.35;
const COMBO_HEAT_MAX: f32 = 12.0;
const COMBO_HEAT_HOLD_SECS: f32 = 0.14;
const COMBO_HEAT_DECAY_RATE: f32 = 1.8;

fn hand_svg(style: HandStyle) -> String {
    let binding = style.binding();
    let silhouette = (binding.silhouette)();
    let glove = crate::hand_art::hand_markup(style, HandArtParams::new(6.5, 5.0, 5.0));
    let arm = binding.arm;
    let gradient_top = arm.gradient_top;
    let gradient_bottom = arm.gradient_bottom;
    let arm_path = arm.path;
    format!(
        r##"
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 320" width="240" height="320">
  <defs>
    <linearGradient id="armFade" x1="0" y1="{gradient_top}" x2="0" y2="{gradient_bottom}" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#000000" stop-opacity="1.0" />
      <stop offset="55%" stop-color="#000000" stop-opacity="0.85" />
      <stop offset="100%" stop-color="#000000" stop-opacity="0.0" />
    </linearGradient>
  </defs>
  <path d="{arm_path}" fill="url(#armFade)" />
  <g transform="translate(4, 6)" opacity="0.22">
    {silhouette}
  </g>
  {glove}
</svg>
"##
    )
}

fn solid_paint(r: u8, g: u8, b: u8, alpha: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, alpha);
    paint.anti_alias = true;
    paint
}

fn round_stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }
}

/// Integer pixel rectangle of a canvas region that may have changed, in
/// canvas coordinates, with the right and bottom edges exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl DirtyRect {
    /// The rectangle covering no pixels; the identity of [`Self::union`].
    pub const EMPTY: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Rounds floating-point bounds outward to whole pixels. `None` (nothing
    /// drawn) is empty.
    fn from_bounds(bounds: Option<Rect>) -> Self {
        match bounds {
            Some(bounds) => {
                let left = bounds.left().floor() as i32;
                let top = bounds.top().floor() as i32;
                let right = bounds.right().ceil() as i32;
                let bottom = bounds.bottom().ceil() as i32;
                Self::from_ltrb(left, top, right, bottom)
            }
            None => Self::EMPTY,
        }
    }

    pub fn left(&self) -> i32 {
        self.left
    }

    pub fn top(&self) -> i32 {
        self.top
    }

    pub fn right(&self) -> i32 {
        self.right
    }

    pub fn bottom(&self) -> i32 {
        self.bottom
    }

    pub fn width(&self) -> u32 {
        (self.right - self.left).max(0) as u32
    }

    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// Whether the pixel at `(x, y)` is inside the rectangle.
    #[cfg(test)]
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// The smallest rectangle containing both; either may be empty.
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// Grows by `pad` pixels on every side.
    pub fn padded(self, pad: i32) -> Self {
        if self.is_empty() {
            return self;
        }
        Self {
            left: self.left - pad,
            top: self.top - pad,
            right: self.right + pad,
            bottom: self.bottom + pad,
        }
    }

    /// Clips to a `width` x `height` canvas; can become empty.
    pub fn clipped(self, width: i32, height: i32) -> Self {
        Self {
            left: self.left.max(0),
            top: self.top.max(0),
            right: self.right.min(width),
            bottom: self.bottom.min(height),
        }
    }
}

/// Accumulates the bounds of everything drawn into a canvas during a frame.
#[derive(Default)]
struct DrawBounds {
    bounds: Option<Rect>,
}

impl DrawBounds {
    fn add(&mut self, rect: Option<Rect>) {
        let Some(rect) = rect else { return };
        self.bounds = Some(match self.bounds {
            Some(acc) => {
                let left = acc.left().min(rect.left());
                let top = acc.top().min(rect.top());
                let right = acc.right().max(rect.right());
                let bottom = acc.bottom().max(rect.bottom());
                Rect::from_ltrb(left, top, right, bottom).unwrap_or(acc)
            }
            None => rect,
        });
    }

    /// Adds a path drawn with the given transform, grown by `reach`: the
    /// furthest the drawing can extend beyond the path geometry (half the
    /// widest stroke width). Fills pass 0.
    fn add_path(&mut self, path: &Path, transform: Transform, reach: f32) {
        let bounds = path.compute_tight_bounds().and_then(|bounds| {
            bounds
                .transform(transform)
                .and_then(|bounds| bounds.outset(reach, reach))
        });
        self.add(bounds);
    }
}

struct BurstShard {
    angle: f32,
    angular_vel: f32,
    length_mult: f32,
    speed_mult: f32,
    delay: f32,
    phase: f32,
    variant: u8,
    color_index: u8,
}

struct ImpactBurst {
    age: f32,
    max_age: f32,
    heat_at_spawn: f32,
    scale_mult: f32,
    effect: TapEffect,
    shards: Vec<BurstShard>,
    /// Shockwave arc: `(start_rad, sweep_rad)`. Comic only.
    arc: Option<(f32, f32)>,
}

pub struct TapAnimator {
    hand_pixmaps: Vec<Pixmap>,
    canvas: Pixmap,
    /// Padded, clipped bounds drawn in the previous frame: exactly what must
    /// be cleared before the next frame draws.
    previous_bounds: DirtyRect,
    tap_spring: Spring,
    tilt_spring: Spring,
    scale_spring: Spring,
    pub combo_heat: f32,
    combo_heat_hold_secs: f32,
    bursts: Vec<ImpactBurst>,
}

impl TapAnimator {
    pub fn new() -> Self {
        let opt = Options::default();
        let hand_pixmaps = HAND_STYLES
            .iter()
            .enumerate()
            .map(|(index, _)| {
                let svg = hand_svg(HandStyle::from_index(index as u8));
                let tree =
                    Tree::from_str(&svg, &opt, &Resolvers::default()).expect("Valid embedded SVG");
                let mut pixmap = Pixmap::new(240, 320).unwrap();
                resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
                pixmap
            })
            .collect();

        Self {
            hand_pixmaps,
            canvas: Pixmap::new(CANVAS_SIZE, CANVAS_SIZE).unwrap(),
            previous_bounds: DirtyRect::EMPTY,
            tap_spring: Spring::new(0.0, 480.0, 14.0),
            tilt_spring: Spring::new(0.0, 380.0, 12.0),
            scale_spring: Spring::new(BASE_HAND_SCALE, 300.0, 11.0),
            combo_heat: 0.0,
            combo_heat_hold_secs: 0.0,
            bursts: Vec::with_capacity(16),
        }
    }

    pub fn tap(&mut self, effect: TapEffect, intensity: ImpactIntensity) {
        self.combo_heat = (self.combo_heat + COMBO_HEAT_GAIN).min(COMBO_HEAT_MAX);
        self.combo_heat_hold_secs = COMBO_HEAT_HOLD_SECS;
        let motion = 1.0 + self.combo_heat * 0.18;

        self.tap_spring.set(-12.0 * motion.min(2.2), 620.0 * motion);
        self.tilt_spring
            .set(10.0 * motion.min(2.0), -360.0 * motion);
        self.scale_spring.add_velocity(2.2);
        self.spawn_impact_burst(effect, intensity);
    }

    pub fn release(&mut self) {
        self.tap_spring.add_velocity(-140.0);
    }

    fn spawn_impact_burst(&mut self, effect: TapEffect, intensity: ImpactIntensity) {
        if intensity == ImpactIntensity::OFF {
            return;
        }
        let mut rng = rand::rng();
        let tuning = effect.binding().burst;
        let mult = intensity.binding().tuning;
        let num_shards = if intensity == ImpactIntensity::MEDIUM {
            // Preserve the original integer-truncation formula 1:1 at Medium rather than rounding.
            (tuning.shards_base + (self.combo_heat * tuning.shards_per_heat) as usize)
                .min(tuning.shards_max)
        } else {
            let max_shards = ((tuning.shards_max as f32 * mult.shard_mult).round() as usize).max(1);
            let raw_shards = tuning.shards_base as f32 + self.combo_heat * tuning.shards_per_heat;
            ((raw_shards * mult.shard_mult).round() as usize).clamp(1, max_shards)
        };

        let mut shards = Vec::with_capacity(num_shards);
        for i in 0..num_shards {
            let deg: f32 = rng.random_range(0.0..360.0);

            let is_primary = i % 2 == 0;
            let length_mult = if is_primary {
                rng.random_range(1.15..1.45)
            } else {
                rng.random_range(0.65..0.90)
            };

            shards.push(BurstShard {
                angle: deg.to_radians(),
                angular_vel: rng.random_range(-1.2..1.2),
                length_mult,
                speed_mult: rng.random_range(0.7..1.4),
                delay: if is_primary {
                    0.0
                } else {
                    rng.random_range(0.012..0.032)
                },
                phase: rng.random_range(0.0..std::f32::consts::TAU),
                variant: (i % 3) as u8,
                color_index: rng.random_range(0..CONFETTI_COLORS.len()) as u8,
            });
        }

        let arc = (effect == TapEffect::COMIC).then(|| {
            let center = (-112.0f32 + rng.random_range(-20.0..20.0)).to_radians();
            let sweep = rng.random_range(55.0f32..95.0f32).to_radians();
            (center - sweep * 0.5, sweep)
        });

        let base_max_age = match effect {
            TapEffect::CONFETTI => (0.36 + self.combo_heat * 0.016).min(0.54),
            TapEffect::SAKURA => (0.40 + self.combo_heat * 0.018).min(0.60),
            TapEffect::RIPPLE => (0.26 + self.combo_heat * 0.014).min(0.42),
            _ => (0.19 + self.combo_heat * 0.012).min(0.32),
        };

        self.bursts.push(ImpactBurst {
            age: 0.0,
            max_age: base_max_age * mult.duration_mult,
            heat_at_spawn: self.combo_heat,
            scale_mult: mult.scale_mult,
            effect,
            shards,
            arc,
        });
    }

    /// Whether anything visible is still moving: an Impact burst alive or any
    /// spring unsettled. Combo Heat alone is not visible motion; it keeps
    /// decaying through [`Self::decay_heat`] without forcing frames.
    pub fn has_bursts(&self) -> bool {
        !self.bursts.is_empty()
    }

    pub fn is_animating(&self) -> bool {
        !self.bursts.is_empty()
            || !self.tap_spring.is_settled()
            || !self.tilt_spring.is_settled()
            || !self.scale_spring.is_settled()
    }

    /// Decays Combo Heat for `dt` seconds without touching the springs, so its
    /// curve follows wall time even while the render thread is blocked.
    pub fn decay_heat(&mut self, dt: f32) {
        let decay_dt = if self.combo_heat_hold_secs > 0.0 {
            let consumed = self.combo_heat_hold_secs.min(dt);
            self.combo_heat_hold_secs -= consumed;
            dt - consumed
        } else {
            dt
        };
        if decay_dt <= 0.0 {
            return;
        }
        self.combo_heat *= (-decay_dt * COMBO_HEAT_DECAY_RATE).exp();
        if self.combo_heat < 0.05 {
            self.combo_heat = 0.0;
        }
    }

    /// Points the scale spring at the size the current Combo Heat asks for.
    /// Call after [`Self::decay_heat`] so [`Self::is_animating`] judges the
    /// spring against its up-to-date target.
    pub fn retarget(&mut self, user_scale: f32) {
        let raw_target = (BASE_HAND_SCALE + self.combo_heat * 0.045) * user_scale;
        self.scale_spring.set_target(raw_target.min(1.15));
    }

    /// Advances the springs and Impact bursts by `dt` seconds and returns true
    /// while anything is moving. Combo Heat is decayed separately by
    /// [`Self::decay_heat`] so its curve follows wall time.
    pub fn step(&mut self, dt: f32, user_scale: f32) -> bool {
        self.retarget(user_scale);

        self.tap_spring.update(dt);
        self.tilt_spring.update(dt);
        self.scale_spring.update(dt);

        for b in &mut self.bursts {
            b.age += dt;
        }
        self.bursts.retain(|b| b.age < b.max_age);

        self.is_animating()
    }

    fn draw_impact_bursts(&mut self, effect_scale: f32, bounds: &mut DrawBounds) {
        for b in &self.bursts {
            let burst_scale = effect_scale * b.scale_mult;
            match b.effect {
                TapEffect::WINTER => draw_winter_burst(&mut self.canvas, b, burst_scale, bounds),
                TapEffect::CONFETTI => {
                    draw_confetti_burst(&mut self.canvas, b, burst_scale, bounds);
                }
                TapEffect::SAKURA => draw_sakura_burst(&mut self.canvas, b, burst_scale, bounds),
                TapEffect::RIPPLE => draw_ripple_burst(&mut self.canvas, b, burst_scale, bounds),
                _ => draw_comic_burst(&mut self.canvas, b, burst_scale, bounds),
            }
        }
    }

    /// The pixels drawn in the last frame, for tests.
    #[cfg(test)]
    pub fn canvas_data(&self) -> &[u8] {
        self.canvas.data()
    }

    /// Renders the frame into `dst` (premultiplied BGRA, row-major, `CANVAS_SIZE`
    /// square) and returns the region of `dst` that was written: the union of
    /// the previous and current frame's drawn bounds, padded and clipped.
    ///
    /// Only the previous frame's bounds are cleared, only that region is
    /// converted from the canvas's RGBA to BGRA, and only those rows of `dst`
    /// are touched. Everything outside the returned region keeps whatever was
    /// in `dst` before (transparent on the first frame).
    pub fn render_bgra(
        &mut self,
        dst: &mut [u8],
        dpi_scale: f32,
        user_scale: f32,
        hand_style: HandStyle,
        show_hand: bool,
    ) -> DirtyRect {
        debug_assert_eq!(dst.len(), (CANVAS_SIZE * CANVAS_SIZE * 4) as usize);
        let canvas_size = CANVAS_SIZE as i32;

        // Clear only what the previous frame drew; the rest is still transparent.
        if !self.previous_bounds.is_empty() {
            let clear = self.previous_bounds;
            let row_bytes = CANVAS_SIZE as usize * 4;
            for y in clear.top()..clear.bottom() {
                let start = y as usize * row_bytes + clear.left() as usize * 4;
                let len = clear.width() as usize * 4;
                self.canvas.data_mut()[start..start + len].fill(0);
            }
        }

        let mut bounds = DrawBounds::default();

        let effect_scale = (dpi_scale * user_scale.sqrt()).clamp(0.6, 2.5);
        self.draw_impact_bursts(effect_scale, &mut bounds);

        if show_hand {
            let total_scale = (self.scale_spring.value() * dpi_scale).clamp(0.20, 1.45);
            let tap_dist = self.tap_spring.value() * effect_scale;
            let angle_deg = BASE_ANGLE_DEG + self.tilt_spring.value().clamp(-35.0, 35.0);

            let rad = BASE_ANGLE_DEG.to_radians();
            let dir_x = rad.sin();
            let dir_y = -rad.cos();

            let transform = Transform::from_translate(-SVG_TIP_X, -SVG_TIP_Y)
                .post_scale(total_scale, total_scale)
                .post_rotate(angle_deg)
                .post_translate(
                    HOTSPOT_X as f32 + tap_dist * dir_x,
                    HOTSPOT_Y as f32 + tap_dist * dir_y,
                );

            // The hand pixmap's whole rectangle is what gets filtered and drawn.
            let hand_pixmap = self.hand_pixmaps[hand_style.as_index()].as_ref();
            bounds.add(
                Rect::from_xywh(
                    0.0,
                    0.0,
                    hand_pixmap.width() as f32,
                    hand_pixmap.height() as f32,
                )
                .and_then(|rect| rect.transform(transform)),
            );

            let paint = PixmapPaint {
                opacity: 1.0,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: tiny_skia::FilterQuality::Bilinear,
            };

            self.canvas
                .draw_pixmap(0, 0, hand_pixmap, &paint, transform, None);
        }

        // Pad and clip once, so the cleared region is exactly the presented one.
        let current_bounds = DirtyRect::from_bounds(bounds.bounds)
            .padded(DIRTY_PADDING)
            .clipped(canvas_size, canvas_size);
        let dirty = self.previous_bounds.union(current_bounds);
        self.previous_bounds = current_bounds;

        if dirty.is_empty() {
            return dirty;
        }

        // One pass over the dirty rows: swap red and blue and copy into `dst`.
        let canvas = self.canvas.data();
        let row_bytes = CANVAS_SIZE as usize * 4;
        let dirty_row_bytes = dirty.width() as usize * 4;
        let first_col = dirty.left() as usize * 4;
        for y in dirty.top()..dirty.bottom() {
            let row = y as usize * row_bytes + first_col;
            for (src, out) in canvas[row..row + dirty_row_bytes]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst[row..row + dirty_row_bytes].as_chunks_mut::<4>().0)
            {
                out[0] = src[2];
                out[1] = src[1];
                out[2] = src[0];
                out[3] = src[3];
            }
        }

        dirty
    }
}

const HEAT_GROWTH: f32 = 0.24;

fn lerp_heat_color(from: (u8, u8, u8), to: (u8, u8, u8), heat: f32) -> (u8, u8, u8) {
    let t = (heat / 12.0).clamp(0.0, 1.0);
    let lerp_u8 = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    (
        lerp_u8(from.0, to.0),
        lerp_u8(from.1, to.1),
        lerp_u8(from.2, to.2),
    )
}

fn winter_color(heat: f32) -> (u8, u8, u8) {
    lerp_heat_color((255, 255, 255), (120, 190, 255), heat)
}

fn sakura_color(heat: f32) -> (u8, u8, u8) {
    lerp_heat_color((255, 228, 238), (244, 114, 182), heat)
}

fn ripple_color(heat: f32) -> (u8, u8, u8) {
    lerp_heat_color((255, 255, 255), (56, 226, 255), heat)
}

const CONFETTI_COLORS: [(u8, u8, u8); 6] = [
    (244, 63, 94),
    (250, 204, 21),
    (34, 211, 238),
    (74, 222, 128),
    (168, 85, 247),
    (251, 146, 60),
];

fn comic_color(heat: f32) -> (u8, u8, u8) {
    if heat < 2.0 {
        (255, 255, 255)
    } else if heat < 6.0 {
        let t = ((heat - 2.0) / 4.0).clamp(0.0, 1.0);
        (255, (255.0 - t * 30.0) as u8, (255.0 - t * 195.0) as u8)
    } else {
        let t = ((heat - 6.0) / 6.0).clamp(0.0, 1.0);
        (255, (225.0 - t * 85.0) as u8, (60.0 - t * 40.0) as u8)
    }
}

fn shard_envelope(local_age: f32, local_max: f32) -> (f32, f32, f32) {
    let p = (local_age / local_max).clamp(0.0, 1.0);
    let ease_out = 1.0 - (1.0 - p).powi(3);
    let pop_env = (p * 5.0).min(1.0) * (1.0 - p.powi(3));
    (p, ease_out, pop_env)
}

/// Strokes `path` once and records the bounds: half the stroke width is how
/// far the ink can extend beyond the path geometry.
fn stroke_recorded(
    canvas: &mut Pixmap,
    bounds: &mut DrawBounds,
    path: &Path,
    color: (u8, u8, u8),
    width: f32,
    alpha: u8,
) {
    bounds.add_path(path, Transform::default(), width * 0.5);
    canvas.stroke_path(
        path,
        &solid_paint(color.0, color.1, color.2, alpha),
        &round_stroke(width),
        Transform::default(),
        None,
    );
}

/// Strokes `path` with an outline and a core, recording their bounds.
fn stroke_inked(
    canvas: &mut Pixmap,
    bounds: &mut DrawBounds,
    path: &Path,
    color: (u8, u8, u8),
    outline_width: f32,
    core_width: f32,
    alpha: u8,
) {
    stroke_recorded(canvas, bounds, path, (0, 0, 0), outline_width, alpha);
    stroke_recorded(canvas, bounds, path, color, core_width, alpha);
}

/// Fills `path` and records its bounds; a fill extends exactly to the path.
fn fill_inked(
    canvas: &mut Pixmap,
    bounds: &mut DrawBounds,
    path: &Path,
    color: (u8, u8, u8),
    alpha: u8,
) {
    bounds.add_path(path, Transform::default(), 0.0);
    canvas.fill_path(
        path,
        &solid_paint(color.0, color.1, color.2, alpha),
        FillRule::Winding,
        Transform::default(),
        None,
    );
}

/// Fills `path` with a black outline stroke underneath, recording both bounds.
fn fill_outlined(
    canvas: &mut Pixmap,
    bounds: &mut DrawBounds,
    path: &Path,
    color: (u8, u8, u8),
    outline_width: f32,
    alpha: u8,
) {
    stroke_recorded(canvas, bounds, path, (0, 0, 0), outline_width, alpha);
    fill_inked(canvas, bounds, path, color, alpha);
}

fn arm_point(cx: f32, cy: f32, dx: f32, dy: f32, along: f32, lateral: f32) -> (f32, f32) {
    (
        cx + dx * along - dy * lateral,
        cy + dy * along + dx * lateral,
    )
}

fn add_snowflake(
    ink: &mut PathBuilder,
    dots: &mut PathBuilder,
    cx: f32,
    cy: f32,
    radius: f32,
    rotation: f32,
) {
    const TAU: f32 = std::f32::consts::TAU;
    let chevrons = [
        (radius * 0.73, radius * 0.50, radius * 0.24),
        (radius * 0.43, radius * 0.27, radius * 0.16),
    ];

    for arm in 0..6 {
        let angle = rotation + arm as f32 * TAU / 6.0;
        let dx = angle.cos();
        let dy = angle.sin();

        let (tip_x, tip_y) = arm_point(cx, cy, dx, dy, radius, 0.0);
        ink.move_to(cx, cy);
        ink.line_to(tip_x, tip_y);

        for (chevron, inner, half_width) in chevrons {
            let (ax, ay) = arm_point(cx, cy, dx, dy, chevron, -half_width);
            let (bx, by) = arm_point(cx, cy, dx, dy, inner, 0.0);
            let (ex, ey) = arm_point(cx, cy, dx, dy, chevron, half_width);
            ink.move_to(ax, ay);
            ink.line_to(bx, by);
            ink.line_to(ex, ey);
        }
    }

    dots.push_circle(cx, cy, radius * 0.11);
}

fn draw_comic_burst(
    canvas: &mut Pixmap,
    b: &ImpactBurst,
    effect_scale: f32,
    bounds: &mut DrawBounds,
) {
    let cx = HOTSPOT_X as f32;
    let cy = HOTSPOT_Y as f32;
    let heat_factor = 1.0 + b.heat_at_spawn * HEAT_GROWTH;
    let (r_col, g_col, b_col) = comic_color(b.heat_at_spawn);

    let mut rays_pb = PathBuilder::new();
    for shard in &b.shards {
        let local_age = b.age - shard.delay;
        if local_age <= 0.0 {
            continue;
        }
        let local_max = b.max_age - shard.delay;
        let (_, ease_out, pop_env) = shard_envelope(local_age, local_max);

        let cur_angle = shard.angle + shard.angular_vel * local_age;
        let dir_x = cur_angle.cos();
        let dir_y = cur_angle.sin();
        let perp_x = -dir_y;
        let perp_y = dir_x;

        let travel = (12.0 + ease_out * 28.0 * heat_factor * shard.speed_mult) * effect_scale;
        let base_len = (13.0 + b.heat_at_spawn * 2.6) * shard.length_mult * pop_env * effect_scale;

        if base_len < 1.5 {
            continue;
        }

        let r_in = travel;
        let r_out = travel + base_len;
        let head_w = (2.6 + b.heat_at_spawn * 0.34).min(6.8) * pop_env * effect_scale;

        let tail_x = cx + dir_x * r_in;
        let tail_y = cy + dir_y * r_in;

        let head_left_x = cx + dir_x * r_out + perp_x * head_w;
        let head_left_y = cy + dir_y * r_out + perp_y * head_w;

        let head_right_x = cx + dir_x * r_out - perp_x * head_w;
        let head_right_y = cy + dir_y * r_out - perp_y * head_w;

        let tip_ctrl_x = cx + dir_x * (r_out + head_w * 1.45);
        let tip_ctrl_y = cy + dir_y * (r_out + head_w * 1.45);

        rays_pb.move_to(tail_x, tail_y);
        rays_pb.line_to(head_left_x, head_left_y);
        rays_pb.quad_to(tip_ctrl_x, tip_ctrl_y, head_right_x, head_right_y);
        rays_pb.close();
    }

    if let Some(rays_path) = rays_pb.finish() {
        // The black outline stroke is the widest thing the rays draw.
        stroke_recorded(
            canvas,
            bounds,
            &rays_path,
            (0, 0, 0),
            4.5 * effect_scale,
            255,
        );
        fill_inked(canvas, bounds, &rays_path, (r_col, g_col, b_col), 255);
    }

    if b.heat_at_spawn >= 2.2 {
        if let Some((arc_start_rad, arc_sweep_rad)) = b.arc {
            let p = (b.age / b.max_age).clamp(0.0, 1.0);
            let ease_out = 1.0 - (1.0 - p).powi(3);
            let arc_pop = (p * 4.5).min(1.0) * (1.0 - p.powi(2));

            if arc_pop > 0.1 {
                let arc_r = (10.0 + ease_out * 22.0 * heat_factor) * effect_scale;
                let current_sweep = arc_sweep_rad * arc_pop;
                let center_angle = arc_start_rad + arc_sweep_rad * 0.5;
                let a0 = center_angle - current_sweep * 0.5;

                let mut arc_pb = PathBuilder::new();
                let steps = 10;
                for s in 0..=steps {
                    let a = a0 + current_sweep * (s as f32 / steps as f32);
                    let px = cx + a.cos() * arc_r;
                    let py = cy + a.sin() * arc_r;
                    if s == 0 {
                        arc_pb.move_to(px, py);
                    } else {
                        arc_pb.line_to(px, py);
                    }
                }

                if let Some(arc_path) = arc_pb.finish() {
                    let arc_thick =
                        (2.5 + b.heat_at_spawn * 0.25).min(5.5) * arc_pop * effect_scale;
                    stroke_inked(
                        canvas,
                        bounds,
                        &arc_path,
                        (r_col, g_col, b_col),
                        arc_thick + 3.8 * effect_scale,
                        arc_thick,
                        255,
                    );
                }
            }
        }
    }
}

fn draw_winter_burst(
    canvas: &mut Pixmap,
    b: &ImpactBurst,
    effect_scale: f32,
    bounds: &mut DrawBounds,
) {
    let cx = HOTSPOT_X as f32;
    let cy = HOTSPOT_Y as f32;
    let heat_factor = 1.0 + b.heat_at_spawn * HEAT_GROWTH;
    let (r_col, g_col, b_col) = winter_color(b.heat_at_spawn);

    for shard in &b.shards {
        let local_age = b.age - shard.delay;
        if local_age <= 0.0 {
            continue;
        }
        let local_max = b.max_age - shard.delay;
        let (p, ease_out, pop_env) = shard_envelope(local_age, local_max);

        let travel = (10.0 + ease_out * 30.0 * heat_factor * shard.speed_mult) * effect_scale;
        let drop = p * p * 26.0 * effect_scale;
        let fx = cx + shard.angle.cos() * travel;
        let fy = cy + shard.angle.sin() * travel + drop;
        let radius = (9.0 + b.heat_at_spawn * 0.8) * shard.length_mult * pop_env * effect_scale;
        if radius < 1.5 {
            continue;
        }
        let rotation = shard.angle + shard.angular_vel * local_age * 2.5;

        let mut ink = PathBuilder::new();
        let mut dots = PathBuilder::new();
        add_snowflake(&mut ink, &mut dots, fx, fy, radius, rotation);

        if let Some(ink_path) = ink.finish() {
            // The outline stroke is the widest thing the snowflake draws.
            stroke_inked(
                canvas,
                bounds,
                &ink_path,
                (r_col, g_col, b_col),
                (radius * 0.14).max(0.9),
                (radius * 0.07).max(0.5),
                255,
            );
        }

        if let Some(dot_path) = dots.finish() {
            fill_inked(canvas, bounds, &dot_path, (0, 0, 0), 255);
            let mut core = PathBuilder::new();
            core.push_circle(fx, fy, radius * 0.09);
            if let Some(core_path) = core.finish() {
                fill_inked(canvas, bounds, &core_path, (r_col, g_col, b_col), 255);
            }
        }
    }

    let p = (b.age / b.max_age).clamp(0.0, 1.0);
    let ease_out = 1.0 - (1.0 - p).powi(3);
    let ring_pop = (p * 4.5).min(1.0) * (1.0 - p.powi(2));
    if ring_pop > 0.1 {
        let ring_r = (8.0 + ease_out * 24.0 * heat_factor) * effect_scale;
        let mut ring = PathBuilder::new();
        let steps = 24;
        for s in 0..=steps {
            let a = std::f32::consts::TAU * (s as f32 / steps as f32);
            let px = cx + a.cos() * ring_r;
            let py = cy + a.sin() * ring_r;
            if s == 0 {
                ring.move_to(px, py);
            } else {
                ring.line_to(px, py);
            }
        }

        if let Some(ring_path) = ring.finish() {
            let thickness = (2.4 + b.heat_at_spawn * 0.22).min(5.0) * ring_pop * effect_scale;
            let alpha = (220.0 * ring_pop) as u8;
            stroke_inked(
                canvas,
                bounds,
                &ring_path,
                (r_col, g_col, b_col),
                thickness + 3.0 * effect_scale,
                thickness.max(0.5),
                alpha,
            );
        }
    }
}

fn rotate_local(cx: f32, cy: f32, lx: f32, ly: f32, cos_r: f32, sin_r: f32) -> (f32, f32) {
    (cx + lx * cos_r - ly * sin_r, cy + lx * sin_r + ly * cos_r)
}

fn draw_confetti_burst(
    canvas: &mut Pixmap,
    b: &ImpactBurst,
    effect_scale: f32,
    bounds: &mut DrawBounds,
) {
    let cx = HOTSPOT_X as f32;
    let cy = HOTSPOT_Y as f32;
    let heat_factor = 1.0 + b.heat_at_spawn * 0.08;

    for shard in &b.shards {
        let local_age = b.age - shard.delay;
        if local_age <= 0.0 {
            continue;
        }
        let local_max = b.max_age - shard.delay;
        let (p, ease_out, pop_env) = shard_envelope(local_age, local_max);

        let dist = (10.0 + ease_out * 30.0 * heat_factor * shard.speed_mult) * effect_scale;
        let sway = (p * 7.0 + shard.phase).sin() * 5.0 * effect_scale;
        let px = cx + shard.angle.cos() * dist + sway;
        let py = cy + shard.angle.sin() * dist + p * p * 40.0 * effect_scale;
        let sz = (11.5 + b.heat_at_spawn * 0.85) * shard.length_mult * pop_env * effect_scale;
        if sz < 1.2 {
            continue;
        }

        let rot = shard.angle + shard.angular_vel * local_age * 3.0;
        let (cos_r, sin_r) = (rot.cos(), rot.sin());
        let flip = (local_age * 14.0 + shard.phase).cos().abs().max(0.32);
        let color = CONFETTI_COLORS[shard.color_index as usize];
        let outline_w = 3.2 * effect_scale;
        let alpha = ((1.0 - p.powf(2.6)) * 255.0) as u8;

        match shard.variant % 3 {
            0 => {
                // Outlined tumbling rectangle.
                let hw = sz * 0.7;
                let hh = sz * 0.42 * flip;
                let mut pb = PathBuilder::new();
                let (x0, y0) = rotate_local(px, py, -hw, -hh, cos_r, sin_r);
                let (x1, y1) = rotate_local(px, py, hw, -hh, cos_r, sin_r);
                let (x2, y2) = rotate_local(px, py, hw, hh, cos_r, sin_r);
                let (x3, y3) = rotate_local(px, py, -hw, hh, cos_r, sin_r);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
                pb.line_to(x3, y3);
                pb.close();
                if let Some(path) = pb.finish() {
                    fill_outlined(canvas, bounds, &path, color, outline_w, alpha);
                }
            }
            1 => {
                // Outlined tumbling triangle.
                let top_y = -sz * 0.7 * flip;
                let bot_y = sz * 0.55 * flip;
                let hw = sz * 0.65;
                let mut pb = PathBuilder::new();
                let (x0, y0) = rotate_local(px, py, 0.0, top_y, cos_r, sin_r);
                let (x1, y1) = rotate_local(px, py, hw, bot_y, cos_r, sin_r);
                let (x2, y2) = rotate_local(px, py, -hw, bot_y, cos_r, sin_r);
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
                pb.close();
                if let Some(path) = pb.finish() {
                    fill_outlined(canvas, bounds, &path, color, outline_w, alpha);
                }
            }
            _ => {
                // Curved ribbon arc.
                let mut pb = PathBuilder::new();
                let (x0, y0) = rotate_local(px, py, -sz, 0.0, cos_r, sin_r);
                let (xc, yc) = rotate_local(px, py, 0.0, -sz * 0.7 * flip, cos_r, sin_r);
                let (x1, y1) = rotate_local(px, py, sz, 0.0, cos_r, sin_r);
                pb.move_to(x0, y0);
                pb.quad_to(xc, yc, x1, y1);
                if let Some(path) = pb.finish() {
                    let core_w = (3.6 * effect_scale).max(0.8);
                    stroke_inked(
                        canvas,
                        bounds,
                        &path,
                        color,
                        core_w + 3.2 * effect_scale,
                        core_w,
                        alpha,
                    );
                }
            }
        }
    }
}

fn draw_sakura_burst(
    canvas: &mut Pixmap,
    b: &ImpactBurst,
    effect_scale: f32,
    bounds: &mut DrawBounds,
) {
    let cx = HOTSPOT_X as f32;
    let cy = HOTSPOT_Y as f32;
    let heat_factor = 1.0 + b.heat_at_spawn * 0.08;
    let color = sakura_color(b.heat_at_spawn);

    for shard in &b.shards {
        let local_age = b.age - shard.delay;
        if local_age <= 0.0 {
            continue;
        }
        let local_max = b.max_age - shard.delay;
        let (p, ease_out, pop_env) = shard_envelope(local_age, local_max);

        let dist = (10.0 + ease_out * 28.0 * heat_factor * shard.speed_mult) * effect_scale;
        let sway = (p * 6.5 + shard.phase).sin() * 13.0 * effect_scale;
        let px = cx + shard.angle.cos() * dist + sway;
        let py = cy + shard.angle.sin() * dist + p * p * 38.0 * effect_scale;
        let sz = (12.5 + b.heat_at_spawn * 0.9) * shard.length_mult * pop_env * effect_scale;
        if sz < 1.2 {
            continue;
        }

        let rot =
            shard.angle + shard.angular_vel * local_age * 2.0 + (p * 5.0 + shard.phase).sin() * 0.5;
        let (cos_r, sin_r) = (rot.cos(), rot.sin());
        let alpha = ((1.0 - p.powf(2.5)) * 255.0) as u8;

        let mut pb = PathBuilder::new();
        let (x0, y0) = rotate_local(px, py, 0.0, sz * 0.85, cos_r, sin_r);
        let (lc1x, lc1y) = rotate_local(px, py, -sz * 0.95, sz * 0.2, cos_r, sin_r);
        let (lc2x, lc2y) = rotate_local(px, py, -sz * 0.8, -sz * 0.9, cos_r, sin_r);
        let (ltx, lty) = rotate_local(px, py, -sz * 0.22, -sz * 0.72, cos_r, sin_r);
        let (nx, ny) = rotate_local(px, py, 0.0, -sz * 0.42, cos_r, sin_r);
        let (rtx, rty) = rotate_local(px, py, sz * 0.22, -sz * 0.72, cos_r, sin_r);
        let (rc1x, rc1y) = rotate_local(px, py, sz * 0.8, -sz * 0.9, cos_r, sin_r);
        let (rc2x, rc2y) = rotate_local(px, py, sz * 0.95, sz * 0.2, cos_r, sin_r);
        pb.move_to(x0, y0);
        pb.cubic_to(lc1x, lc1y, lc2x, lc2y, ltx, lty);
        pb.line_to(nx, ny);
        pb.line_to(rtx, rty);
        pb.cubic_to(rc1x, rc1y, rc2x, rc2y, x0, y0);
        pb.close();

        if let Some(path) = pb.finish() {
            fill_outlined(canvas, bounds, &path, color, 3.2 * effect_scale, alpha);
        }
    }
}

fn draw_ripple_burst(
    canvas: &mut Pixmap,
    b: &ImpactBurst,
    effect_scale: f32,
    bounds: &mut DrawBounds,
) {
    let cx = HOTSPOT_X as f32;
    let cy = HOTSPOT_Y as f32;
    let heat_factor = 1.0 + b.heat_at_spawn * 0.16;
    let color = ripple_color(b.heat_at_spawn);

    let ring_count = if b.heat_at_spawn >= 7.0 {
        3
    } else if b.heat_at_spawn >= 2.0 {
        2
    } else {
        1
    };

    for i in 0..ring_count {
        let stagger = i as f32 * 0.055;
        let span = (b.max_age - stagger).max(0.05);
        let rp = ((b.age - stagger) / span).clamp(0.0, 1.0);
        if rp <= 0.0 || rp >= 1.0 {
            continue;
        }
        let ease_out = 1.0 - (1.0 - rp).powi(3);
        let alpha = ((1.0 - rp * rp) * 255.0) as u8;
        let radius = (7.0 + ease_out * (34.0 + i as f32 * 7.0) * heat_factor * 0.85) * effect_scale;
        let thickness = ((3.6 - rp * 2.2) * effect_scale).max(1.0);

        let mut ring = PathBuilder::new();
        ring.push_circle(cx, cy, radius);

        if let Some(ring_path) = ring.finish() {
            stroke_inked(
                canvas,
                bounds,
                &ring_path,
                color,
                thickness + 2.6 * effect_scale,
                thickness,
                alpha,
            );
        }
    }

    for shard in &b.shards {
        let local_age = b.age - shard.delay;
        if local_age <= 0.0 {
            continue;
        }
        let local_max = b.max_age - shard.delay;
        let (p, ease_out, pop_env) = shard_envelope(local_age, local_max);

        let dist = (14.0 + ease_out * 30.0 * shard.speed_mult) * effect_scale;
        let px = cx + shard.angle.cos() * dist;
        let py = cy + shard.angle.sin() * dist + p * p * 10.0 * effect_scale;
        let r = 2.8 * pop_env * effect_scale;
        if r < 1.0 {
            continue;
        }
        let alpha = (pop_env * 255.0) as u8;
        let mut pb = PathBuilder::new();
        pb.push_circle(px, py, r);
        if let Some(path) = pb.finish() {
            fill_outlined(canvas, bounds, &path, color, 1.8 * effect_scale, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        add_snowflake, fill_inked, hand_svg, ripple_color, sakura_color, stroke_recorded,
        winter_color, DirtyRect, DrawBounds, ImpactIntensity, TapAnimator, TapEffect, CANVAS_SIZE,
    };
    use crate::hand_art::{HandStyle, HAND_STYLES};
    use crate::tap_effect::TAP_EFFECTS;
    use resvg::usvg::{Options, Resolvers, Tree};
    use tiny_skia::{PathBuilder, Pixmap, Rect};

    /// Renders a frame into a fresh buffer and checks the dirty-region
    /// invariant on its own terms: every visible canvas pixel is inside the
    /// tracked dirty rectangle, and nothing outside it was written to the
    /// destination buffer.
    fn render_and_check(
        animator: &mut TapAnimator,
        dpi_scale: f32,
        user_scale: f32,
        style: HandStyle,
    ) -> DirtyRect {
        let mut dst = vec![0u8; (CANVAS_SIZE * CANVAS_SIZE * 4) as usize];
        let dirty = animator.render_bgra(&mut dst, dpi_scale, user_scale, style, true);

        let canvas = animator.canvas_data();
        for y in 0..CANVAS_SIZE as i32 {
            for x in 0..CANVAS_SIZE as i32 {
                let offset = (y as usize * CANVAS_SIZE as usize + x as usize) * 4;
                if canvas[offset + 3] != 0 {
                    assert!(
                        dirty.contains_point(x, y),
                        "visible canvas pixel ({x}, {y}) outside the dirty rect {dirty:?}"
                    );
                }
                if !dirty.contains_point(x, y) {
                    assert_eq!(
                        &dst[offset..offset + 4],
                        &[0, 0, 0, 0],
                        "destination pixel ({x}, {y}) outside the dirty rect was written"
                    );
                }
            }
        }
        dirty
    }

    #[test]
    fn ink_helpers_record_the_reach_of_what_they_draw() {
        // A horizontal line at y=100 from x=20 to x=120: the ink can only
        // extend sideways from it by half the stroke width.
        let mut ink = PathBuilder::new();
        ink.move_to(20.0, 100.0);
        ink.line_to(120.0, 100.0);
        let path = ink.finish().expect("line path");

        let mut canvas = Pixmap::new(256, 256).expect("canvas");
        let mut bounds = DrawBounds::default();
        stroke_recorded(&mut canvas, &mut bounds, &path, (255, 255, 255), 10.0, 255);
        let recorded = bounds.bounds.expect("stroke bounds");
        assert!(recorded.left() <= 15.0);
        assert!(recorded.right() >= 125.0);
        assert!(recorded.top() <= 95.0);
        assert!(recorded.bottom() >= 105.0);

        let mut filled = DrawBounds::default();
        fill_inked(&mut canvas, &mut filled, &path, (255, 255, 255), 255);
        let recorded = filled.bounds.expect("fill bounds");
        assert!(recorded.left() <= 20.0 && recorded.right() >= 120.0);
        assert!(recorded.top() >= 95.0 && recorded.bottom() <= 105.0);
    }

    #[test]
    fn dirty_rect_union_covers_both_rectangles() {
        let a = DirtyRect::from_ltrb(10, 20, 30, 40);
        let b = DirtyRect::from_ltrb(50, 5, 60, 25);
        assert_eq!(a.union(b), DirtyRect::from_ltrb(10, 5, 60, 40));
        assert_eq!(b.union(a), a.union(b));
        assert_eq!(a.union(DirtyRect::EMPTY), a);
        assert_eq!(DirtyRect::EMPTY.union(a), a);
    }

    #[test]
    fn dirty_rect_pads_then_clips_to_the_canvas() {
        let padded = DirtyRect::from_ltrb(2, 3, 10, 12)
            .padded(4)
            .clipped(CANVAS_SIZE as i32, CANVAS_SIZE as i32);
        assert_eq!(padded, DirtyRect::from_ltrb(0, 0, 14, 16));

        let corner = DirtyRect::from_ltrb(505, 505, 512, 512)
            .padded(8)
            .clipped(CANVAS_SIZE as i32, CANVAS_SIZE as i32);
        assert_eq!(corner, DirtyRect::from_ltrb(497, 497, 512, 512));
    }

    #[test]
    fn dirty_rect_clipping_can_empty_a_rect() {
        let off_left = DirtyRect::from_ltrb(-50, 10, -10, 30)
            .padded(4)
            .clipped(CANVAS_SIZE as i32, CANVAS_SIZE as i32);
        assert!(off_left.is_empty());
        let off_right = DirtyRect::from_ltrb(520, 10, 540, 30)
            .padded(4)
            .clipped(CANVAS_SIZE as i32, CANVAS_SIZE as i32);
        assert!(off_right.is_empty());
    }

    #[test]
    fn dirty_rect_from_bounds_rounds_outward() {
        let rect = Rect::from_ltrb(10.2, 20.7, 30.1, 40.9);
        assert_eq!(
            DirtyRect::from_bounds(rect),
            DirtyRect::from_ltrb(10, 20, 31, 41)
        );
        assert!(DirtyRect::from_bounds(None).is_empty());
    }

    #[test]
    fn dirty_rect_contains_its_own_pixels_but_not_the_far_edge() {
        let rect = DirtyRect::from_ltrb(10, 20, 30, 40);
        assert!(rect.contains_point(10, 20));
        assert!(rect.contains_point(29, 39));
        assert!(!rect.contains_point(30, 39));
        assert!(!rect.contains_point(29, 40));
        assert!(!rect.contains_point(9, 20));
    }

    #[test]
    fn dirty_rect_contains_every_visible_pixel_across_states_and_styles() {
        // Check every registered hand style's settled resting bounds.
        for index in 0..HAND_STYLES.len() {
            let style = HandStyle::from_index(index as u8);
            let mut animator = TapAnimator::new();
            render_and_check(&mut animator, 1.0, 1.0, style);
        }

        // Check mid-tap and high-DPI/size scaling on CLASSIC and a non-classic wide/tall style.
        for style in [HandStyle::CLASSIC, HandStyle::FOAM_FINGER] {
            let mut animator = TapAnimator::new();
            animator.tap(TapEffect::COMIC, ImpactIntensity::MEDIUM);
            for _ in 0..3 {
                animator.step(0.016, 1.0);
            }
            render_and_check(&mut animator, 1.0, 1.0, style);
            for _ in 0..3 {
                animator.decay_heat(0.016);
                animator.step(0.016, 1.0);
            }
            render_and_check(&mut animator, 1.5, 1.75, style);
        }

        // Check every registered tap effect at 0.016s steps (render early and mid burst).
        for index in 0..TAP_EFFECTS.len() {
            let effect = TapEffect::from_index(index as u8);
            let mut animator = TapAnimator::new();
            animator.tap(effect, ImpactIntensity::HIGH);
            for frame in 1..=6 {
                animator.step(0.016, 1.0);
                if frame == 3 || frame == 6 {
                    render_and_check(&mut animator, 1.0, 1.0, HandStyle::CLASSIC);
                }
            }
        }
    }

    #[test]
    fn clearing_only_the_previous_bounds_leaves_no_stale_pixels() {
        // Exercise distinct silhouette transitions between classic, round, and tall/wide styles.
        let transitions = [
            (HandStyle::CLASSIC, HandStyle::GINGERBREAD),
            (HandStyle::GINGERBREAD, HandStyle::FOAM_FINGER),
        ];
        for (other, style) in transitions {
            let mut animator = TapAnimator::new();
            render_and_check(&mut animator, 1.0, 1.0, other);
            render_and_check(&mut animator, 1.0, 1.0, style);

            let mut fresh = TapAnimator::new();
            let mut fresh_dst = vec![0u8; (CANVAS_SIZE * CANVAS_SIZE * 4) as usize];
            fresh.render_bgra(&mut fresh_dst, 1.0, 1.0, style, true);

            assert_eq!(
                animator.canvas_data(),
                fresh.canvas_data(),
                "the previous frame's pixels were not cleared before drawing the next frame"
            );
        }
    }

    #[test]
    fn every_hand_style_has_a_valid_svg() {
        for index in 0..HAND_STYLES.len() {
            let svg = hand_svg(HandStyle::from_index(index as u8));
            Tree::from_str(&svg, &Options::default(), &Resolvers::default())
                .unwrap_or_else(|error| panic!("hand style {index} has invalid SVG: {error}"));
        }
    }

    #[test]
    fn winter_color_shifts_from_white_to_ice_blue() {
        assert_eq!(winter_color(0.0), (255, 255, 255));
        assert_eq!(winter_color(12.0), (120, 190, 255));
        let mid = winter_color(6.0);
        assert!(mid.0 < 255 && mid.0 > 120);
        assert!(mid.1 < 255 && mid.1 > 190);
        assert_eq!(mid.2, 255);
    }

    #[test]
    fn sakura_and_ripple_colors_shift_with_heat() {
        assert_eq!(sakura_color(0.0), (255, 228, 238));
        assert_eq!(sakura_color(12.0), (244, 114, 182));
        assert_eq!(ripple_color(0.0), (255, 255, 255));
        assert_eq!(ripple_color(12.0), (56, 226, 255));
    }

    #[test]
    fn a_fresh_animator_is_at_rest_and_a_tap_starts_it() {
        let mut animator = TapAnimator::new();
        assert!(!animator.is_animating());
        animator.tap(TapEffect::COMIC, ImpactIntensity::MEDIUM);
        assert!(animator.is_animating());
    }

    #[test]
    fn heat_decays_on_the_wall_clock_even_without_frames() {
        let mut animator = TapAnimator::new();
        animator.tap(TapEffect::COMIC, ImpactIntensity::MEDIUM);
        let heat = animator.combo_heat;
        // Within the hold window after a tap, Combo Heat does not decay yet.
        animator.decay_heat(super::COMBO_HEAT_HOLD_SECS * 0.5);
        assert_eq!(animator.combo_heat, heat);
        // The next step exhausts the remaining hold window and decays for 0.15 s.
        let decay_dt = 0.15;
        animator.decay_heat(super::COMBO_HEAT_HOLD_SECS * 0.5 + decay_dt);
        assert!(
            (animator.combo_heat - heat * (-decay_dt * super::COMBO_HEAT_DECAY_RATE).exp()).abs()
                < 1e-6
        );
        animator.decay_heat(10.0);
        assert_eq!(animator.combo_heat, 0.0);
    }

    #[test]
    fn steps_alone_do_not_decay_heat() {
        let mut animator = TapAnimator::new();
        animator.tap(TapEffect::COMIC, ImpactIntensity::MEDIUM);
        let heat = animator.combo_heat;
        animator.step(0.016, 1.0);
        assert_eq!(animator.combo_heat, heat);
        // But a decayed heat changes the spring target the next step uses.
        animator.decay_heat(1.0);
        assert!(animator.combo_heat < heat);
    }

    #[test]
    fn a_tapped_animator_settles_again() {
        for index in 0..TAP_EFFECTS.len() {
            let effect = TapEffect::from_index(index as u8);
            let mut animator = TapAnimator::new();
            animator.tap(effect, ImpactIntensity::MEDIUM);
            for _ in 0..200 {
                animator.decay_heat(0.05);
                animator.step(0.05, 1.0);
            }
            assert_eq!(animator.combo_heat, 0.0);
            assert!(
                !animator.is_animating(),
                "effect {index} should have settled"
            );
        }
    }

    #[test]
    fn off_intensity_skips_burst_while_still_animating_hand() {
        let mut animator = TapAnimator::new();
        animator.tap(TapEffect::COMIC, ImpactIntensity::OFF);
        assert!(animator.bursts.is_empty());
        assert!(animator.is_animating());
        assert!(animator.combo_heat > 0.0);
    }

    #[test]
    fn a_snowflake_reaches_its_radius_and_has_a_centre_dot() {
        let mut ink = PathBuilder::new();
        let mut dots = PathBuilder::new();
        add_snowflake(&mut ink, &mut dots, 100.0, 100.0, 20.0, 0.0);

        let ink_bounds = ink.finish().expect("snowflake ink path").bounds();
        // Never wider than the arm length...
        assert!(ink_bounds.left() >= 80.0 - 0.5);
        assert!(ink_bounds.right() <= 120.0 + 0.5);
        assert!(ink_bounds.top() >= 80.0 - 0.5);
        assert!(ink_bounds.bottom() <= 120.0 + 0.5);
        // ...and reaching it along the arms at 0 and 180 degrees.
        assert!((ink_bounds.right() - 120.0).abs() < 0.5);
        assert!((ink_bounds.left() - 80.0).abs() < 0.5);

        let dot_bounds = dots.finish().expect("snowflake dot path").bounds();
        assert!((dot_bounds.width() - 2.0 * 20.0 * 0.11).abs() < 0.5);
        assert!((dot_bounds.height() - 2.0 * 20.0 * 0.11).abs() < 0.5);
    }

    fn visible_alpha_bounds(canvas: &[u8]) -> Option<(i32, i32, i32, i32)> {
        let size = CANVAS_SIZE as i32;
        let mut min_x = size;
        let mut min_y = size;
        let mut max_x = -1;
        let mut max_y = -1;
        for y in 0..size {
            for x in 0..size {
                let offset = (y as usize * CANVAS_SIZE as usize + x as usize) * 4;
                if canvas[offset + 3] != 0 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        (max_x >= min_x && max_y >= min_y).then_some((min_x, min_y, max_x, max_y))
    }

    #[test]
    fn every_hand_style_matches_classic_resting_footprint() {
        let mut dst = vec![0u8; (CANVAS_SIZE * CANVAS_SIZE * 4) as usize];
        let mut classic_anim = TapAnimator::new();
        classic_anim.render_bgra(&mut dst, 1.0, 1.0, HandStyle::CLASSIC, true);
        let (cx0, cy0, cx1, cy1) = visible_alpha_bounds(classic_anim.canvas_data()).unwrap();
        let classic_w = (cx1 - cx0 + 1) as f32;
        let classic_h = (cy1 - cy0 + 1) as f32;

        for index in 1..HAND_STYLES.len() {
            let style = HandStyle::from_index(index as u8);
            let mut animator = TapAnimator::new();
            animator.render_bgra(&mut dst, 1.0, 1.0, style, true);
            let (x0, y0, x1, y1) = visible_alpha_bounds(animator.canvas_data()).unwrap();
            let w_ratio = (x1 - x0 + 1) as f32 / classic_w;
            let h_ratio = (y1 - y0 + 1) as f32 / classic_h;
            assert!(
                (0.80..=1.25).contains(&w_ratio),
                "hand style '{}' width ratio {w_ratio:.2} outside 0.80..=1.25",
                style.binding().id
            );
            assert!(
                (0.80..=1.25).contains(&h_ratio),
                "hand style '{}' height ratio {h_ratio:.2} outside 0.80..=1.25",
                style.binding().id
            );
        }
    }

    #[test]
    fn impact_bursts_stay_within_canvas_at_max_heat() {
        let mut dst = vec![0u8; (CANVAS_SIZE * CANVAS_SIZE * 4) as usize];
        let max_edge = CANVAS_SIZE as i32 - 1;
        // Comic and Winter keep their original HEAT_GROWTH=0.24 curve, which can
        // graze the top edge (y=0) at max heat; guard the newer effects here.
        for effect in [TapEffect::CONFETTI, TapEffect::SAKURA, TapEffect::RIPPLE] {
            for _ in 0..2 {
                let mut animator = TapAnimator::new();
                animator.combo_heat = 12.0;
                animator.tap(effect, ImpactIntensity::MEDIUM);
                for frame in 1..=10 {
                    animator.step(0.032, 1.0);
                    if frame % 2 == 0 {
                        animator.render_bgra(&mut dst, 1.0, 1.0, HandStyle::CLASSIC, true);
                        let (x0, y0, x1, y1) =
                            visible_alpha_bounds(animator.canvas_data()).unwrap();
                        assert!(
                            x0 > 0 && y0 > 0 && x1 < max_edge && y1 < max_edge,
                            "effect '{}' clipped canvas edge at max heat: ({x0}, {y0})..=({x1}, {y1})",
                            effect.binding().id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn hidden_hand_clears_hand_and_still_renders_impact_bursts() {
        let mut animator = TapAnimator::new();
        let mut dst = vec![0u8; (CANVAS_SIZE * CANVAS_SIZE * 4) as usize];

        // First render with Hand visible draws opaque pixels.
        animator.render_bgra(&mut dst, 1.0, 1.0, HandStyle::CLASSIC, true);
        assert!(visible_alpha_bounds(animator.canvas_data()).is_some());

        // Switching Show Hand off clears the previous frame to transparent.
        animator.render_bgra(&mut dst, 1.0, 1.0, HandStyle::CLASSIC, false);
        assert!(visible_alpha_bounds(animator.canvas_data()).is_none());

        // Tapping while Show Hand is off still renders the Impact burst.
        animator.tap(TapEffect::COMIC, ImpactIntensity::MEDIUM);
        animator.step(0.032, 1.0);
        assert!(animator.has_bursts());
        animator.render_bgra(&mut dst, 1.0, 1.0, HandStyle::CLASSIC, false);
        assert!(visible_alpha_bounds(animator.canvas_data()).is_some());
    }
}
