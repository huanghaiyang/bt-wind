use eframe::egui::{
    Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Grid,
    Download,
    CheckCircle,
    Pause,
    Play,
    Sliders,
    Search,
    Plus,
    Folder,
    Trash,
    Copy,
    Close,
    Upload,
    File,
    Alert,
    Info,
    Wind,
    Clipboard,
    Loader,
    Refresh,
    Link,
    Move,
    Traffic,
    Calendar,
}

/// 在给定矩形内绘制 24×24 网格的线性矢量图标。
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32, width: f32) {
    let w = rect.width();
    let h = rect.height();
    let p = |x: f32, y: f32| -> Pos2 {
        pos2(rect.min.x + w * x / 24.0, rect.min.y + h * y / 24.0)
    };
    let stroke = Stroke::new(width, color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    let poly = |points: &[(f32, f32)]| {
        let pts: Vec<Pos2> = points.iter().map(|(x, y)| p(*x, *y)).collect();
        painter.add(Shape::line(pts, stroke));
    };
    let circle = |cx: f32, cy: f32, r: f32| {
        painter.circle_stroke(p(cx, cy), w * r / 24.0, stroke);
    };
    let dot = |cx: f32, cy: f32, r: f32| {
        painter.circle_filled(p(cx, cy), w * r / 24.0, color);
    };
    let round_rect = |x0: f32, y0: f32, x1: f32, y1: f32, radius: f32| {
        painter.rect_filled(
            Rect::from_min_max(p(x0, y0), p(x1, y1)),
            (w * radius / 24.0).max(0.0) as u8,
            color,
        );
    };
    let outlined_rect = |x0: f32, y0: f32, x1: f32, y1: f32, radius: f32| {
        painter.rect_stroke(
            Rect::from_min_max(p(x0, y0), p(x1, y1)),
            (w * radius / 24.0).max(0.0) as u8,
            stroke,
            StrokeKind::Middle,
        );
    };
    let arc = |cx: f32, cy: f32, r: f32, start_deg: f32, end_deg: f32, steps: usize| {
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let angle = (start_deg + (end_deg - start_deg) * t).to_radians();
            pts.push(p(cx + r * angle.cos(), cy + r * angle.sin()));
        }
        pts
    };

    match icon {
        Icon::Grid => {
            outlined_rect(3.5, 3.5, 10.2, 10.2, 2.2);
            outlined_rect(13.8, 3.5, 20.5, 10.2, 2.2);
            outlined_rect(3.5, 13.8, 10.2, 20.5, 2.2);
            outlined_rect(13.8, 13.8, 20.5, 20.5, 2.2);
        }
        Icon::Download => {
            line((12.0, 3.5), (12.0, 15.0));
            poly(&[(7.3, 10.4), (12.0, 15.2), (16.7, 10.4)]);
            poly(&[(4.0, 16.0), (4.0, 20.0), (20.0, 20.0), (20.0, 16.0)]);
        }
        Icon::CheckCircle => {
            circle(12.0, 12.0, 9.0);
            poly(&[(7.6, 12.3), (10.8, 15.4), (16.7, 8.9)]);
        }
        Icon::Pause => {
            round_rect(7.2, 5.0, 10.2, 19.0, 1.4);
            round_rect(13.8, 5.0, 16.8, 19.0, 1.4);
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![p(8.0, 5.2), p(19.0, 12.0), p(8.0, 18.8)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Sliders => {
            line((3.0, 6.5), (12.2, 6.5));
            line((17.8, 6.5), (21.0, 6.5));
            dot(15.0, 6.5, 3.0);
            line((3.0, 12.0), (5.4, 12.0));
            line((11.0, 12.0), (21.0, 12.0));
            dot(8.2, 12.0, 3.0);
            line((3.0, 17.5), (14.2, 17.5));
            line((19.8, 17.5), (21.0, 17.5));
            dot(17.0, 17.5, 3.0);
        }
        Icon::Search => {
            circle(10.6, 10.6, 6.2);
            line((15.3, 15.3), (20.5, 20.5));
        }
        Icon::Plus => {
            line((12.0, 5.0), (12.0, 19.0));
            line((5.0, 12.0), (19.0, 12.0));
        }
        Icon::Folder => {
            poly(&[
                (3.0, 7.0),
                (9.0, 7.0),
                (11.2, 9.6),
                (21.0, 9.6),
                (21.0, 19.0),
                (3.0, 19.0),
                (3.0, 7.0),
            ]);
        }
        Icon::Trash => {
            line((4.0, 7.0), (20.0, 7.0));
            poly(&[(9.0, 7.0), (9.0, 4.5), (15.0, 4.5), (15.0, 7.0)]);
            poly(&[(6.2, 7.0), (7.2, 20.0), (16.8, 20.0), (17.8, 7.0)]);
            line((10.0, 11.0), (10.0, 16.5));
            line((14.0, 11.0), (14.0, 16.5));
        }
        Icon::Copy => {
            outlined_rect(3.2, 7.2, 15.2, 20.2, 2.2);
            poly(&[(7.0, 7.2), (7.0, 3.2), (20.2, 3.2), (20.2, 16.2), (16.0, 16.2)]);
        }
        Icon::Close => {
            line((6.2, 6.2), (17.8, 17.8));
            line((17.8, 6.2), (6.2, 17.8));
        }
        Icon::Upload => {
            line((12.0, 16.0), (12.0, 4.8));
            poly(&[(7.3, 9.5), (12.0, 4.7), (16.7, 9.5)]);
            poly(&[(4.0, 16.0), (4.0, 20.0), (20.0, 20.0), (20.0, 16.0)]);
        }
        Icon::File => {
            poly(&[
                (6.0, 3.0),
                (14.0, 3.0),
                (19.0, 8.0),
                (19.0, 21.0),
                (6.0, 21.0),
                (6.0, 3.0),
            ]);
            poly(&[(14.0, 3.0), (14.0, 8.0), (19.0, 8.0)]);
        }
        Icon::Alert => {
            poly(&[(12.0, 4.0), (21.0, 19.2), (3.0, 19.2), (12.0, 4.0)]);
            line((12.0, 9.0), (12.0, 14.0));
            dot(12.0, 16.6, 1.0);
        }
        Icon::Info => {
            circle(12.0, 12.0, 9.0);
            line((12.0, 11.0), (12.0, 16.6));
            dot(12.0, 7.7, 1.0);
        }
        Icon::Wind => {
            poly(&[
                (3.0, 7.6),
                (13.5, 7.6),
                (16.2, 7.3),
                (18.2, 5.8),
                (18.6, 4.2),
            ]);
            poly(&[
                (3.0, 12.2),
                (17.5, 12.2),
                (20.1, 13.2),
                (21.0, 15.2),
                (20.2, 17.2),
                (18.4, 18.0),
            ]);
            poly(&[(3.0, 16.8), (10.5, 16.8), (12.6, 17.6), (13.3, 19.2)]);
        }
        Icon::Clipboard => {
            outlined_rect(5.0, 4.8, 19.0, 20.5, 2.4);
            round_rect(8.6, 2.8, 15.4, 6.8, 1.4);
            line((8.6, 11.2), (15.4, 11.2));
            line((8.6, 15.4), (13.4, 15.4));
        }
        Icon::Loader => {
            let pts = arc(12.0, 12.0, 8.2, -90.0, 190.0, 24);
            painter.add(Shape::line(pts, stroke));
        }
        Icon::Refresh => {
            let pts = arc(12.0, 12.0, 8.0, -55.0, 235.0, 28);
            painter.add(Shape::line(pts, stroke));
            let end_angle: f32 = (-55.0f32).to_radians();
            let tip = p(12.0 + 8.0 * end_angle.cos(), 12.0 + 8.0 * end_angle.sin());
            // 箭头置于弧线起点的切线方向。
            let tangent = vec2(-end_angle.sin(), end_angle.cos());
            let normal = vec2(tangent.y, -tangent.x);
            let size = w * 3.0 / 24.0;
            painter.add(Shape::convex_polygon(
                vec![
                    tip + tangent * size * 0.9,
                    tip - normal * size * 0.75,
                    tip + normal * size * 0.75,
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Link => {
            circle(12.0, 12.0, 8.5);
            line((3.5, 12.0), (20.5, 12.0));
            poly(&[
                (12.0, 3.5),
                (8.6, 12.0),
                (12.0, 20.5),
                (15.4, 12.0),
                (12.0, 3.5),
            ]);
        }
        Icon::Move => {
            line((4.0, 12.0), (16.0, 12.0));
            poly(&[(12.0, 8.0), (16.5, 12.0), (12.0, 16.5)]);
            line((19.5, 5.0), (19.5, 19.0));
        }
        Icon::Traffic => {
            line((3.5, 19.5), (20.5, 19.5));
            line((7.0, 19.5), (7.0, 14.0));
            line((12.0, 19.5), (12.0, 10.0));
            line((17.0, 19.5), (17.0, 5.5));
            poly(&[(5.6, 10.2), (10.6, 6.0), (15.6, 8.2), (19.4, 3.8)]);
        }
        Icon::Calendar => {
            outlined_rect(3.5, 5.2, 20.5, 20.5, 2.4);
            line((3.5, 10.0), (20.5, 10.0));
            line((8.0, 3.2), (8.0, 7.2));
            line((16.0, 3.2), (16.0, 7.2));
            dot(8.0, 14.0, 1.1);
            dot(12.0, 14.0, 1.1);
            dot(16.0, 14.0, 1.1);
        }
    }
}

/// 绘制旋转加载指示器，`phase` 取 0.0..1.0。
pub fn paint_spinner(
    painter: &Painter,
    rect: Rect,
    color: Color32,
    background: Color32,
    width: f32,
    phase: f32,
) {
    let center = rect.center();
    let radius = rect.width() * 0.5;
    painter.circle_stroke(center, radius, Stroke::new(width, background));
    let start = phase * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
    let end = start + std::f32::consts::PI * 1.35;
    let steps = 24;
    let mut points = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let angle = start + (end - start) * t;
        points.push(pos2(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        ));
    }
    painter.add(Shape::line(points, Stroke::new(width, color)));
}