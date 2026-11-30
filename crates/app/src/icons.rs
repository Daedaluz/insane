//! Small drawn icons for buttons: the interface font has no arrows for turning or mirroring.

use egui::{Color32, Pos2, Response, Sense, Shape, Stroke, Ui, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon {
    TurnLeft,
    TurnRight,
    MirrorH,
    MirrorV,
    Refresh,
}

/// A square button with `icon` drawn in the text colour.
pub fn button(ui: &mut Ui, icon: Icon) -> Response {
    let h = ui.spacing().interact_size.y;
    let (rect, response) = ui.allocate_exact_size(vec2(h + 6.0, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect(rect, visuals.corner_radius, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        let color = if ui.is_enabled() { visuals.fg_stroke.color } else { ui.visuals().weak_text_color() };
        paint(ui, icon, rect.center(), h * 0.32, color);
    }
    response
}

fn arrow_head(tip: Pos2, dir: Vec2, size: f32, color: Color32) -> Shape {
    let d = dir.normalized();
    let n = vec2(-d.y, d.x);
    Shape::convex_polygon(vec![tip, tip - d * size + n * size * 0.6, tip - d * size - n * size * 0.6], color, Stroke::NONE)
}

fn paint(ui: &Ui, icon: Icon, c: Pos2, r: f32, color: Color32) {
    let p = ui.painter();
    let stroke = Stroke::new(1.6, color);
    match icon {
        Icon::TurnLeft | Icon::TurnRight | Icon::Refresh => {
            // An arc of about 270°, open at the top, with an arrowhead at its end.
            let clockwise = icon != Icon::TurnLeft;
            let (a0, a1) = (-60f32.to_radians(), 210f32.to_radians());
            let n = 24;
            let pts: Vec<Pos2> = (0..=n)
                .map(|i| {
                    let t = a0 + (a1 - a0) * i as f32 / n as f32;
                    let a = if clockwise { std::f32::consts::PI - t } else { t };
                    c + vec2(a.cos(), -a.sin()) * r
                })
                .collect();
            p.add(Shape::line(pts.clone(), stroke));
            let end = pts[0];
            let prev = pts[2];
            p.add(arrow_head(end + (end - prev).normalized() * 2.5, end - prev, 5.0, color));
        }
        Icon::MirrorH | Icon::MirrorV => {
            // Two triangles facing a dashed axis.
            let s = r * 1.1;
            let (axis_a, axis_b, left, right) = if icon == Icon::MirrorH {
                (
                    c + vec2(0.0, -s),
                    c + vec2(0.0, s),
                    vec![c + vec2(-2.0, -s * 0.8), c + vec2(-2.0, s * 0.8), c + vec2(-s, s * 0.8)],
                    vec![c + vec2(2.0, -s * 0.8), c + vec2(2.0, s * 0.8), c + vec2(s, s * 0.8)],
                )
            } else {
                (
                    c + vec2(-s, 0.0),
                    c + vec2(s, 0.0),
                    vec![c + vec2(-s * 0.8, -2.0), c + vec2(s * 0.8, -2.0), c + vec2(s * 0.8, -s)],
                    vec![c + vec2(-s * 0.8, 2.0), c + vec2(s * 0.8, 2.0), c + vec2(s * 0.8, s)],
                )
            };
            p.add(Shape::convex_polygon(left, color, Stroke::NONE));
            p.add(Shape::closed_line(right, stroke));
            p.add(Shape::dashed_line(&[axis_a, axis_b], Stroke::new(1.0, color), 2.0, 2.0));
        }
    }
}

