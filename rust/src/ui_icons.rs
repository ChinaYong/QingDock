//! Anti-aliased Lucide/Fluent-inspired vector icon primitives drawn via Direct2D.
//! All coordinates are defined on a normalized 24x24 grid and mapped into the target `RectF`.

use crate::ui_d2d::Canvas;
use crate::ui_tokens::{RectF, Rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum UiIcon {
    Settings,
    Home,
    Clock,
    Layers,
    Search,
    CornerDownLeft,
    ChevronRight,
    Close,
    Copy,
    Languages,
    Sparkles,
    Terminal,
    FileText,
    Files,
    Image,
    Link,
    Activity,
    TextSelect,
    LayoutList,
    LayoutGrid,
    ExternalLink,
    AlertTriangle,
    MoreHorizontal,
    Puzzle,
    HelpCircle,
}

/// Draw `icon` inside `rect` with stroke color `color`.
pub(crate) fn draw_icon(canvas: &mut Canvas<'_>, icon: UiIcon, rect: RectF, color: Rgba) {
    let s = rect.w.min(rect.h);
    if s <= 1.0 {
        return;
    }
    let ox = rect.x + (rect.w - s) * 0.5;
    let oy = rect.y + (rect.h - s) * 0.5;
    let k = s / 24.0;
    let sw = (1.8 * k).clamp(1.25, 2.4);
    let p = |x: f32, y: f32| (ox + x * k, oy + y * k);
    let line = |c: &mut Canvas<'_>, x1: f32, y1: f32, x2: f32, y2: f32| {
        c.draw_line(
            ox + x1 * k,
            oy + y1 * k,
            ox + x2 * k,
            oy + y2 * k,
            sw,
            color,
        );
    };
    let poly = |c: &mut Canvas<'_>, pts: &[(f32, f32)], closed: bool| {
        let mapped: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        c.stroke_polyline(&mapped, closed, sw, color);
    };
    let rrect = |c: &mut Canvas<'_>, x: f32, y: f32, w: f32, h: f32, r: f32| {
        c.stroke_rounded_rect(
            RectF::new(ox + x * k, oy + y * k, w * k, h * k),
            r * k,
            sw,
            color,
        );
    };

    match icon {
        UiIcon::Settings => {
            canvas.stroke_circle(ox + 12.0 * k, oy + 12.0 * k, 3.3 * k, sw, color);
            canvas.stroke_circle(ox + 12.0 * k, oy + 12.0 * k, 7.2 * k, sw, color);
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sn, cs) = angle.sin_cos();
                line(
                    canvas,
                    12.0 + cs * 7.6,
                    12.0 + sn * 7.6,
                    12.0 + cs * 10.2,
                    12.0 + sn * 10.2,
                );
            }
        }
        UiIcon::Home => {
            poly(canvas, &[(3.5, 11.0), (12.0, 4.0), (20.5, 11.0)], false);
            poly(
                canvas,
                &[(6.0, 9.5), (6.0, 19.5), (18.0, 19.5), (18.0, 9.5)],
                false,
            );
            poly(
                canvas,
                &[(10.0, 19.5), (10.0, 14.0), (14.0, 14.0), (14.0, 19.5)],
                false,
            );
        }
        UiIcon::Clock => {
            canvas.stroke_circle(ox + 12.0 * k, oy + 12.0 * k, 9.0 * k, sw, color);
            poly(canvas, &[(12.0, 7.0), (12.0, 12.0), (15.8, 14.2)], false);
        }
        UiIcon::Layers => {
            poly(
                canvas,
                &[(12.0, 3.5), (21.0, 8.2), (12.0, 13.0), (3.0, 8.2)],
                true,
            );
            poly(canvas, &[(3.5, 13.0), (12.0, 17.4), (20.5, 13.0)], false);
            poly(canvas, &[(3.5, 17.2), (12.0, 21.4), (20.5, 17.2)], false);
        }
        UiIcon::Search => {
            canvas.stroke_circle(ox + 10.8 * k, oy + 10.8 * k, 6.8 * k, sw, color);
            line(canvas, 16.0, 16.0, 20.5, 20.5);
        }
        UiIcon::CornerDownLeft => {
            poly(canvas, &[(19.0, 5.0), (19.0, 13.5), (6.0, 13.5)], false);
            poly(canvas, &[(10.0, 9.5), (5.5, 13.5), (10.0, 17.5)], false);
        }
        UiIcon::ChevronRight => {
            poly(canvas, &[(9.5, 6.0), (15.5, 12.0), (9.5, 18.0)], false);
        }
        UiIcon::Close => {
            line(canvas, 6.5, 6.5, 17.5, 17.5);
            line(canvas, 17.5, 6.5, 6.5, 17.5);
        }
        UiIcon::Copy => {
            rrect(canvas, 8.5, 8.5, 11.5, 11.5, 2.2);
            poly(
                canvas,
                &[
                    (5.5, 15.0),
                    (4.5, 15.0),
                    (4.5, 4.5),
                    (15.0, 4.5),
                    (15.0, 5.5),
                ],
                false,
            );
        }
        UiIcon::Languages => {
            line(canvas, 4.0, 6.5, 13.5, 6.5);
            line(canvas, 8.8, 3.8, 8.8, 6.5);
            poly(canvas, &[(11.5, 6.5), (9.5, 11.8), (5.0, 15.5)], false);
            poly(canvas, &[(6.0, 9.2), (9.5, 12.5), (12.2, 14.5)], false);
            poly(canvas, &[(12.8, 20.0), (16.5, 11.0), (20.2, 20.0)], false);
            line(canvas, 14.2, 17.2, 18.8, 17.2);
        }
        UiIcon::Sparkles => {
            let star = [
                (12.0, 3.0),
                (14.1, 9.9),
                (21.0, 12.0),
                (14.1, 14.1),
                (12.0, 21.0),
                (9.9, 14.1),
                (3.0, 12.0),
                (9.9, 9.9),
            ];
            let mapped: Vec<(f32, f32)> = star.iter().map(|&(x, y)| p(x, y)).collect();
            canvas.fill_polygon(&mapped, color);
            canvas.fill_circle(ox + 19.0 * k, oy + 5.5 * k, 1.4 * k, color);
            canvas.fill_circle(ox + 5.2 * k, oy + 18.5 * k, 1.1 * k, color);
        }
        UiIcon::Terminal => {
            rrect(canvas, 3.0, 4.5, 18.0, 15.0, 3.0);
            poly(canvas, &[(7.5, 9.5), (10.8, 12.2), (7.5, 15.0)], false);
            line(canvas, 12.5, 15.0, 16.5, 15.0);
        }
        UiIcon::FileText => {
            poly(
                canvas,
                &[
                    (6.0, 3.5),
                    (14.0, 3.5),
                    (18.5, 8.0),
                    (18.5, 20.5),
                    (6.0, 20.5),
                ],
                true,
            );
            poly(canvas, &[(14.0, 3.5), (14.0, 8.0), (18.5, 8.0)], false);
            line(canvas, 9.0, 12.2, 15.2, 12.2);
            line(canvas, 9.0, 16.0, 14.0, 16.0);
        }
        UiIcon::Files => {
            rrect(canvas, 8.0, 4.0, 12.0, 13.5, 2.0);
            poly(canvas, &[(5.0, 8.5), (5.0, 20.0), (15.5, 20.0)], false);
        }
        UiIcon::Image => {
            rrect(canvas, 3.5, 4.5, 17.0, 15.0, 2.5);
            canvas.fill_circle(ox + 9.0 * k, oy + 9.5 * k, 1.5 * k, color);
            poly(
                canvas,
                &[
                    (4.5, 17.5),
                    (10.0, 12.5),
                    (14.0, 16.0),
                    (16.8, 13.5),
                    (19.8, 17.2),
                ],
                false,
            );
        }
        UiIcon::Link => {
            rrect(canvas, 3.2, 8.8, 9.2, 6.4, 3.2);
            rrect(canvas, 11.6, 8.8, 9.2, 6.4, 3.2);
            line(canvas, 9.2, 12.0, 14.8, 12.0);
        }
        UiIcon::Activity => {
            poly(
                canvas,
                &[
                    (3.0, 12.5),
                    (7.2, 12.5),
                    (9.8, 5.5),
                    (14.2, 18.5),
                    (16.8, 12.5),
                    (21.0, 12.5),
                ],
                false,
            );
        }
        UiIcon::TextSelect => {
            poly(canvas, &[(4.0, 7.5), (4.0, 4.5), (7.5, 4.5)], false);
            poly(canvas, &[(16.5, 4.5), (20.0, 4.5), (20.0, 7.5)], false);
            poly(canvas, &[(4.0, 16.5), (4.0, 19.5), (7.5, 19.5)], false);
            poly(canvas, &[(16.5, 19.5), (20.0, 19.5), (20.0, 16.5)], false);
            line(canvas, 8.0, 9.8, 16.0, 9.8);
            line(canvas, 8.0, 14.2, 13.5, 14.2);
        }
        UiIcon::LayoutList => {
            for y in [7.0, 12.0, 17.0] {
                canvas.fill_circle(ox + 5.2 * k, oy + y * k, 1.2 * k, color);
                line(canvas, 9.0, y, 19.2, y);
            }
        }
        UiIcon::LayoutGrid => {
            rrect(canvas, 4.0, 4.0, 6.8, 6.8, 1.5);
            rrect(canvas, 13.2, 4.0, 6.8, 6.8, 1.5);
            rrect(canvas, 4.0, 13.2, 6.8, 6.8, 1.5);
            rrect(canvas, 13.2, 13.2, 6.8, 6.8, 1.5);
        }
        UiIcon::ExternalLink => {
            poly(canvas, &[(14.5, 4.5), (19.5, 4.5), (19.5, 9.5)], false);
            line(canvas, 11.0, 13.0, 19.5, 4.5);
            poly(
                canvas,
                &[
                    (18.5, 13.5),
                    (18.5, 19.5),
                    (4.5, 19.5),
                    (4.5, 5.5),
                    (10.5, 5.5),
                ],
                false,
            );
        }
        UiIcon::AlertTriangle => {
            poly(canvas, &[(12.0, 4.0), (20.8, 19.5), (3.2, 19.5)], true);
            line(canvas, 12.0, 10.0, 12.0, 14.2);
            canvas.fill_circle(ox + 12.0 * k, oy + 16.8 * k, 1.0 * k, color);
        }
        UiIcon::MoreHorizontal => {
            for x in [6.0, 12.0, 18.0] {
                canvas.fill_circle(ox + x * k, oy + 12.0 * k, 1.6 * k, color);
            }
        }
        UiIcon::Puzzle => {
            rrect(canvas, 4.5, 5.5, 15.0, 13.0, 2.5);
            canvas.fill_circle(ox + 12.0 * k, oy + 5.5 * k, 2.2 * k, color);
            canvas.fill_circle(ox + 19.5 * k, oy + 12.0 * k, 2.2 * k, color);
        }
        UiIcon::HelpCircle => {
            canvas.stroke_circle(ox + 12.0 * k, oy + 12.0 * k, 9.0 * k, sw, color);
            poly(
                canvas,
                &[
                    (9.5, 9.5),
                    (10.5, 7.6),
                    (12.4, 7.2),
                    (14.2, 8.2),
                    (14.4, 10.2),
                    (12.0, 12.0),
                    (12.0, 13.5),
                ],
                false,
            );
            canvas.fill_circle(ox + 12.0 * k, oy + 16.8 * k, 1.15 * k, color);
        }
    }
}
