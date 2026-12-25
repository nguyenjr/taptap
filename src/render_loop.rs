//! The render thread: frame pacing (`FrameDecision`, `blocking_timeout`),
//! topmost upkeep, the render surface and the frame profiler.

use crate::overlay_state::{OverlayStateSnapshot, SnapshotCache};
use crate::physics_render::{TapAnimator, CANVAS_SIZE, HOTSPOT_X, HOTSPOT_Y};
use crate::status_window::{create_top_down_dib, monitor_dpi_scale};
use crate::{audio::AudioEngine, process_is_elevated, ForegroundWatch, HookContext, InputEvent};
use crossbeam_channel::{Receiver, Sender};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, MonitorFromPoint, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SetWindowPos, UpdateLayeredWindowIndirect, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSENDCHANGING, SWP_NOSIZE, ULW_ALPHA, UPDATELAYEREDWINDOWINFO, WM_APP,
};

/// How often `HWND_TOPMOST` is re-asserted while the Overlay is active, at most.
pub(crate) const TOPMOST_PERIOD: Duration = Duration::from_secs(1);

/// Safety timeout on the otherwise infinite idle wait: even a missed wake
/// self-heals within about a second instead of freezing the Overlay.
pub(crate) const IDLE_BACKSTOP: Duration = Duration::from_secs(1);

/// Posted by the render thread when the foreground window becomes more
/// elevated than this process: Windows stops delivering input to our
/// low-level hook (UIPI), so the Overlay pauses and the pointer is restored.
pub(crate) const WM_APP_PAUSE_INPUT: u32 = WM_APP + 1;
/// Posted when the foreground window is no longer more elevated.
pub(crate) const WM_APP_RESUME_INPUT: u32 = WM_APP + 2;
/// Posted when the pointer moves onto a different monitor while Presentation
/// Mode is active, so the UI thread can move the status pill to follow it.
pub(crate) const WM_APP_POINTER_MONITOR_CHANGED: u32 = WM_APP + 3;
/// Posted by a second launch of `taptap.exe` to focus the running instance's
/// Settings window instead of showing an "already running" modal.
pub(crate) const WM_APP_OPEN_SETTINGS: u32 = WM_APP + 4;

/// How long the render thread may block before it must wake again: the time
/// left until the next topmost re-assert while the Overlay is active (so the
/// re-assert also happens while blocked), never longer than the idle backstop.
pub(crate) fn blocking_timeout(active: bool, since_topmost: Option<Duration>) -> Duration {
    if !active {
        return IDLE_BACKSTOP;
    }
    let remaining =
        since_topmost.map_or(Duration::ZERO, |since| TOPMOST_PERIOD.saturating_sub(since));
    remaining.min(IDLE_BACKSTOP)
}

/// Keeps the Overlay window above everything else.
fn reassert_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING,
        );
    }
}

/// Re-asserts topmost and records when it happened, so the next re-assert is
/// due one `TOPMOST_PERIOD` later.
fn assert_topmost(hwnd: HWND, last_topmost: &mut Option<Instant>, now: Instant) {
    *last_topmost = Some(now);
    reassert_topmost(hwnd);
}

/// What the render loop should do next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FrameDecision {
    /// Nothing can change what is drawn; block until the wake event signals.
    WaitForWake,
    /// Paint a frame now.
    Paint,
}

/// Decides between painting and blocking until the next wake.
pub(crate) fn frame_decision(
    active: bool,
    animating: bool,
    changed: bool,
    painted: bool,
) -> FrameDecision {
    if !active {
        return FrameDecision::WaitForWake;
    }
    if painted && !(animating || changed) {
        return FrameDecision::WaitForWake;
    }
    FrameDecision::Paint
}

/// Frame costs and wall intervals collected while `TAPTAP_PROFILE` is set.
#[derive(Default)]
pub(crate) struct FrameProfiler {
    /// Render plus present time of each painted frame, in milliseconds.
    frames: Vec<f32>,
    /// Wall time between consecutive painted frames, in milliseconds.
    intervals: Vec<f32>,
}

impl FrameProfiler {
    const SUMMARY_EVERY: usize = 600;

    fn record(&mut self, dt: f32, interval: Option<f32>) {
        self.frames.push(dt * 1000.0);
        if let Some(interval) = interval {
            self.intervals.push(interval * 1000.0);
        }
    }

    fn should_summarize(&self) -> bool {
        self.frames.len() >= Self::SUMMARY_EVERY
    }

