//! The star thanks' one burst: canvas-confetti's physics with web's options (160 pieces, a full
//! circle at 38, gravity 1.6, 140 ticks from 83% across and 15% down), each piece the turned
//! quad or ellipse its canvas draws, all in one shape. It redraws at 60 Hz for its 2.3 s, then
//! stops; reduced motion skips it, as `disableForReducedMotion` does.

use std::f32::consts::PI;
use std::time::Duration;

use rune::{Color, Cx, El, Shape, canvas};

use crate::App;

const PARTICLES: u32 = 160;
const SPREAD: f32 = 360.;
const START_VELOCITY: f32 = 38.;
const GRAVITY: f32 = 1.6;
const TICKS: u32 = 140;
const ORIGIN: (f32, f32) = (0.83, 0.15);
const DECAY: f32 = 0.9;
/// canvas-confetti steps once per 60 Hz frame.
const TICK_MS: i64 = 1000 / 60;
/// canvas-confetti's default colours.
const COLORS: [u32; 7] = [0x26ccff, 0xa25afd, 0xff5e7e, 0x88ff5a, 0xfcff42, 0xffa62d, 0xff36ff];

#[derive(Default)]
pub struct Ui {
    /// When the burst started and the seed its pieces come from.
    burst: Option<(i64, u64)>,
    /// A scene's frozen tick.
    pinned: Option<u32>,
}

pub fn burst(s: &mut App) {
    let now = crate::data::now_ms();
    s.ui.shell.confetti.burst = Some((now, now as u64));
}

/// The tick drawn `elapsed` ms in, from 1 (the first frame); `None` once it has ended.
fn tick_at(elapsed: i64) -> Option<u32> {
    let tick = 1 + (elapsed.max(0) / TICK_MS) as u32;
    (tick <= TICKS).then_some(tick)
}

fn tick(s: &App) -> Option<(u32, u64)> {
    let (start, seed) = s.ui.shell.confetti.burst?;
    let tick = s.ui.shell.confetti.pinned.or_else(|| tick_at(crate::data::now_ms() - start))?;
    Some((tick, seed))
}

pub fn poll(s: &mut App, tx: &mut rune::Tx) -> bool {
    if s.ui.shell.confetti.burst.is_none() || s.ui.shell.confetti.pinned.is_some() {
        return false;
    }
    if tick(s).is_none() {
        s.ui.shell.confetti.burst = None;
    } else {
        tx.wake_after(Duration::from_millis(TICK_MS as u64));
    }
    true
}

/// splitmix64: the same pieces for a seed, frame after frame.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
}

#[derive(Debug, PartialEq)]
struct Piece {
    /// The outline canvas-confetti fills: a fluttering quad, or a turned ellipse.
    points: Vec<[f32; 2]>,
    color: u32,
    alpha: f32,
}

/// Points around canvas `ellipse(x, y, rx, ry, rotation)`.
fn ellipse(centre: (f32, f32), radii: (f32, f32), rotation: f32) -> Vec<[f32; 2]> {
    let (sin, cos) = rotation.sin_cos();
    (0..16)
        .map(|k| {
            let t = k as f32 * PI / 8.;
            let (ex, ey) = (radii.0 * t.cos(), radii.1 * t.sin());
            [centre.0 + ex * cos - ey * sin, centre.1 + ex * sin + ey * cos]
        })
        .collect()
}

