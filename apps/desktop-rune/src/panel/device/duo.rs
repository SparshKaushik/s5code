//! Web `duoViewer.ts` and `duoSnap.ts` for the iPhone Duo's 3D view: the hinge eased to the
//! angle the device reports, the pose each stand, fold and rotation presents the Duo in, and the
//! views a turned Duo rests in, which ask the device for the display and rotation they show.

use std::f32::consts::{FRAC_PI_2, PI};

use serde_json::{Value, json};

use super::input::Screen;
use super::model::{DuoTouch, Mesh, Model};
use super::motion::{self, Quat, Vec3};

/// How long a requested display handoff may take before the view settles back on the shown one.
const HANDOFF_MS: f64 = 5000.;
const PINCH_IDLE_MS: f64 = 160.;
/// How long after a display activates a black feed frame counts as the native shutdown blank.
const SHUTDOWN_BLANK_MS: f64 = 1500.;

/// Web `startDuoVideo`'s feeds for a Duo readout: one elected feed (None) where the device hands
/// off between its displays, else each display's fixed feed.
pub fn feeds(screen: &Screen) -> Vec<Option<u32>> {
    if screen.supports_physical { vec![None] } else { vec![Some(1), Some(3)] }
}

/// Whether the feeds `running` (the elected one opened on display `elected`) must reopen for
/// readout `next`: the plan changed, or a handoff elected another surface, whose description
/// the open decoder lacks.
pub fn reopens(running: &[Option<u32>], elected: Option<u32>, next: &Screen) -> bool {
    running != feeds(next).as_slice() || (next.supports_physical && elected.is_some() && elected != next.screen_id)
}

/// Web `duoFrameMatches`: a feed frame of `(w, h)` has the shape of the display `screen` shows.
pub fn frame_matches((w, h): (u32, u32), screen: Option<(f64, f64)>) -> bool {
    let Some((width, height)) = screen else { return true };
    w > 0 && h > 0 && (f64::from(w) / f64::from(h) - width / height).abs() <= 1. / f64::from(h) + 1. / height
}

/// Web `frameUpdated`'s blank probe: the frame shrunk to 8×8 has no channel above 3.
pub fn blank((w, h): (u32, u32), rgba: &[u8]) -> bool {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return true;
    }
    (0..64).all(|cell| {
        let (cx, cy) = (cell % 8, cell / 8);
        let mut sum = [0u32; 3];
        for (sx, sy) in (0..16).map(|i| (i % 4, i / 4)) {
            let x = ((cx * 4 + sx) * 2 + 1) * w / 64;
            let y = ((cy * 4 + sy) * 2 + 1) * h / 64;
            let at = (y.min(h - 1) * w + x.min(w - 1)) * 4;
            for (c, total) in sum.iter_mut().enumerate() {
                *total += u32::from(rgba[at + c]);
            }
        }
        sum.iter().all(|&total| total <= 3 * 16)
    })
}

/// Whether a feed frame may replace the shown display's texture: it has the display's shape and,
/// while the display is `activating`, isn't the native shutdown blank.
pub fn accepts_frame(size: (u32, u32), rgba: &[u8], screen: Option<(f64, f64)>, activating: bool) -> bool {
    frame_matches(size, screen) && !(activating && blank(size, rgba))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum RestFace {
    Cover,
    #[default]
    Inside,
    Left,
    Right,
}

/// A view the Duo rests in, the rotation it shows its display in, and how far it may turn about y.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    pub rotation: Quat,
    pub face: RestFace,
    pub orientation: &'static str,
    pub yaw_limit: f32,
}

const ORIENTATIONS: [&str; 4] = ["portrait", "landscape_left", "portrait_upside_down", "landscape_right"];

/// The display an iPhone Duo readout shows: 1 the cover, 3 the inner.
pub fn panel(screen: &Screen) -> u8 {
    if screen.screen_id == Some(1) { 1 } else { 3 }
}

fn direction(m: &[f32; 16], v: Vec3) -> Vec3 {
    [0, 1, 2].map(|r| m[r] * v[0] + m[4 + r] * v[1] + m[8 + r] * v[2])
}