    /// Drains the samples and returns the summary line for the log.
    fn summarize(&mut self) -> String {
        let line = frame_summary(&self.frames, &self.intervals);
        self.frames.clear();
        self.intervals.clear();
        line
    }

    /// Drains a partial batch, if any, so short runs and shutdown still log
    /// a summary; returns the line to write, if there was anything pending.
    fn flush(&mut self) -> Option<String> {
        (!self.frames.is_empty()).then(|| self.summarize())
    }
}

/// Summarizes frame costs in milliseconds - count, mean, p95, max - plus the
/// achieved fps from the mean wall interval between painted frames. The frame
/// cost mean alone would only be a capacity ceiling: an idle wait between
/// frames does not make each frame cheaper.
fn frame_summary(frames: &[f32], intervals: &[f32]) -> String {
    if frames.is_empty() {
        return "frames=0".to_string();
    }
    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let count = sorted.len();
    let mean = sorted.iter().sum::<f32>() / count as f32;
    let p95 = sorted[((count as f32 * 0.95) as usize).min(count - 1)];
    let max = sorted[count - 1];
    let (interval, fps) = if intervals.is_empty() {
        ("n/a".to_string(), "n/a".to_string())
    } else {
        let interval = intervals.iter().sum::<f32>() / intervals.len() as f32;
        let fps = if interval > 0.0 {
            1000.0 / interval
        } else {
            0.0
        };
        (format!("{interval:.2}ms"), format!("{fps:.1}"))
    };
    format!(
        "frames={count} avg={mean:.2}ms p95={p95:.2}ms max={max:.2}ms interval={interval} fps={fps}"
    )
}

fn profile_enabled() -> bool {
    std::env::var_os("TAPTAP_PROFILE").is_some()
}

fn profile_log_path() -> std::path::PathBuf {
    let dir = std::env::var_os("TEMP")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("taptap-profile.log")
}

fn write_profile_summary(line: &str) {
    if cfg!(debug_assertions) {
        eprintln!("TapTap profile: {line}");
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(profile_log_path())
    {
        use std::io::Write;
        let _ = writeln!(file, "{line}");
    }
}

fn guard_render_thread(work: impl FnOnce(), on_failure: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        on_failure();
    }
}

pub(crate) const RENDER_FAILED_MESSAGE: &str = "The hand renderer stopped unexpectedly.";

pub(crate) struct RenderFailure {
    pub(crate) message: String,
    pub(crate) detail: Option<String>,
}

struct RenderResources {
    screen_dc: HDC,
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_obj: HGDIOBJ,
}

impl Drop for RenderResources {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.hbitmap);
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
        }
    }
}

pub(crate) fn spawn_render_thread(
    hwnd_raw: isize,
    rx: Receiver<InputEvent>,
    error_tx: Sender<RenderFailure>,
    ctx: Arc<HookContext>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let hwnd = HWND(hwnd_raw as *mut _);
        let panic_tx = error_tx.clone();
        guard_render_thread(
            || run_render_thread(hwnd, rx, error_tx, ctx),
            || {
                let _ = panic_tx.send(RenderFailure {
                    message: RENDER_FAILED_MESSAGE.to_string(),
                    detail: Some("render thread panicked".to_string()),
                });
                unsafe {
                    let _ = PostMessageW(hwnd, WM_APP, WPARAM(0), LPARAM(0));
                }
            },
        );
    })
}

