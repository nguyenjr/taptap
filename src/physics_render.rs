use crate::hand_art::{HandArtParams, HandStyle, HAND_STYLES};
use crate::spring::Spring;
use crate::tap_effect::TapEffect;
use rand::Rng;
use resvg::usvg::{Options, Tree};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke,
    Transform,
};

pub const CANVAS_SIZE: u32 = 512;
pub const HOTSPOT_X: i32 = 180;
pub const HOTSPOT_Y: i32 = 150;

const SVG_TIP_X: f32 = 90.0;
const SVG_TIP_Y: f32 = 22.0;
const BASE_ANGLE_DEG: f32 = -22.0;
const BASE_HAND_SCALE: f32 = 0.45;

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

struct BurstShard {
    angle: f32,
    angular_vel: f32,
    length_mult: f32,
    speed_mult: f32,
    delay: f32,
}

struct ImpactBurst {
    age: f32,
    max_age: f32,
    heat_at_spawn: f32,
    effect: TapEffect,
    shards: Vec<BurstShard>,
    /// Shockwave arc: `(start_rad, sweep_rad)`. Comic only.
    arc: Option<(f32, f32)>,
}

pub struct PokeAnimator {
    hand_pixmaps: Vec<Pixmap>,
    canvas: Pixmap,
    poke_spring: Spring,
    tilt_spring: Spring,
    scale_spring: Spring,
    pub combo_heat: f32,
    bursts: Vec<ImpactBurst>,
}

impl PokeAnimator {
    pub fn new() -> Self {
        let opt = Options::default();
        let hand_pixmaps = HAND_STYLES
            .iter()
            .enumerate()
            .map(|(index, _)| {
                let svg = hand_svg(HandStyle::from_index(index as u8));
                let tree = Tree::from_str(&svg, &opt).expect("Valid embedded SVG");
                let mut pixmap = Pixmap::new(240, 320).unwrap();
                resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
                pixmap
            })
            .collect();

        Self {
            hand_pixmaps,
            canvas: Pixmap::new(CANVAS_SIZE, CANVAS_SIZE).unwrap(),
            poke_spring: Spring::new(0.0, 480.0, 14.0),
            tilt_spring: Spring::new(0.0, 380.0, 12.0),
            scale_spring: Spring::new(BASE_HAND_SCALE, 300.0, 11.0),
            combo_heat: 0.0,
            bursts: Vec::with_capacity(16),
        }
    }

    pub fn poke(&mut self, effect: TapEffect) {
        self.combo_heat = (self.combo_heat + 1.2).min(12.0);
        let intensity = 1.0 + self.combo_heat * 0.18;

        self.poke_spring
            .set(-12.0 * intensity.min(2.2), 620.0 * intensity);
        self.tilt_spring
            .set(10.0 * intensity.min(2.0), -360.0 * intensity);
        self.scale_spring.add_velocity(2.2);
        self.spawn_impact_burst(effect);
    }

    pub fn release(&mut self) {
        self.poke_spring.add_velocity(-140.0);
    }

    fn spawn_impact_burst(&mut self, effect: TapEffect) {
        let mut rng = rand::thread_rng();
        let tuning = effect.binding().burst;
        let num_shards = (tuning.shards_base + (self.combo_heat * tuning.shards_per_heat) as usize)
            .min(tuning.shards_max);

        let mut shards = Vec::with_capacity(num_shards);
        for i in 0..num_shards {
            let deg: f32 = rng.gen_range(0.0..360.0);

            let is_primary = i % 2 == 0;
            let length_mult = if is_primary {
                rng.gen_range(1.15..1.45)
            } else {
                rng.gen_range(0.65..0.90)
            };

            shards.push(BurstShard {
                angle: deg.to_radians(),
                angular_vel: rng.gen_range(-1.2..1.2),
                length_mult,
                speed_mult: rng.gen_range(0.7..1.4),
                delay: if is_primary {
                    0.0
                } else {
                    rng.gen_range(0.012..0.032)
                },
            });
        }

        let arc = (effect != TapEffect::WINTER).then(|| {
            let center = (-112.0f32 + rng.gen_range(-20.0..20.0)).to_radians();
            let sweep = rng.gen_range(55.0f32..95.0f32).to_radians();
            (center - sweep * 0.5, sweep)
        });

        self.bursts.push(ImpactBurst {
            age: 0.0,
            max_age: (0.19 + self.combo_heat * 0.012).min(0.32),
            heat_at_spawn: self.combo_heat,
            effect,
            shards,
            arc,
        });
    }

