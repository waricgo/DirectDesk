use eframe::egui;

/// Generates the 64x64 RGBA DirectDesk 4-corner-arrows window icon directly in pure Rust.
pub fn build_window_icon() -> egui::IconData {
    let size = 64usize;
    let mut rgba = vec![0u8; size * size * 4];

    let set_px = |buf: &mut [u8], x: i32, y: i32, c: [u8; 4]| {
        if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
            return;
        }
        let idx = (y as usize * size + x as usize) * 4;
        buf[idx..idx + 4].copy_from_slice(&c);
    };

    let draw_disk = |buf: &mut [u8], cx: f32, cy: f32, r: f32, c: [u8; 4]| {
        let r2 = r * r;
        for y in 0..size as i32 {
            for x in 0..size as i32 {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                if dx * dx + dy * dy <= r2 {
                    set_px(buf, x, y, c);
                }
            }
        }
    };

    let draw_thick_line = |buf: &mut [u8], x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: [u8; 4]| {
        let steps = 48;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = x0 + (x1 - x0) * t;
            let py = y0 + (y1 - y0) * t;
            draw_disk(buf, px, py, r, c);
        }
    };

    // Rounded dark-navy background
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            let rx = (x as f32 - 31.5).abs();
            let ry = (y as f32 - 31.5).abs();
            let inside = if rx <= 20.0 || ry <= 20.0 {
                true
            } else {
                let dx = rx - 20.0;
                let dy = ry - 20.0;
                dx * dx + dy * dy <= 11.5 * 11.5
            };
            if inside {
                let t = (x + y) as f32 / 128.0;
                let r = (11.0 + t * 13.0) as u8;
                let g = (18.0 + t * 21.0) as u8;
                let b = (34.0 + t * 40.0) as u8;
                set_px(&mut rgba, x, y, [r, g, b, 255]);
            }
        }
    }

    let cyan = [56, 189, 248, 255];
    let blue = [59, 130, 246, 255];
    let emerald = [16, 185, 129, 255];
    let mint = [209, 250, 229, 255];

    // Four inward arrows
    draw_thick_line(&mut rgba, 13.0, 13.0, 24.0, 24.0, 2.8, cyan);
    draw_thick_line(&mut rgba, 24.0, 24.0, 18.0, 24.0, 2.2, cyan);
    draw_thick_line(&mut rgba, 24.0, 24.0, 24.0, 18.0, 2.2, cyan);

    draw_thick_line(&mut rgba, 50.0, 13.0, 39.0, 24.0, 2.8, cyan);
    draw_thick_line(&mut rgba, 39.0, 24.0, 45.0, 24.0, 2.2, cyan);
    draw_thick_line(&mut rgba, 39.0, 24.0, 39.0, 18.0, 2.2, cyan);

    draw_thick_line(&mut rgba, 50.0, 50.0, 39.0, 39.0, 2.8, blue);
    draw_thick_line(&mut rgba, 39.0, 39.0, 45.0, 39.0, 2.2, blue);
    draw_thick_line(&mut rgba, 39.0, 39.0, 39.0, 45.0, 2.2, blue);

    draw_thick_line(&mut rgba, 13.0, 50.0, 24.0, 39.0, 2.8, blue);
    draw_thick_line(&mut rgba, 24.0, 39.0, 18.0, 39.0, 2.2, blue);
    draw_thick_line(&mut rgba, 24.0, 39.0, 24.0, 45.0, 2.2, blue);

    // Center P2P node
    draw_disk(&mut rgba, 31.5, 31.5, 5.5, emerald);
    draw_disk(&mut rgba, 31.5, 31.5, 2.5, mint);

    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

/// Paints the crisp vector DirectDesk 4-corner-arrows badge inside egui UI.
pub fn paint_brand_badge(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 7.0, egui::Color32::from_rgb(16, 28, 54));
    p.rect_stroke(
        rect,
        7.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(96, 165, 250, 95)),
    );

    let pt = |nx: f32, ny: f32| egui::pos2(rect.left() + nx * rect.width(), rect.top() + ny * rect.height());
    let s = (size / 24.0).max(0.8);
    let cyan = egui::Stroke::new(2.2 * s, egui::Color32::from_rgb(56, 189, 248));
    let blue = egui::Stroke::new(2.2 * s, egui::Color32::from_rgb(59, 130, 246));

    p.line_segment([pt(0.20, 0.20), pt(0.39, 0.39)], cyan);
    p.line_segment([pt(0.80, 0.20), pt(0.61, 0.39)], cyan);
    p.line_segment([pt(0.80, 0.80), pt(0.61, 0.61)], blue);
    p.line_segment([pt(0.20, 0.80), pt(0.39, 0.61)], blue);

    p.circle_filled(pt(0.5, 0.5), 2.8 * s, egui::Color32::from_rgb(16, 185, 129));
    p.circle_filled(pt(0.5, 0.5), 1.3 * s, egui::Color32::from_rgb(209, 250, 229));
}