fn run_render_thread(
    hwnd: HWND,
    rx: Receiver<InputEvent>,
    error_tx: Sender<RenderFailure>,
    ctx: Arc<HookContext>,
) {
    let mut animator = TapAnimator::new();
    let audio = AudioEngine::new();

    let (resources, bits_ptr) = unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);
        match create_top_down_dib(mem_dc, CANVAS_SIZE as i32, CANVAS_SIZE as i32) {
            Ok((hbitmap, bits_ptr)) => {
                let old_obj = SelectObject(mem_dc, hbitmap);
                (
                    Ok(RenderResources {
                        screen_dc,
                        mem_dc,
                        hbitmap,
                        old_obj,
                    }),
                    bits_ptr,
                )
            }
            Err(error) => {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                (Err(error), std::ptr::null_mut())
            }
        }
    };

    let (resources, bits_ptr) = match resources {
        Ok(resources) => (resources, bits_ptr),
        Err(error) => {
            if cfg!(debug_assertions) {
                eprintln!("TapTap: render surface error: {error:?}");
            }
            let _ = error_tx.send(RenderFailure {
                message: "Could not create the render surface.".to_string(),
                detail: Some(format!("{error:?}")),
            });
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP, WPARAM(0), LPARAM(0));
            }
            return;
        }
    };

    unsafe {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let mut last_tick = Instant::now();
        let mut profiler = profile_enabled().then(FrameProfiler::default);
        let mut last_paint: Option<Instant> = None;
        let mut painted = false;
        let mut last_position = (i32::MIN, i32::MIN);
        let mut last_present_position: Option<(i32, i32)> = None;
        let mut last_snapshot: Option<OverlayStateSnapshot> = None;
        let mut last_dpi: Option<(HMONITOR, f32)> = None;
        let mut last_topmost: Option<Instant> = None;
        let mut last_heat_tick = Instant::now();
        let mut snapshot_cache = SnapshotCache::new(&ctx.state);
        let self_elevated = process_is_elevated(GetCurrentProcessId()).unwrap_or(false);
        let mut foreground = ForegroundWatch::new();
        let mut input_paused = false;

        while ctx.running.load(Ordering::Relaxed) {
            let now = Instant::now();
            let snapshot = snapshot_cache.get(&ctx.state);

            let mut force_topmost = false;
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    InputEvent::LeftDown => {
                        animator.tap(snapshot.tap_effect, snapshot.impact_intensity);
                        audio.play_tap(animator.combo_heat, snapshot.sound, snapshot.volume);
                        force_topmost = true;
                    }
                    InputEvent::LeftUp => {
                        animator.release();
                        force_topmost = true;
                    }
                    InputEvent::RightEvent => {
                        force_topmost = true;
                    }
                    InputEvent::PreviewClickSound(preset) => {
                        audio.play_tap(0.0, preset, snapshot.volume);
                    }
                    InputEvent::PreviewImpact(effect, intensity) => {
                        if snapshot.active {
                            animator.tap(effect, intensity);
                            force_topmost = true;
                        }
                    }
                }
            }

            // Combo Heat follows wall time, not frames, so it keeps decaying
            // through blocked waits; only the Hand's look depends on it.
            animator.decay_heat((now - last_heat_tick).as_secs_f32());
            last_heat_tick = now;
            animator.retarget(snapshot.scale_pct as f32 / 100.0);

            // A more elevated foreground window (Task Manager, an admin
            // console) is invisible to the low-level hook, so the Hand would
            // freeze with the pointer hidden. Pause instead, and resume when
            // it is gone.
            let should_pause = foreground.should_pause(self_elevated);
            if should_pause != input_paused {
                input_paused = should_pause;
                let message = if input_paused {
                    WM_APP_PAUSE_INPUT
                } else {
                    WM_APP_RESUME_INPUT
                };
                let _ = PostMessageW(hwnd, message, WPARAM(0), LPARAM(0));
            }

            let (mx, my) = ctx.mouse_position();
            let changed = (mx, my) != last_position || last_snapshot != Some(snapshot);
            let animating = snapshot.active
                && if snapshot.show_hand {
                    animator.is_animating()
                } else {
                    animator.has_bursts()
                };

            // Topmost on input happens at once, even when the paint is paced;
            // otherwise it is re-asserted at most once per second while active.
            if snapshot.active && !input_paused && force_topmost {
                assert_topmost(hwnd, &mut last_topmost, now);
            }

            match frame_decision(
                snapshot.active && !input_paused,
                animating,
                changed,
                painted,
            ) {
                FrameDecision::WaitForWake => {
                    // Nothing to draw: block until the wake event signals.
                    // Every path that can change what is drawn signals it, so
                    // no wake is missed; the backstop only guards against a
                    // bug in one of those paths. While active, the wait is
                    // bounded by the remaining topmost period so the re-assert
                    // still happens while blocked.
                    summarize_profile(&mut profiler);
                    // The loop is about to block: flush a partial batch so a
                    // short run still logs a summary, and drop the interval
                    // baseline so the next summary measures consecutive
                    // painted frames rather than the idle gap.
                    flush_profile(&mut profiler);
                    last_paint = None;
                    let since_topmost = last_topmost.map(|at| now.saturating_duration_since(at));
                    let timeout = blocking_timeout(snapshot.active && !input_paused, since_topmost);
                    let signaled = ctx.wait_for_wake(timeout.as_millis() as u32);
                    // A timed-out wait while active means the topmost period
                    // elapsed during it: re-assert it now.
                    if !signaled && snapshot.active && !input_paused {
                        assert_topmost(hwnd, &mut last_topmost, Instant::now());
                    }
                    // Reset the animation clock so the next step uses a
                    // sensible dt, however long the wait was.
                    last_tick = Instant::now();
                    continue;
                }
                FrameDecision::Paint => {}
            }

            // At most once per second while painting.
            let topmost_due = last_topmost.is_none_or(|since| since.elapsed() >= TOPMOST_PERIOD);
            if topmost_due {
                assert_topmost(hwnd, &mut last_topmost, now);
            }

            // A frame is due. Advance the animation to now, then draw it.
            let dt = (now - last_tick).as_secs_f32().min(0.05);
            last_tick = now;
            animator.step(dt, snapshot.scale_pct as f32 / 100.0);
            summarize_profile(&mut profiler);

            painted = true;
            last_position = (mx, my);
            last_snapshot = Some(snapshot);

            let dpi_scale = {
                let monitor = MonitorFromPoint(POINT { x: mx, y: my }, MONITOR_DEFAULTTONEAREST);
                match last_dpi {
                    Some((cached, scale)) if cached == monitor => scale,
                    previous => {
                        let scale = monitor_dpi_scale(monitor);
                        last_dpi = Some((monitor, scale));
                        if previous.is_some() && snapshot.presentation {
                            let _ = PostMessageW(
                                hwnd,
                                WM_APP_POINTER_MONITOR_CHANGED,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        scale
                    }
                }
            };
            let user_scale = snapshot.scale_pct as f32 / 100.0;
            let dst_pt = POINT {
                x: mx - HOTSPOT_X,
                y: my - HOTSPOT_Y,
            };
            let position_changed = last_present_position != Some((dst_pt.x, dst_pt.y));
            let dst_slice =
                std::slice::from_raw_parts_mut(bits_ptr, (CANVAS_SIZE * CANVAS_SIZE * 4) as usize);
            let frame_start = Instant::now();
            let dirty = animator.render_bgra(
                dst_slice,
                dpi_scale,
                user_scale,
                snapshot.hand_style,
                snapshot.show_hand,
            );

            let wnd_size = SIZE {
                cx: CANVAS_SIZE as i32,
                cy: CANVAS_SIZE as i32,
            };
            let src_pt = POINT { x: 0, y: 0 };

            // Present only the dirty region when the window stayed put. While
            // it moves, the whole window is presented: dirty presentation at a
            // new position has not been proven artifact-free by hand yet.
            let dirty_rect = RECT {
                left: dirty.left(),
                top: dirty.top(),
                right: dirty.right(),
                bottom: dirty.bottom(),
            };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: resources.screen_dc,
                pptDst: (&dst_pt) as *const POINT,
                psize: (&wnd_size) as *const SIZE,
                hdcSrc: resources.mem_dc,
                pptSrc: (&src_pt) as *const POINT,
                crKey: COLORREF(0),
                pblend: (&blend) as *const BLENDFUNCTION,
                dwFlags: ULW_ALPHA,
                prcDirty: if position_changed || dirty.is_empty() {
                    std::ptr::null()
                } else {
                    &dirty_rect
                },
            };
            let _ = UpdateLayeredWindowIndirect(hwnd, &info);
            last_present_position = Some((dst_pt.x, dst_pt.y));
            if let Some(profiler) = &mut profiler {
                // The frame's own cost: render plus present, not the loop
                // interval (which would include the wait between frames).
                let interval =
                    last_paint.map(|at| frame_start.saturating_duration_since(at).as_secs_f32());
                profiler.record(frame_start.elapsed().as_secs_f32(), interval);
            }
            last_paint = Some(frame_start);
        }
        flush_profile(&mut profiler);
    }
    drop(resources);
}