    /// Whether anything visible is still moving: an Impact burst alive or any
    /// spring unsettled. Combo Heat alone is not visible motion; it keeps
    /// decaying through [`Self::decay_heat`] without forcing frames.
    pub fn is_animating(&self) -> bool {
        !self.bursts.is_empty()
            || !self.poke_spring.is_settled()
            || !self.tilt_spring.is_settled()
            || !self.scale_spring.is_settled()
    }

    /// Decays Combo Heat for `dt` seconds without touching the springs, so its
    /// curve follows wall time even while the render thread is blocked.
    pub fn decay_heat(&mut self, dt: f32) {
        self.combo_heat *= (-dt * 1.6).exp();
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

        self.poke_spring.update(dt);
        self.tilt_spring.update(dt);
        self.scale_spring.update(dt);

        for b in &mut self.bursts {
            b.age += dt;
        }
        self.bursts.retain(|b| b.age < b.max_age);

        self.is_animating()
    }

    fn draw_impact_bursts(&mut self, effect_scale: f32) {
        for b in &self.bursts {
            if b.effect == TapEffect::WINTER {
                draw_winter_burst(&mut self.canvas, b, effect_scale);
            } else {
                draw_comic_burst(&mut self.canvas, b, effect_scale);
            }
        }
    }

    pub fn render_bgra(&mut self, dpi_scale: f32, user_scale: f32, hand_style: HandStyle) -> &[u8] {
        self.canvas.fill(Color::TRANSPARENT);

        let effect_scale = (dpi_scale * user_scale.sqrt()).clamp(0.6, 2.5);
        self.draw_impact_bursts(effect_scale);

        let total_scale = (self.scale_spring.value() * dpi_scale).clamp(0.20, 1.45);
        let poke_dist = self.poke_spring.value() * effect_scale;
        let angle_deg = BASE_ANGLE_DEG + self.tilt_spring.value().clamp(-35.0, 35.0);

        let rad = BASE_ANGLE_DEG.to_radians();
        let dir_x = rad.sin();
        let dir_y = -rad.cos();

        let transform = Transform::from_translate(-SVG_TIP_X, -SVG_TIP_Y)
            .post_scale(total_scale, total_scale)
            .post_rotate(angle_deg)
            .post_translate(
                HOTSPOT_X as f32 + poke_dist * dir_x,
                HOTSPOT_Y as f32 + poke_dist * dir_y,
            );

        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: tiny_skia::FilterQuality::Bilinear,
        };

        self.canvas.draw_pixmap(
            0,
            0,
            self.hand_pixmaps[hand_style.as_index()].as_ref(),
            &paint,
            transform,
            None,
        );

        let data = self.canvas.data_mut();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        self.canvas.data()
    }
}

const HEAT_GROWTH: f32 = 0.24;

fn winter_color(heat: f32) -> (u8, u8, u8) {
    let t = (heat / 12.0).clamp(0.0, 1.0);
    (255 - (135.0 * t) as u8, 255 - (65.0 * t) as u8, 255)
}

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

