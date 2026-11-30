//! The crop box over the preview: shows the suggested frame and lets it be moved (drag inside),
//! resized (the corner and side handles) and turned (the round handle above it, or a drag
//! outside the box), before the crop is applied in PhotoCraft.

use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, TextureHandle, Ui, Vec2, pos2, vec2};
use filmscan_core::frame::Frame;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Handle {
    Move,
    Turn,
    /// Which sides move: -1 left/top, 1 right/bottom, 0 neither.
    Side(i8, i8),
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    handle: Handle,
    start: Frame,
    from: (f64, f64),
}

pub struct CropEdit {
    pub frame: Frame,
    pub detected: Frame,
    /// The scan's size in its current orientation, pixels.
    pub w: usize,
    pub h: usize,
    drag: Option<Drag>,
}

const MAX_TURN: f64 = 45.0;

impl CropEdit {
    pub fn new(frame: Frame, w: usize, h: usize) -> Self {
        CropEdit { frame, detected: frame, w, h, drag: None }
    }

    /// The scan was turned clockwise by `quarters` quarter turns.
    pub fn rotate(&mut self, quarters: u8) {
        self.frame = self.frame.rotated(quarters, self.w, self.h);
        self.detected = self.detected.rotated(quarters, self.w, self.h);
        if quarters % 2 == 1 {
            std::mem::swap(&mut self.w, &mut self.h);
        }
        self.drag = None;
    }

    /// The scan was mirrored left–right (`horizontal`) or top–bottom.
    pub fn flip(&mut self, horizontal: bool) {
        if horizontal {
            self.frame = self.frame.flipped_h(self.w);
            self.detected = self.detected.flipped_h(self.w);
        } else {
            self.frame = self.frame.flipped_v(self.h);
            self.detected = self.detected.flipped_v(self.h);
        }
        self.drag = None;
    }

    pub fn reset(&mut self) {
        self.frame = self.detected;
    }

    /// Draws the preview and the box in `area`; returns whether the box changed.
    pub fn show(&mut self, ui: &mut Ui, texture: &TextureHandle, area: Rect) -> bool {
        let scale = ((area.width() / self.w as f32).min(area.height() / self.h as f32) * 0.94).max(1e-3);
        let size = vec2(self.w as f32 * scale, self.h as f32 * scale);
        let img = Rect::from_center_size(area.center(), size);
        let response = ui.allocate_rect(area, Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.image(texture.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);

        let s = scale as f64;
        let to_screen = |p: (f64, f64)| pos2(img.min.x + (p.0 * s) as f32, img.min.y + (p.1 * s) as f32);
        let to_doc = |p: Pos2| (((p.x - img.min.x) as f64) / s, ((p.y - img.min.y) as f64) / s);

        // Handle positions in document pixels.
        let f = self.frame;
        let (sn, cs) = f.angle.to_radians().sin_cos();
        let local = move |u: f64, v: f64| (f.cx + cs * u - sn * v, f.cy + sn * u + cs * v);
        let turn_gap = 28.0 / s;
        let turn_at = local(0.0, -f.h / 2.0 - turn_gap);
        let sides: Vec<(Handle, (f64, f64))> = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)]
            .into_iter()
            .map(|(a, b)| (Handle::Side(a, b), local(a as f64 * f.w / 2.0, b as f64 * f.h / 2.0)))
            .collect();

        let mut changed = false;
        if response.drag_started() {
            if let Some(p) = response.interact_pointer_pos() {
                let near = |q: (f64, f64)| to_screen(q).distance(p) < 10.0;
                let handle = if near(turn_at) {
                    Handle::Turn
                } else if let Some((h, _)) = sides.iter().find(|(_, q)| near(*q)) {
                    *h
                } else {
                    let d = to_doc(p);
                    let (dx, dy) = (d.0 - f.cx, d.1 - f.cy);
                    let (u, v) = (cs * dx + sn * dy, -sn * dx + cs * dy);
                    if u.abs() <= f.w / 2.0 && v.abs() <= f.h / 2.0 { Handle::Move } else { Handle::Turn }
                };
                self.drag = Some(Drag { handle, start: f, from: to_doc(p) });
            }
        }
        if let (Some(d), Some(p)) = (self.drag, response.interact_pointer_pos()) {
            if response.dragged() {
                let p = to_doc(p);
                let st = d.start;
                let mut nf = st;
                match d.handle {
                    Handle::Move => {
                        nf.cx = st.cx + p.0 - d.from.0;
                        nf.cy = st.cy + p.1 - d.from.1;
                    }
                    Handle::Turn => {
                        let a0 = (d.from.1 - st.cy).atan2(d.from.0 - st.cx);
                        let a1 = (p.1 - st.cy).atan2(p.0 - st.cx);
                        let mut da = (a1 - a0).to_degrees();
                        if da > 180.0 {
                            da -= 360.0;
                        }
                        if da < -180.0 {
                            da += 360.0;
                        }
                        // Shift: whole tenths of a degree.
                        let mut a = st.angle + da;
                        if ui.input(|i| i.modifiers.shift) {
                            a = (a * 10.0).round() / 10.0;
                        }
                        nf.angle = a.clamp(-MAX_TURN, MAX_TURN);
                    }
                    Handle::Side(su, sv) => {
                        let (s0, c0) = st.angle.to_radians().sin_cos();
                        let (dx, dy) = (p.0 - d.from.0, p.1 - d.from.1);
                        let (du, dv) = (c0 * dx + s0 * dy, -s0 * dx + c0 * dy);
                        let mut shift = (0.0, 0.0);
                        if su != 0 {
                            nf.w = (st.w + su as f64 * du).max(10.0);
                            shift.0 = (nf.w - st.w) / 2.0 * su as f64;
                        }
                        if sv != 0 {
                            nf.h = (st.h + sv as f64 * dv).max(10.0);
                            shift.1 = (nf.h - st.h) / 2.0 * sv as f64;
                        }
                        nf.cx = st.cx + c0 * shift.0 - s0 * shift.1;
                        nf.cy = st.cy + s0 * shift.0 + c0 * shift.1;
                    }
                }
                if nf != self.frame {
                    self.frame = nf;
                    changed = true;
                }
            }
        }
        if response.drag_stopped() {
            self.drag = None;
        }