/// Flushes the profiler's batch; the frame durations are recorded when drawn.
fn summarize_profile(profiler: &mut Option<FrameProfiler>) {
    if let Some(profiler) = profiler {
        if profiler.should_summarize() {
            let line = profiler.summarize();
            write_profile_summary(&line);
        }
    }
}

/// Writes a summary for a partial profiler batch, if any samples are pending.
fn flush_profile(profiler: &mut Option<FrameProfiler>) {
    if let Some(profiler) = profiler {
        if let Some(line) = profiler.flush() {
            write_profile_summary(&line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_render_worker_is_reported() {
        let mut reported = false;
        guard_render_thread(
            || std::panic::resume_unwind(Box::new(())),
            || reported = true,
        );
        assert!(reported);
    }

    #[test]
    fn frame_summary_reports_mean_p95_max_and_achieved_fps() {
        // Frame cost and wall interval differ: 25 ms average cost is a
        // capacity of 40 fps, but frames 40 ms apart are achieved at 25 fps.
        let line = frame_summary(&[10.0, 20.0, 30.0, 40.0], &[40.0, 40.0, 40.0]);
        assert_eq!(
            line,
            "frames=4 avg=25.00ms p95=40.00ms max=40.00ms interval=40.00ms fps=25.0"
        );
    }

    #[test]
    fn frame_summary_of_ninety_five_percent_picks_the_high_sample() {
        let mut frames: Vec<f32> = (1..=100).map(|n| n as f32).collect();
        frames.reverse();
        let line = frame_summary(&frames, &[16.0]);
        assert!(line.contains("p95=96.00ms"), "{line}");
        assert!(line.contains("max=100.00ms"), "{line}");
    }

    #[test]
    fn frame_summary_handles_empty_and_single_samples() {
        assert_eq!(frame_summary(&[], &[]), "frames=0");
        // A single painted frame has no interval yet, so no achieved fps.
        assert_eq!(
            frame_summary(&[16.0], &[]),
            "frames=1 avg=16.00ms p95=16.00ms max=16.00ms interval=n/a fps=n/a"
        );
    }

    #[test]
    fn profiler_summarizes_only_after_a_full_batch() {
        let mut profiler = FrameProfiler::default();
        for _ in 0..FrameProfiler::SUMMARY_EVERY - 1 {
            profiler.record(0.008, Some(0.016));
        }
        assert!(!profiler.should_summarize());
        profiler.record(0.008, Some(0.016));
        assert!(profiler.should_summarize());
        let line = profiler.summarize();
        assert!(line.starts_with("frames=600"), "{line}");
        assert!(line.contains("fps=62.5"), "{line}");
        assert!(!profiler.should_summarize(), "summarize drains the samples");
    }

    #[test]
    fn flush_reports_a_partial_batch_once() {
        let mut profiler = FrameProfiler::default();
        assert_eq!(profiler.flush(), None, "nothing pending, nothing written");
        profiler.record(0.008, None);
        let line = profiler.flush().expect("a partial batch is flushed");
        assert!(line.starts_with("frames=1"), "{line}");
        assert!(line.contains("fps=n/a"), "{line}");
        assert_eq!(profiler.flush(), None, "flush drains the samples");
    }

    #[test]
    fn an_inactive_overlay_waits_with_the_backstop_timeout() {
        assert_eq!(
            frame_decision(false, true, true, true),
            FrameDecision::WaitForWake
        );
        assert_eq!(blocking_timeout(false, None), IDLE_BACKSTOP);
        assert_eq!(
            blocking_timeout(false, Some(Duration::from_millis(900))),
            IDLE_BACKSTOP
        );
    }

    #[test]
    fn an_active_overlay_wakes_in_time_to_reassert_topmost() {
        // Fresh topmost: block for the remaining period, still bounded by the backstop.
        assert_eq!(blocking_timeout(true, Some(Duration::ZERO)), TOPMOST_PERIOD);
        assert_eq!(
            blocking_timeout(true, Some(Duration::from_millis(400))),
            Duration::from_millis(600)
        );
        // Overdue (or never asserted): wake at once to re-assert it.
        assert_eq!(
            blocking_timeout(true, Some(Duration::from_secs(2))),
            Duration::ZERO
        );
        assert_eq!(blocking_timeout(true, None), Duration::ZERO);
        // Never waits longer than the backstop.
        for age in [0, 250, 999, 1000, 5000] {
            assert!(blocking_timeout(true, Some(Duration::from_millis(age))) <= IDLE_BACKSTOP);
        }
    }

    #[test]
    fn a_settled_scene_waits_but_the_first_frame_paints() {
        assert_eq!(
            frame_decision(true, false, false, true),
            FrameDecision::WaitForWake
        );
        // The first frame always paints, even with nothing moving.
        assert_eq!(
            frame_decision(true, false, false, false),
            FrameDecision::Paint
        );
    }

    #[test]
    fn motion_or_change_paints_unpaced() {
        assert_eq!(
            frame_decision(true, true, false, true),
            FrameDecision::Paint
        );
        assert_eq!(
            frame_decision(true, false, true, true),
            FrameDecision::Paint
        );
    }
}