fn stroke_inked(
    canvas: &mut Pixmap,
    path: &Path,
    color: (u8, u8, u8),
    outline_width: f32,
    core_width: f32,
    alpha: u8,
) {
    let (r, g, b) = color;
    canvas.stroke_path(
        path,
        &solid_paint(0, 0, 0, alpha),
        &round_stroke(outline_width),
        Transform::default(),
        None,
    );
    canvas.stroke_path(
        path,
        &solid_paint(r, g, b, alpha),
        &round_stroke(core_width),
        Transform::default(),
        None,
    );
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

fn draw_comic_burst(canvas: &mut Pixmap, b: &ImpactBurst, effect_scale: f32) {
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
        canvas.stroke_path(
            &rays_path,
            &solid_paint(0, 0, 0, 255),
            &round_stroke(4.5 * effect_scale),
            Transform::default(),
            None,
        );
        canvas.fill_path(
            &rays_path,
            &solid_paint(r_col, g_col, b_col, 255),
            FillRule::Winding,
            Transform::default(),
            None,
        );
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

fn draw_winter_burst(canvas: &mut Pixmap, b: &ImpactBurst, effect_scale: f32) {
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
            stroke_inked(
                canvas,
                &ink_path,
                (r_col, g_col, b_col),
                (radius * 0.14).max(0.9),
                (radius * 0.07).max(0.5),
                255,
            );
        }

        if let Some(dot_path) = dots.finish() {
            canvas.fill_path(
                &dot_path,
                &solid_paint(0, 0, 0, 255),
                FillRule::Winding,
                Transform::default(),
                None,
            );
            let mut core = PathBuilder::new();
            core.push_circle(fx, fy, radius * 0.09);
            if let Some(core_path) = core.finish() {
                canvas.fill_path(
                    &core_path,
                    &solid_paint(r_col, g_col, b_col, 255),
                    FillRule::Winding,
                    Transform::default(),
                    None,
                );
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
                &ring_path,
                (r_col, g_col, b_col),
                thickness + 3.0 * effect_scale,
                thickness.max(0.5),
                alpha,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        add_snowflake, hand_svg, winter_color, PokeAnimator, TapEffect, CANVAS_SIZE, HOTSPOT_X,
        HOTSPOT_Y,
    };
    use crate::hand_art::{HandStyle, HAND_STYLES};
    use resvg::usvg::{Options, Tree};
    use tiny_skia::PathBuilder;

    #[test]
    fn hotspot_and_canvas_are_unchanged() {
        assert_eq!(CANVAS_SIZE, 512);
        assert_eq!(HOTSPOT_X, 180);
        assert_eq!(HOTSPOT_Y, 150);
    }

    #[test]
    fn every_hand_style_has_a_valid_svg() {
        for index in 0..HAND_STYLES.len() {
            let svg = hand_svg(HandStyle::from_index(index as u8));
            Tree::from_str(&svg, &Options::default())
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
    fn a_fresh_animator_is_at_rest_and_a_poke_starts_it() {
        let mut animator = PokeAnimator::new();
        assert!(!animator.is_animating());
        animator.poke(TapEffect::COMIC);
        assert!(animator.is_animating());
    }

    #[test]
    fn heat_decays_on_the_wall_clock_even_without_frames() {
        let mut animator = PokeAnimator::new();
        animator.poke(TapEffect::COMIC);
        let heat = animator.combo_heat;
        animator.decay_heat(0.5);
        assert!((animator.combo_heat - heat * (-0.8f32).exp()).abs() < 1e-6);
        animator.decay_heat(10.0);
        assert_eq!(animator.combo_heat, 0.0);
    }

    #[test]
    fn steps_alone_do_not_decay_heat() {
        let mut animator = PokeAnimator::new();
        animator.poke(TapEffect::COMIC);
        let heat = animator.combo_heat;
        animator.step(0.016, 1.0);
        assert_eq!(animator.combo_heat, heat);
        // But a decayed heat changes the spring target the next step uses.
        animator.decay_heat(1.0);
        assert!(animator.combo_heat < heat);
    }

    #[test]
    fn a_poked_animator_settles_again() {
        let mut animator = PokeAnimator::new();
        animator.poke(TapEffect::WINTER);
        for _ in 0..200 {
            animator.decay_heat(0.05);
            animator.step(0.05, 1.0);
        }
        assert_eq!(animator.combo_heat, 0.0);
        assert!(!animator.is_animating(), "everything should have settled");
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
}