/// Piece `i` after `tick` updates of `randomPhysics` and `updateFetti`, in closed form.
fn piece(seed: u64, i: u32, tick: u32, origin: (f32, f32)) -> Piece {
    let mut random = Random(seed ^ (u64::from(i) << 32));
    let spread = SPREAD * PI / 180.;
    let angle = -PI / 2. + (0.5 * spread - random.next() * spread);
    let velocity = START_VELOCITY * 0.5 + random.next() * START_VELOCITY;
    let wobble0 = random.next() * 10.;
    let wobble_speed = (random.next() * 0.1 + 0.05).min(0.11);
    let tilt0 = (random.next() * 0.5 + 0.25) * PI;
    let flutter = random.next() + 2.;
    let round = random.next() < 0.5;
    let color = COLORS[(random.next() * COLORS.len() as f32) as usize % COLORS.len()];
    let n = tick as f32;
    let travelled = velocity * (1. - DECAY.powf(n)) / (1. - DECAY);
    let x = origin.0 + angle.cos() * travelled;
    let y = origin.1 + angle.sin() * travelled + GRAVITY * 3. * n;
    let wobble = wobble0 + n * wobble_speed;
    let (wobble_x, wobble_y) = (x + 10. * wobble.cos(), y + 10. * wobble.sin());
    let tilt = tilt0 + 0.1 * n;
    let (x1, y1) = (x + flutter * tilt.cos(), y + flutter * tilt.sin());
    let (x2, y2) = (wobble_x + flutter * tilt.cos(), wobble_y + flutter * tilt.sin());
    let alpha = 1. - (n - 1.) / TICKS as f32;
    let points = if round {
        ellipse((x, y), (((x2 - x1) * 0.6).abs(), ((y2 - y1) * 0.6).abs()), PI / 10. * wobble)
    } else {
        [[x, y], [wobble_x, y1], [x2, y2], [x1, wobble_y]].map(|[px, py]| [px.floor(), py.floor()]).to_vec()
    };
    Piece { points, color, alpha }
}

/// The burst's layer over the whole window: one shape of every piece, which takes no input.
pub fn view(s: &App, cx: &mut Cx<App>) -> Option<El> {
    let (tick, seed) = tick(s)?;
    if cx.is_reduced_motion() {
        return None;
    }
    let [w, h] = cx.layout_size("confetti").unwrap_or([0., 0.]);
    let origin = (w * ORIGIN.0, h * ORIGIN.1);
    let shape = (0..PARTICLES).map(|i| piece(seed, i, tick, origin)).fold(Shape::new(), |shape, p| {
        let channel = |shift: u32| ((p.color >> shift) & 0xff) as f32 / 255.;
        shape.fill(p.points, Color { r: channel(16), g: channel(8), b: channel(0), a: p.alpha.clamp(0., 1.) })
    });
    Some(canvas(shape).key("confetti").absolute(0., 0.).w_full().h_full().transition(rune::Transition::none()))
}

/// The burst half a second in.
pub(crate) fn scene(s: &mut App) {
    s.ui.shell.confetti = Ui { burst: Some((0, 7)), pinned: Some(30) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_burst_ends_on_its_own_after_its_ticks() {
        assert_eq!(tick_at(0), Some(1));
        assert_eq!(tick_at(TICK_MS * 139), Some(TICKS));
        assert_eq!(tick_at(TICK_MS * 140), None, "no frames after 140 ticks");
    }

    #[test]
    fn pieces_fly_out_from_the_origin_then_fall_and_fade() {
        let origin = (800., 120.);
        let centre = |p: &Piece| {
            let n = p.points.len() as f32;
            (p.points.iter().map(|q| q[0]).sum::<f32>() / n, p.points.iter().map(|q| q[1]).sum::<f32>() / n)
        };
        for i in 0..PARTICLES {
            let first = piece(9, i, 1, origin);
            let (cx, cy) = centre(&first);
            let reach = ((cx - origin.0).powi(2) + (cy - origin.1).powi(2)).sqrt();
            assert!(reach < START_VELOCITY * 1.5 + 4.8 + 14., "piece {i} starts near the origin ({reach})");
            assert_eq!(first.alpha, 1.);
            let last = piece(9, i, TICKS, origin);
            assert!(centre(&last).1 > cy, "gravity wins by the end");
            assert!(last.alpha < 0.01);
            assert_eq!(piece(9, i, 40, origin), piece(9, i, 40, origin), "a seed draws the same burst every frame");
        }
    }

    #[test]
    fn an_ellipse_turns_about_its_centre() {
        let points = ellipse((10., 20.), (6., 2.), PI / 2.);
        let [x, y] = points[0];
        assert!((x - 10.).abs() < 1e-4 && (y - 26.).abs() < 1e-4, "a quarter turn stands the long axis up: {x},{y}");
        let flat = ellipse((0., 0.), (6., 2.), 0.);
        assert!(flat.iter().all(|p| p[0].abs() <= 6. + 1e-4 && p[1].abs() <= 2. + 1e-4));
    }
}