        // Draw: darken outside the box, the box with thirds, the handles.
        let f = self.frame;
        let (sn, cs) = f.angle.to_radians().sin_cos();
        let local = move |u: f64, v: f64| (f.cx + cs * u - sn * v, f.cy + sn * u + cs * v);
        let corners: Vec<Pos2> = f.corners().iter().map(|&c| to_screen(c)).collect();
        let shade = Color32::from_black_alpha(130);
        let edge = [img.left_top(), img.right_top(), img.right_bottom(), img.left_bottom()];
        for i in 0..4 {
            // The quad between an image edge and the box side nearest it.
            let quad = vec![edge[i], edge[(i + 1) % 4], corners[(i + 1) % 4], corners[i]];
            painter.add(Shape::convex_polygon(quad, shade, Stroke::NONE));
        }
        let line = Stroke::new(1.5, Color32::from_rgb(255, 210, 40));
        painter.add(Shape::closed_line(corners.clone(), line));
        let thin = Stroke::new(0.7, Color32::from_rgba_unmultiplied(255, 255, 255, 110));
        for t in [-1.0 / 6.0, 1.0 / 6.0] {
            painter.line_segment([to_screen(local(t * f.w, -f.h / 2.0)), to_screen(local(t * f.w, f.h / 2.0))], thin);
            painter.line_segment([to_screen(local(-f.w / 2.0, t * f.h)), to_screen(local(f.w / 2.0, t * f.h))], thin);
        }
        for (a, b) in [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)] {
            let c = to_screen(local(a as f64 * f.w / 2.0, b as f64 * f.h / 2.0));
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(9.0)), 1.0, Color32::from_rgb(255, 210, 40));
            painter.rect_stroke(Rect::from_center_size(c, Vec2::splat(9.0)), 1.0, Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Outside);
        }
        let top = to_screen(local(0.0, -f.h / 2.0));
        let knob = to_screen(local(0.0, -f.h / 2.0 - 28.0 / s));
        painter.line_segment([top, knob], line);
        painter.circle(knob, 6.0, Color32::from_rgb(255, 210, 40), Stroke::new(1.0, Color32::BLACK));

        if let Some(p) = response.hover_pos() {
            let near = |q: (f64, f64)| to_screen(q).distance(p) < 10.0;
            let icon = if near(local(0.0, -f.h / 2.0 - 28.0 / s)) {
                egui::CursorIcon::Alias
            } else if [(-1, -1), (1, 1)].iter().any(|&(a, b)| near(local(a as f64 * f.w / 2.0, b as f64 * f.h / 2.0))) {
                egui::CursorIcon::ResizeNwSe
            } else if [(1, -1), (-1, 1)].iter().any(|&(a, b)| near(local(a as f64 * f.w / 2.0, b as f64 * f.h / 2.0))) {
                egui::CursorIcon::ResizeNeSw
            } else if [(-1, 0), (1, 0)].iter().any(|&(a, b)| near(local(a as f64 * f.w / 2.0, b as f64 * f.h / 2.0))) {
                egui::CursorIcon::ResizeHorizontal
            } else if [(0, -1), (0, 1)].iter().any(|&(a, b)| near(local(a as f64 * f.w / 2.0, b as f64 * f.h / 2.0))) {
                egui::CursorIcon::ResizeVertical
            } else {
                let d = to_doc(p);
                let (dx, dy) = (d.0 - f.cx, d.1 - f.cy);
                let (u, v) = (cs * dx + sn * dy, -sn * dx + cs * dy);
                if u.abs() <= f.w / 2.0 && v.abs() <= f.h / 2.0 { egui::CursorIcon::Move } else { egui::CursorIcon::Alias }
            };
            ui.ctx().set_cursor_icon(icon);
        }
        changed
    }
}