fn unit(v: Vec3) -> Vec3 {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l == 0. { v } else { v.map(|c| c / l) }
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `createDuoScene`'s `restFrames`: each face the Duo rests on, as its display's normal and up
/// with the hinge at `angle`; the inner panel's leaves too while it is half open.
pub fn rest_frames(model: &Model, angle: f32, panel: u8) -> Vec<(RestFace, Vec3, Vec3)> {
    let parts = model.parts(angle);
    let frame = |face, keep: &dyn Fn(&Mesh) -> bool| {
        let (mut normal, mut up) = ([0.; 3], [0.; 3]);
        for m in model.meshes.iter().filter(|m| keep(m)) {
            let part = &parts[usize::from(m.part.min(2))];
            if let Some(&n) = m.normals.first() {
                normal = add(normal, unit(direction(part, n)));
            }
            up = add(up, unit(direction(part, [0., 1., 0.])));
        }
        (face, unit(normal), unit(up))
    };
    if panel == 1 {
        return vec![frame(RestFace::Cover, &|m| m.panel == 1)];
    }
    let inside = frame(RestFace::Inside, &|m| m.panel == 3);
    if angle > 20. && angle < 165. {
        vec![inside, frame(RestFace::Left, &|m| m.panel == 3 && m.part == 1), frame(RestFace::Right, &|m| m.panel == 3 && m.part == 2)]
    } else {
        vec![inside]
    }
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn rest_pivot(model: &Model, angle: f32, face: RestFace) -> Vec3 {
    let parts = model.parts(angle);
    let panel = if face == RestFace::Cover { 1 } else { 3 };
    let half = match face { RestFace::Left => 1, RestFace::Right => 2, _ => 0 };
    let half = if angle > 20. && angle < 165. { half } else { 0 };
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for mesh in model.meshes.iter().filter(|m| m.panel == panel && (half == 0 || m.part == half)) {
        for &position in &mesh.positions {
            let p = super::model::point(&parts[usize::from(mesh.part.min(2))], position);
            for axis in 0..3 {
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
        }
    }
    if min[0].is_finite() { std::array::from_fn(|i| (min[i] + max[i]) / 2.) } else { [0.; 3] }
}

/// Critically damped center and distance, with clearance from the current bounds throughout.
#[derive(Default)]
pub struct Framing {
    spring: Option<FramingSpring>,
    moving: bool,
}

struct FramingSpring {
    position: Vec3,
    velocity: Vec3,
    target: Vec3,
    at: f64,
    held: bool,
}

impl Framing {
    pub fn fit((min, max): (Vec3, Vec3), aspect: f32) -> Vec3 {
        let tan_y = (super::model::FOV_Y / 2.).tan();
        let tan_x = tan_y * aspect;
        let size = ((max[0] - min[0]) / tan_x).max((max[1] - min[1]) / tan_y);
        [(min[0] + max[0]) / 2., (min[1] + max[1]) / 2., (size * 0.565 + max[2]).max(1.)]
    }

    pub fn step(&mut self, target: Vec3, now: f64, hold: bool, immediate: bool) -> bool {
        let spring = self.spring.get_or_insert(FramingSpring {
            position: target,
            velocity: [0.; 3],
            target,
            at: now,
            held: hold,
        });
        let dt = if spring.held { 0. } else { ((now - spring.at) / 1000.).max(0.) as f32 };
        spring.at = now;
        spring.held = hold;
        let before = spring.position;
        if hold {
            self.moving = false;
        } else if immediate || dt > 0.5 {
            (spring.position, spring.velocity, self.moving) = (target, [0.; 3], false);
        } else {
            const OMEGA: f32 = 14.;
            let decay = (-OMEGA * dt).exp();
            for i in 0..3 {
                let error = spring.position[i] - spring.target[i];
                let coefficient = spring.velocity[i] + OMEGA * error;
                spring.position[i] = spring.target[i] + (error + coefficient * dt) * decay;
                spring.velocity[i] = (spring.velocity[i] - OMEGA * coefficient * dt) * decay;
            }
            self.moving = distance(spring.position, target) > 0.0005
                || distance(spring.velocity, [0.; 3]) > 0.005;
            if !self.moving { (spring.position, spring.velocity) = (target, [0.; 3]); }
        }
        spring.target = target;
        spring.position != before
    }

    pub fn eye(&self, bounds: (Vec3, Vec3), aspect: f32) -> Vec3 {
        let mut eye = self.spring.as_ref().map_or_else(|| Self::fit(bounds, aspect), |spring| spring.position);
        let (min, max) = bounds;
        let tan_y = (super::model::FOV_Y / 2.).tan();
        let horizontal = (min[0] - eye[0]).abs().max((max[0] - eye[0]).abs()) / (tan_y * aspect);
        let vertical = (min[1] - eye[1]).abs().max((max[1] - eye[1]).abs()) / tan_y;
        eye[2] = eye[2].max(horizontal.max(vertical) * 1.02 + max[2]);
        eye
    }
}

/// `duoViewSnaps`: each face held to the camera in each rotation its display shows, a leaf only
/// upright (the right) or upside down (the left) and tipped back; on the inner panel, no view or
/// turn that shows a leaf edge on.
pub fn snaps(frames: &[(RestFace, Vec3, Vec3)], panel: u8) -> Vec<Snap> {
    let leaf = |face: RestFace| matches!(face, RestFace::Left | RestFace::Right);
    let facing = |q: Quat| frames.iter().filter(|f| leaf(f.0)).all(|f| motion::rotate(f.1, q)[2] >= 0.04);
    let mut snaps = vec![];
    for &(face, normal, up) in frames {
        let normal = unit(normal);
        if normal.iter().map(|c| c * c).sum::<f32>() < 0.5 {
            continue;
        }
        let right = unit(cross(up, normal));
        let face_rotation = motion::invert(motion::from_basis(right, unit(cross(normal, right)), normal));
        for (index, orientation) in ORIENTATIONS.into_iter().enumerate() {
            if (face == RestFace::Right && index != 0) || (face == RestFace::Left && index != 2) {
                continue;
            }
            let roll = (if panel == 3 { FRAC_PI_2 } else { 0. }) - index as f32 * FRAC_PI_2;
            let mut rotation = motion::mul(motion::axis_angle([0., 0., 1.], roll), face_rotation);
            if leaf(face) {
                rotation = motion::mul(motion::axis_angle([1., 0., 0.], PI / 12.), rotation);
            }
            if panel == 3 && !facing(rotation) {
                continue;
            }
            let mut yaw_limit = if face == RestFace::Cover { PI / 9. } else { PI / 3. };
            if panel == 3 {
                for sign in [-1., 1.] {
                    if let Some(step) = (1..=60).find(|&step| !facing(motion::mul(motion::axis_angle([0., 1., 0.], sign * step as f32 * PI / 180.), rotation))) {
                        yaw_limit = yaw_limit.min((step - 1) as f32 * PI / 180.);
                    }
                }
            }
            snaps.push(Snap { rotation, face, orientation, yaw_limit });
        }
    }
    snaps
}

/// `nearestDuoView`: the snap nearest `rotation`, turned about y as near as its limit allows.
pub fn nearest(rotation: Quat, snaps: &[Snap]) -> Option<Snap> {
    let views: Vec<(Quat, f32)> = snaps.iter().map(|s| (s.rotation, s.yaw_limit)).collect();
    motion::nearest_view(rotation, &views).map(|(index, rotation)| Snap { rotation, ..snaps[index] })
}

#[derive(Default)]
pub struct DuoView {
    /// The hinge angle shown, eased toward `target`.
    pub angle: f32,
    pub pivot: Vec3,
    pub framing: Framing,
    pub aspect: std::cell::Cell<Option<f32>>,
    pub reduced_motion: std::cell::Cell<bool>,
    framed_aspect: Option<f32>,
    pivot_goal: Option<(f32, RestFace, Vec3)>,
    pivot_at: Option<f64>,
    pinch: Option<Option<f64>>,
    /// The angle a pinch has reached, from the reported one it began at.
    pinch_angle: f32,
    /// Web `setHingePreview`: the angle of a hinge command the device hasn't answered.
    preview_angle: Option<f32>,
    /// Web `duoDisplayKey` of the display shown, when it activated, and whether a frame of it
    /// has arrived; touches wait for one.
    display: String,
    activated_at: f64,
    ready: bool,
    control_error: Option<String>,
    hinge_leaf: Option<f32>,
    target: f32,
    /// When the hinge last stepped, in `now_ms` milliseconds.
    at: Option<f64>,
    seen: Option<Screen>,
    fold_pending: bool,
    physical_pose: &'static str,
    presentation_angle: f32,
    /// The view the Duo rests in for its stand and rotation.
    pub presentation: Quat,
    pub touch: Option<DuoTouch>,
    /// The face the Duo rests on.
    pub rest_face: RestFace,
    /// The display a snap asked the device to hand off to, until it shows or `HANDOFF_MS` passes.
    requested_panel: Option<u32>,
    handoff_until: Option<f64>,
    requested_orientation: bool,
    view_orientation: Option<String>,
}

fn reported_angle(screen: &Screen) -> f32 {
    screen.hinge_angle.map_or(if screen.screen_id == Some(1) { 0. } else { 180. }, |a| a as f32)
}

/// `duoScreenSettled`: the cover shows exactly when the Duo is closed.
pub fn settled(screen: &Screen) -> bool {
    (screen.screen_id == Some(1)) == (reported_angle(screen) == 0.)
}

fn pose_name(pose: Option<&str>) -> Option<&'static str> {
    ["closed", "book", "open", "laptop", "tent"].into_iter().find(|p| Some(*p) == pose)
}

impl DuoView {
    /// Web `setScreen` for a new readout with the view at `rotation`: the pose to turn to, and
    /// whether at once, when the readout changes how the Duo should be presented. `snaps` gives a
    /// display's rest views with the hinge at an angle.
    pub fn screen(&mut self, next: &Screen, rotation: Quat, snaps: &dyn Fn(u8, f32) -> Vec<Snap>) -> Option<(Quat, bool)> {
        if self.seen.as_ref() == Some(next) {
            return None;
        }
        let previous = self.seen.replace(next.clone());
        let first = previous.is_none();
        let cover = next.screen_id == Some(1);
        let owned_handoff = self.requested_panel.is_some();
        if next.screen_id == self.requested_panel {
            self.clear_handoff();
        }
        let requested_rotation = std::mem::take(&mut self.requested_orientation);
        let changed_display = previous.as_ref().map(|p| p.screen_id) != Some(next.screen_id);
        let owned_rotation = requested_rotation && !changed_display;
        let changed_pose = next.hinge_pose.is_some() && next.hinge_pose != previous.as_ref().and_then(|p| p.hinge_pose.clone());
        let folding = self.hinge_leaf.is_some() && !changed_pose;
        let before = previous.as_ref().map(reported_angle);
        let after = reported_angle(next);
        if folding || changed_pose {
            self.fold_pending = false;
        } else if before.is_some_and(|b| b != after) {
            self.fold_pending = true;
        }
        let landed_fold = self.fold_pending && settled(next) && !owned_handoff;
        if settled(next) {
            self.fold_pending = false;
        }
        let rotated = !self.fold_pending
            && previous.as_ref().is_some_and(|p| p.screen_id == next.screen_id && p.hinge_angle == next.hinge_angle && p.orientation != next.orientation);
        let left_physical_pose = rotated && !owned_rotation && !owned_handoff && !folding && next.hinge_pose.is_none();
        if first || changed_pose || left_physical_pose || landed_fold {
            self.physical_pose = pose_name(next.hinge_pose.as_deref()).unwrap_or(if cover { "closed" } else { "open" });
            self.presentation_angle = after;
        }
        if !self.pinching() || changed_pose { self.target = self.preview_angle.unwrap_or(after); }
        if !(first || changed_pose || landed_fold || (rotated && !owned_rotation && !owned_handoff && !folding)) {
            // A sensor rotation can hand the view to the other display: face it, without asking
            // for another rotation.
            if changed_display && !owned_handoff && !folding && (self.rest_face == RestFace::Cover) != cover && (requested_rotation || settled(next)) {
                let snap = nearest(rotation, &snaps(panel(next), self.angle))?;
                self.rest_face = snap.face;
                return Some((snap.rotation, false));
            }
            return None;
        }
        self.pinch = None;
        self.clear_hinge_anchor();
        self.view_orientation = Some(next.orientation.clone());
        let pose_angle = self.presentation_angle;
        let fold = (180. - pose_angle) * PI / 360.;
        let mut roll = if self.physical_pose == "closed" { 0. } else { FRAC_PI_2 };
        if next.width < next.height {
            match next.orientation.as_str() {
                "landscape_left" => roll -= FRAC_PI_2,
                "landscape_right" => roll += FRAC_PI_2,
                _ => {}
            }
        }
        if next.orientation == "portrait_upside_down" {
            roll -= PI;
        }
        self.presentation = match self.physical_pose {
            "laptop" => motion::euler_yxz(-fold + PI / 9., -PI / 9., FRAC_PI_2),
            "tent" => motion::euler_yxz(FRAC_PI_2 + PI / 18., -PI / 9., -FRAC_PI_2),
            _ => motion::mul(motion::axis_angle([0., 0., 1.], roll), motion::euler_yxz(0., FRAC_PI_2 * (1. - pose_angle / 180.).powi(3), 0.)),
        };
        if first {
            self.angle = self.target;
        }
        // Closed or open on its cover, the Duo faces the cover's actual hinged normal; a tent must
        // stand on both edges, cover outward.
        if cover
            && !landed_fold
            && self.physical_pose != "tent"
            && let Some(snap) = nearest(self.presentation, &snaps(1, self.angle))
        {
            self.presentation = snap.rotation;
        }
        self.rest_face = if cover {
            RestFace::Cover
        } else if self.physical_pose == "laptop" {
            RestFace::Right
        } else {
            RestFace::Inside
        };
        Some((self.presentation, first))
    }

    /// Web `choose`'s requests when a turn comes to rest on `snap`: the device asked to hand off
    /// to the display the snap faces, or else to rotate to the snap's orientation.
    pub fn request(&mut self, snap: &Snap, screen: &Screen, now: f64) -> Option<Value> {
        self.rest_face = snap.face;
        let panel = if snap.face == RestFace::Cover { 1 } else { 3 };
        if screen.supports_physical && Some(panel) != self.requested_panel.or(screen.screen_id) {
            self.requested_panel = Some(panel);
            self.handoff_until = Some(now + HANDOFF_MS);
            self.touch = None;
            return Some(json!({"control": "physical", "value": if panel == 1 { "facedown" } else { "faceup" }}));
        }
        if self.requested_panel.is_none() && self.view_orientation.as_deref() != Some(snap.orientation) {
            self.view_orientation = Some(snap.orientation.into());
            self.requested_orientation = true;
            return Some(json!({"control": "orientation", "value": snap.orientation}));
        }
        None
    }

    /// Web `resetPose`: the rest view for the rotation shown among `active` (else the
    /// presentation), and the orientation request it makes.
    pub fn reset(&mut self, screen: Option<&Screen>, active: &[Snap]) -> (Quat, Option<Value>) {
        self.end_pinch();
        self.clear_hinge_anchor();
        self.clear_handoff();
        self.requested_orientation = false;
        let Some(snap) = active.iter().find(|s| screen.is_some_and(|screen| screen.orientation == s.orientation)) else {
            return (self.presentation, None);
        };
        let mut command = None;
        if self.view_orientation.as_deref() != Some(snap.orientation) {
            self.view_orientation = Some(snap.orientation.into());
            self.requested_orientation = true;
            command = Some(json!({"control": "orientation", "value": snap.orientation}));
        }
        (snap.rotation, command)
    }

    /// When a requested handoff gives up.
    pub fn handoff_deadline(&self) -> Option<f64> {
        self.handoff_until
    }

    /// Gives up on a handoff unanswered past its deadline; true when it did, and the view should
    /// settle on the display shown.
    pub fn expire(&mut self, now: f64) -> bool {
        let late = self.handoff_until.is_some_and(|at| now >= at);
        if late {
            self.clear_handoff();
        }
        late
    }

    fn clear_handoff(&mut self) {
        (self.requested_panel, self.handoff_until) = (None, None);
    }

    /// Eases the shown hinge angle toward the reported one at `now` milliseconds, as web's
    /// render loop does; true when it moved.
    pub fn ease(&mut self, now: f64) -> bool {
        let seconds = self.at.map_or(0.016, |at| ((now - at) / 1000.).max(0.) as f32);
        self.at = Some(now);
        if !self.moving() {
            return false;
        }
        if self.reduced_motion.get() {
            self.angle = self.target;
            return true;
        }
        let amount = 1. - (-14. * if seconds > 0. { seconds } else { 0.016 }).exp();
        self.angle += (self.target - self.angle) * amount;
        if (self.angle - self.target).abs() <= 0.01 {
            self.angle = self.target;
        }
        true
    }

    pub fn moving(&self) -> bool {
        (self.angle - self.target).abs() > 0.01
    }

    pub fn accepts_touch(&self) -> bool {
        self.ready
            && self.preview_angle.is_none()
            && !self.moving()
            && self.pivot_goal.is_none_or(|(_, _, target)| self.pivot == target)
            && !self.pinching()
            && self.requested_panel.is_none()
            && !self.requested_orientation
    }

    pub fn frame(&mut self, model: &Model, rotation: Quat, held: bool, now: f64) -> (bool, bool) {
        let previous_goal = self.pivot_goal;
        let target = match self.pivot_goal {
            Some((angle, face, target)) if angle == self.angle && face == self.rest_face => target,
            _ => rest_pivot(model, self.angle, self.rest_face),
        };
        self.pivot_goal = Some((self.angle, self.rest_face, target));
        let before = self.pivot;
        let mut elapsed = self.pivot_at.replace(now).map_or(0.016, |at| ((now - at) / 1000.).max(0.) as f32);
        if previous_goal.is_some_and(|(_, _, previous)| previous == self.pivot && previous != target) {
            elapsed = elapsed.min(0.016);
        }
        let reduced_motion = self.reduced_motion.get();
        if previous_goal.is_none() || reduced_motion {
            self.pivot = target;
        } else {
            let amount = 1. - (-14. * elapsed).exp();
            self.pivot = std::array::from_fn(|i| self.pivot[i] + (target[i] - self.pivot[i]) * amount);
            if distance(self.pivot, target) <= 0.001 { self.pivot = target; }
        }
        let mut changed = before != self.pivot;
        if let Some(aspect) = self.aspect.get() {
            let world = super::model::world_at(rotation, self.pivot);
            let bounds = super::model::bounds_in(model.posed_bounds(&model.parts(self.angle)), &world);
            let resized = self.framed_aspect.replace(aspect) != Some(aspect);
            changed |= self.framing.step(Framing::fit(bounds, aspect), now, held, resized || reduced_motion);
        }
        (changed, self.pivot != target || self.framing.moving)
    }

    pub fn begin_pinch(&mut self, screen: &Screen, now: f64, phased: bool) {
        self.clear_handoff();
        self.requested_orientation = false;
        self.touch = None;
        self.hinge_leaf = Some(if screen.screen_id == Some(1) && self.angle > 20. { 1. } else { -1. });
        self.pinch_angle = reported_angle(screen).clamp(0., 180.);
        self.pinch = Some((!phased).then_some(now + PINCH_IDLE_MS));
    }

    pub fn pinching(&self) -> bool { self.pinch.is_some() }

    pub fn pinch_until(&self) -> Option<f64> { self.pinch.flatten() }

    pub fn clear_hinge_anchor(&mut self) { self.hinge_leaf = None; }

    pub fn hinge_correction(&self, before: f32) -> Option<Quat> {
        let side = self.hinge_leaf?;
        (before != self.angle).then(|| motion::axis_angle([0., 1., 0.], side * (self.angle - before) * PI / 360.))
    }

    pub fn end_pinch(&mut self) {
        if self.pinch.take().is_some() && let Some(screen) = &self.seen {
            self.target = self.preview_angle.unwrap_or_else(|| reported_angle(screen));
        }
    }

    /// Web `setHingePreview` with the angle of the hinge command pending, if any: the hinge eases
    /// to it and the screen takes no touch until the device answers. A pinch keeps its own angle
    /// and its anchor, and lands on the pending one when it ends. Some(whether to hold the view)
    /// when the preview changed.
    pub fn preview(&mut self, next: Option<f32>) -> Option<bool> {
        let next = next.filter(|a| (0. ..=180.).contains(a));
        if next == self.preview_angle {
            return None;
        }
        self.preview_angle = next;
        if self.pinching() {
            return None;
        }
        if next.is_some() {
            self.hinge_leaf = None;
        }
        self.target = next.unwrap_or_else(|| self.seen.as_ref().map_or(self.target, reported_angle));
        self.touch = None;
        Some(next.is_some())
    }

    pub fn pinch(&mut self, log_scale: f32, now: f64) -> Option<(f32, Quat)> {
        let deadline = self.pinch.as_mut()?;
        if deadline.is_some() { *deadline = Some(now + PINCH_IDLE_MS); }
        let previous = self.angle;
        let next = (self.pinch_angle + log_scale * 120.).clamp(0., 180.);
        if next == self.pinch_angle { return None; }
        (self.pinch_angle, self.angle, self.target) = (next, next, next);
        self.hinge_correction(previous).map(|correction| (next, correction))
    }
}

impl DuoView {
    /// Web `setScreen`'s display key change: a new display, size or rotation cancels the touch
    /// and waits for its first frame.
    pub fn activate(&mut self, screen: &Screen, now: f64) {
        let key = format!("{:?}:{}:{}:{}", screen.screen_id, screen.width, screen.height, screen.orientation);
        if key != self.display {
            (self.display, self.activated_at, self.ready, self.touch) = (key, now, false, None);
        }
    }

    /// Whether the display shown is still waiting out a possible shutdown blank.
    pub fn activating(&self, now: f64) -> bool {
        !self.ready && now - self.activated_at < SHUTDOWN_BLANK_MS
    }

    /// When the shutdown-blank wait ends, while it lasts.
    pub fn activation_deadline(&self, now: f64) -> Option<f64> {
        self.activating(now).then_some(self.activated_at + SHUTDOWN_BLANK_MS)
    }

    /// A feed frame of `size`: the display shown is ready once one it would draw arrives.
    pub fn frame_arrived(&mut self, size: (u32, u32), rgba: &[u8], now: f64) {
        if !self.ready && let Some(screen) = &self.seen {
            self.ready = accepts_frame(size, rgba, Some((screen.width, screen.height)), self.activating(now));
        }
    }

    /// The device's control error: true when a new one arrived (web's control-rejected listener).
    pub fn control_error(&mut self, error: Option<String>) -> bool {
        let new = error.is_some() && error != self.control_error;
        self.control_error = error;
        new
    }

    /// Web `rejectOrientation`: a refused rotation or handoff drops the request and rests on the
    /// view among `active` for the rotation shown.
    pub fn reject(&mut self, screen: &Screen, rotation: Quat, active: &[Snap]) -> Option<Snap> {
        if !self.requested_orientation && self.requested_panel.is_none() {
            return None;
        }
        self.clear_handoff();
        self.requested_orientation = false;
        self.view_orientation = Some(screen.orientation.clone());
        let confirmed: Vec<Snap> = active.iter().filter(|s| s.orientation == screen.orientation).copied().collect();
        let snap = nearest(rotation, &confirmed)?;
        self.rest_face = snap.face;
        Some(snap)
    }
}

fn distance(a: Vec3, b: Vec3) -> f32 {
    a.into_iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: u32, angle: f64, pose: Option<&str>, orientation: &str) -> Screen {
        Screen { width: 1320., height: 2868., orientation: orientation.into(), screen_id: Some(id), supports_hinge: true, supports_physical: true, hinge_angle: Some(angle), hinge_pose: pose.map(Into::into) }
    }

    fn none(_: u8, _: f32) -> Vec<Snap> {
        vec![]
    }

    #[test]
    fn the_duo_presents_each_stand_and_eases_its_hinge() {
        let mut view = DuoView::default();
        let (laptop, now) = view.screen(&screen(3, 110., Some("laptop"), "landscape_left"), motion::IDENTITY, &none).unwrap();
        assert!(now && view.angle == 110., "the first readout poses the Duo at once");
        assert_eq!(laptop, motion::euler_yxz(-(70. * PI / 360.) + PI / 9., -PI / 9., FRAC_PI_2));
        assert_eq!(view.screen(&screen(3, 110., Some("laptop"), "landscape_left"), motion::IDENTITY, &none), None, "an unchanged readout leaves the view");
        // Folding: the hinge eases to the new angle, and the view springs to the open pose.
        let (_, now) = view.screen(&screen(3, 40., None, "landscape_left"), motion::IDENTITY, &none).unwrap();
        assert!(!now && view.moving());
        let mut t = 0.;
        let mut frames = 0;
        while view.ease(t) {
            t += 16.;
            frames += 1;
        }
        assert!(frames > 5 && view.angle == 40., "the hinge eases over frames: {frames}");
        let (closed, now) = view.screen(&screen(1, 0., None, "portrait"), motion::IDENTITY, &none).unwrap();
        assert!(!now, "a landed fold springs to its pose");
        assert!(motion::angle_to(closed, motion::euler_yxz(0., FRAC_PI_2, 0.)) < 1e-4, "closed, the cover turns to the camera");
        // A plain rotation while open rolls the view.
        let mut view = DuoView::default();
        view.screen(&screen(3, 180., None, "portrait"), motion::IDENTITY, &none);
        let (rolled, _) = view.screen(&screen(3, 180., None, "landscape_left"), motion::IDENTITY, &none).unwrap();
        assert!(motion::angle_to(rolled, motion::axis_angle([0., 0., 1.], 0.)) < 1e-4, "{rolled:?}");
        assert!(settled(&screen(1, 0., None, "portrait")) && !settled(&screen(1, 30., None, "portrait")));

        let open = screen(3, 180., None, "portrait");
        view.screen(&open, motion::IDENTITY, &none);
        view.begin_pinch(&open, 100., true);
        assert!(view.pinching() && view.pinch_until().is_none());
        let (angle, correction) = view.pinch(-0.25, 110.).unwrap();
        assert_eq!(angle, 150.);
        let matching_leaf_turn = motion::axis_angle([0., 1., 0.], 30. * PI / 360.);
        assert!(motion::angle_to(correction, matching_leaf_turn) < 1e-5);
        assert_eq!(view.pinch(-10., 120.).unwrap().0, 0.);
        assert!(view.pinch(-0.25, 130.).is_none());
        assert_eq!(view.screen(&screen(3, 45., None, "portrait"), motion::IDENTITY, &none), None);
        view.end_pinch();
        assert!(view.moving() && view.target == 45., "releasing uses the last device readout");
        // A pinch starts from the reported angle, not the one the hinge is still easing through.
        view.ease(140.);
        assert!(view.angle < 45., "still easing open from the pinched-shut hinge");
        view.begin_pinch(&screen(3, 45., None, "portrait"), 150., true);
        assert_eq!(view.pinch(0.25, 160.).unwrap().0, 75.);
    }

    #[test]
    fn a_pending_hinge_command_previews_its_angle_until_the_device_answers() {
        let mut view = DuoView { ready: true, ..DuoView::default() };
        let laptop = screen(3, 110., Some("laptop"), "landscape_left");
        view.screen(&laptop, motion::IDENTITY, &none);
        assert_eq!(view.preview(Some(40.)), Some(true), "a new preview holds the view");
        assert!(view.moving() && view.target == 40. && !view.accepts_touch());
        assert_eq!(view.preview(Some(40.)), None);
        // A readout before the answer keeps easing to the requested angle.
        view.screen(&screen(3, 100., None, "landscape_left"), motion::IDENTITY, &none);
        assert_eq!(view.target, 40.);
        assert_eq!(view.preview(None), Some(false), "the answer lets go of the view");
        assert_eq!(view.target, 100., "and the hinge goes to the device's angle");
        view.angle = 100.;
        assert!(view.accepts_touch());
        // A pinch's own commands don't preview over it, and its end lands on the pending angle.
        view.begin_pinch(&screen(3, 100., None, "landscape_left"), 0., true);
        view.pinch(-0.25, 10.);
        assert_eq!(view.preview(Some(70.)), None);
        assert_eq!(view.target, 70., "the pinch keeps its angle");
        view.end_pinch();
        assert!(view.target == 70. && view.hinge_leaf.is_some(), "landing on the pending angle with the anchor kept");
        for (supports_physical, id, plan) in [(true, 3, vec![None]), (false, 3, vec![Some(1), Some(3)])] {
            assert_eq!(feeds(&Screen { supports_physical, ..screen(id, 180., None, "portrait") }), plan);
        }
        let physical = |id| Screen { supports_physical: true, ..screen(id, 180., None, "portrait") };
        assert!(!reopens(&[None], None, &physical(3)), "the first readout keeps the feed already open");
        assert!(!reopens(&[None], Some(3), &physical(3)));
        assert!(reopens(&[None], Some(3), &physical(1)), "a handoff reopens the elected feed");
        let fixed = Screen { supports_physical: false, ..screen(1, 0., None, "portrait") };
        assert!(reopens(&[None], None, &fixed) && !reopens(&[Some(1), Some(3)], Some(3), &fixed), "fixed feeds open once and stay");
    }

    #[test]
    fn a_new_display_waits_for_its_frame_and_ignores_its_shutdown_blank() {
        let mut view = DuoView::default();
        let cover = screen(1, 0., None, "portrait");
        view.screen(&cover, motion::IDENTITY, &none);
        view.activate(&cover, 1_000.);
        assert!(!view.accepts_touch(), "no touch before the display's first frame");
        let black = vec![0u8; 40 * 87 * 4];
        let mut lit = black.clone();
        lit[40 * 30 * 4..40 * 60 * 4].fill(255);
        assert!(blank((40, 87), &black) && !blank((40, 87), &lit));
        view.frame_arrived((40, 87), &black, 1_100.);
        assert!(!view.ready && view.activating(1_100.), "a blank right after activating is the old display shutting down");
        assert!(!accepts_frame((40, 87), &black, Some((1179., 2556.)), true));
        view.frame_arrived((87, 40), &lit, 1_200.);
        assert!(!view.ready, "a frame of another shape belongs to another display");
        view.frame_arrived((40, 87), &lit, 1_300.);
        assert!(view.accepts_touch() && !view.activating(1_300.));
        // A blank once the wait is over is the app's own black content.
        view.activate(&screen(3, 180., None, "landscape_left"), 2_000.);
        assert!(!view.ready && view.activation_deadline(2_000.) == Some(2_000. + SHUTDOWN_BLANK_MS));
        view.screen(&screen(3, 180., None, "landscape_left"), motion::IDENTITY, &none);
        view.frame_arrived((40, 87), &black, 3_600.);
        assert!(view.ready);
        for (pixels, screen, matches) in [
            ((852, 392), Some((2868., 1320.)), true),
            ((852, 392), Some((1179., 2556.)), false),
            ((393, 852), Some((1179., 2556.)), true),
            ((393, 852), None, true),
        ] {
            assert_eq!(frame_matches(pixels, screen), matches);
        }
    }

    #[test]
    fn a_duo_face_changes_pivot_and_the_camera_springs_without_clipping() {
        let model = super::super::model::model("iphone-duo", true, || {}).unwrap();
        let mut view = DuoView { angle: 110., target: 110., ready: true, ..DuoView::default() };
        view.aspect.set(Some(0.9));
        let now = 0.;
        view.frame(&model, motion::IDENTITY, false, now);
        let from = view.pivot;
        view.rest_face = RestFace::Cover;
        let goal = rest_pivot(&model, view.angle, view.rest_face);
        assert_ne!(from, goal);
        let (_, moving) = view.frame(&model, motion::IDENTITY, false, now + 16.);
        assert!(moving && distance(view.pivot, goal) < distance(from, goal) && view.pivot != goal);
        assert!(!view.accepts_touch(), "screen input waits for the pivot to settle");
        for step in 2..=120 { view.frame(&model, motion::IDENTITY, false, f64::from(step * 16)); }
        assert_eq!(view.pivot, goal);
        view.aspect.set(Some(1.3));
        let (_, moving) = view.frame(&model, motion::IDENTITY, false, 1_936.);
        assert!(!moving, "a new viewport is framed immediately");
        assert!(view.accepts_touch());
        view.reduced_motion.set(true);
        view.target = 140.;
        view.rest_face = RestFace::Inside;
        assert!(view.ease(1_952.));
        let (_, moving) = view.frame(&model, motion::IDENTITY, false, 1_952.);
        assert_eq!(view.pivot, rest_pivot(&model, 140., RestFace::Inside));
        assert!(!moving && view.angle == view.target);

        let mut framing = Framing::default();
        let base = ([-1., -1., -0.5], [1., 1., 0.5]);
        let wider = ([-2., -1., -0.5], [4., 1., 0.5]);
        framing.step(Framing::fit(base, 1.), 0., false, false);
        let target = Framing::fit(wider, 1.);
        assert!(!framing.step(target, 16., false, false), "a new target only affects subsequent frames");
        assert!(framing.moving);
        assert!(framing.step(target, 32., false, false));
        let eye = framing.eye(wider, 1.);
        assert!(eye[0] > 0. && eye[0] < 1.);
        assert!(eye[2] > target[2], "the eye clears the right edge as it catches up");
        assert!(!framing.step(target, 48., true, false));
        assert!(!framing.moving);
        assert!(!framing.step(target, 2_000., false, false), "time spent touching does not advance the spring");
        assert!(framing.step(target, 2_016., false, false));
    }

    #[test]
    fn a_turned_duo_rests_facing_a_display_and_asks_for_it() {
        let cover = snaps(&[(RestFace::Cover, [0., 0., 1.], [0., 1., 0.])], 1);
        assert_eq!(cover.iter().map(|s| s.orientation).collect::<Vec<_>>(), ORIENTATIONS);
        assert!(motion::angle_to(cover[0].rotation, motion::IDENTITY) < 1e-5 && cover[0].yaw_limit == PI / 9.);
        let tilted = motion::mul(motion::axis_angle([0., 1., 0.], 0.1), motion::axis_angle([0., 0., 1.], -1.4));
        let snap = nearest(tilted, &cover).unwrap();
        assert_eq!(snap.orientation, "landscape_left", "a quarter roll rests on the landscape view");
        assert!((motion::angle_to(snap.rotation, cover[1].rotation) - 0.1).abs() < 1e-3, "keeping its small turn");
        // Half open, the inner panel's views never show a leaf edge on, and its leaves rest alone.
        let (s, c) = (35f32.to_radians().sin(), 35f32.to_radians().cos());
        let frames = [(RestFace::Inside, [0., 0., 1.], [0., 1., 0.]), (RestFace::Left, [s, 0., c], [0., 1., 0.]), (RestFace::Right, [-s, 0., c], [0., 1., 0.])];
        let inner = snaps(&frames, 3);
        assert!(inner.iter().filter(|s| s.face == RestFace::Right).all(|s| s.orientation == "portrait"));
        for snap in &inner {
            assert!(frames[1..].iter().all(|f| motion::rotate(f.1, snap.rotation)[2] >= 0.04) && snap.yaw_limit <= PI / 3., "{snap:?}");
        }
        let landscape = inner.iter().find(|s| s.face == RestFace::Inside && s.orientation == "landscape_left").unwrap();
        assert!((landscape.yaw_limit - 52f32.to_radians()).abs() < 1e-4, "turning across the leaves stops before one shows edge on: {landscape:?}");
        // Coming to rest on the other display asks for it; until it shows, no rotation is asked.
        let mut view = DuoView::default();
        let open = screen(3, 180., None, "landscape_left");
        view.screen(&open, motion::IDENTITY, &none);
        view.ready = true;
        assert!(view.accepts_touch());
        assert_eq!(view.request(&cover[0], &open, 0.), Some(json!({"control": "physical", "value": "facedown"})));
        assert!(!view.accepts_touch());
        assert_eq!(view.request(&cover[1], &open, 1.), None);
        assert!(!view.expire(HANDOFF_MS - 1.) && view.expire(HANDOFF_MS));
        assert_eq!(view.request(&inner[0], &open, 0.), Some(json!({"control": "orientation", "value": inner[0].orientation})));
        // A refused rotation rests back on the view for the rotation shown, once.
        assert!(view.control_error(Some("Device control failed.".into())) && !view.control_error(Some("Device control failed.".into())));
        let open_snaps = snaps(&[(RestFace::Inside, [0., 0., 1.], [0., 1., 0.])], 3);
        let back = view.reject(&open, motion::IDENTITY, &open_snaps).unwrap();
        assert_eq!(back.orientation, "landscape_left");
        assert_eq!(view.reject(&open, motion::IDENTITY, &open_snaps), None);
        assert_eq!(view.request(&inner[0], &open, 0.), Some(json!({"control": "orientation", "value": inner[0].orientation})));
        // A rotation the view asked for doesn't re-present it.
        let turned = Screen { orientation: inner[0].orientation.into(), ..open.clone() };
        assert_eq!(view.screen(&turned, motion::IDENTITY, &none), None);
    }
}
