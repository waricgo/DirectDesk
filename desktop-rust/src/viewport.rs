use serde::{Deserialize, Serialize};

pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 3.0;
pub const DEFAULT_EDGE_DEADZONE: f32 = 0.7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewportMode {
    #[default]
    #[serde(rename = "fit")]
    Fit,
    #[serde(rename = "fit-height")]
    FitHeight,
    #[serde(rename = "actual")]
    Actual,
    #[serde(rename = "smart")]
    Smart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SmartFollowStyle {
    #[default]
    #[serde(rename = "edge-pan")]
    EdgePan,
    #[serde(rename = "proportional")]
    Proportional,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportGeometry {
    pub zoom: f32,
    pub width: f32,
    pub height: f32,
    pub max_scroll_x: f32,
    pub max_scroll_y: f32,
    pub scrollable: bool,
}

pub fn clamp_f32(val: f32, min: f32, max: f32) -> f32 {
    if min > max {
        return min;
    }
    val.clamp(min, max)
}

pub fn compute_viewport_geometry(
    mode: ViewportMode,
    video_width: u32,
    video_height: u32,
    stage_width: f32,
    stage_height: f32,
    zoom_override: Option<f32>,
) -> ViewportGeometry {
    if video_width == 0 || video_height == 0 || stage_width <= 0.0 || stage_height <= 0.0 {
        return ViewportGeometry {
            zoom: 1.0,
            width: 0.0,
            height: 0.0,
            max_scroll_x: 0.0,
            max_scroll_y: 0.0,
            scrollable: false,
        };
    }

    let vw = video_width as f32;
    let vh = video_height as f32;
    let base_zoom = match mode {
        ViewportMode::Fit => (stage_width / vw).min(stage_height / vh),
        ViewportMode::FitHeight => stage_height / vh,
        ViewportMode::Actual => 1.0,
        ViewportMode::Smart => {
            if vw / vh >= 2.0 {
                stage_height / vh
            } else {
                (stage_height / vh).max(1.0)
            }
        }
    };

    let raw_zoom = match (zoom_override, mode) {
        (Some(z), m) if m != ViewportMode::Fit => z,
        _ => base_zoom,
    };
    let zoom = clamp_f32(raw_zoom, MIN_ZOOM, MAX_ZOOM);

    let width = (vw * zoom).round().max(1.0);
    let height = (vh * zoom).round().max(1.0);
    let max_scroll_x = (width - stage_width).max(0.0);
    let max_scroll_y = (height - stage_height).max(0.0);
    let scrollable = max_scroll_x > 2.0 || max_scroll_y > 2.0;

    ViewportGeometry {
        zoom,
        width,
        height,
        max_scroll_x,
        max_scroll_y,
        scrollable,
    }
}

pub fn compute_edge_pan_velocity(cursor_ratio: f32, deadzone: f32) -> f32 {
    let ratio = clamp_f32(cursor_ratio, 0.0, 1.0);
    let edge = (1.0 - clamp_f32(deadzone, 0.0, 1.0)) / 2.0;
    if edge <= 0.0 {
        return 0.0;
    }
    const EPS: f32 = 1e-6;
    if ratio <= EPS {
        return -1.0;
    }
    if ratio >= 1.0 - EPS {
        return 1.0;
    }
    if ratio < edge - EPS {
        let depth = clamp_f32((edge - ratio) / edge, 0.0, 1.0);
        -(depth * depth)
    } else if ratio > 1.0 - edge + EPS {
        let depth = clamp_f32((ratio - (1.0 - edge)) / edge, 0.0, 1.0);
        depth * depth
    } else {
        0.0
    }
}

pub fn compute_proportional_scroll(cursor_ratio: f32, max_scroll: f32, margin: f32) -> f32 {
    if max_scroll <= 0.0 {
        return 0.0;
    }
    let safe_margin = clamp_f32(margin, 0.0, 0.45);
    let span = 1.0 - 2.0 * safe_margin;
    if span <= 0.0 {
        return max_scroll / 2.0;
    }
    const EPS: f32 = 1e-6;
    if cursor_ratio <= safe_margin + EPS {
        return 0.0;
    }
    if cursor_ratio >= 1.0 - safe_margin - EPS {
        return max_scroll;
    }
    clamp_f32((cursor_ratio - safe_margin) / span, 0.0, 1.0) * max_scroll
}

pub fn detect_ultrawide_segments(video_width: u32, video_height: u32) -> usize {
    if video_width == 0 || video_height == 0 {
        return 0;
    }
    let aspect = video_width as f32 / video_height as f32;
    if aspect >= 4.0 {
        3
    } else if aspect >= 2.4 {
        2
    } else {
        0
    }
}

pub fn compute_segment_scroll_left(
    segment_index: usize,
    segment_count: usize,
    rendered_width: f32,
    stage_width: f32,
) -> f32 {
    let max_scroll_x = (rendered_width - stage_width).max(0.0);
    if segment_count <= 1 || max_scroll_x <= 0.0 {
        return 0.0;
    }
    let idx = segment_index.min(segment_count - 1) as f32;
    let seg_center = ((idx + 0.5) / segment_count as f32) * rendered_width;
    clamp_f32(seg_center - stage_width / 2.0, 0.0, max_scroll_x).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_5760x1080_modes_and_segments() {
        let fit = compute_viewport_geometry(ViewportMode::Fit, 5760, 1080, 1920.0, 1000.0, None);
        assert_eq!(fit.width, 1920.0);
        assert_eq!(fit.height, 360.0);
        assert!(!fit.scrollable);

        let fh =
            compute_viewport_geometry(ViewportMode::FitHeight, 5760, 1080, 1920.0, 1000.0, None);
        assert_eq!(fh.width, 5333.0);
        assert_eq!(fh.height, 1000.0);
        assert!(fh.scrollable);

        assert_eq!(detect_ultrawide_segments(5760, 1080), 3);
        assert_eq!(detect_ultrawide_segments(3840, 1080), 2);
        assert_eq!(detect_ultrawide_segments(1920, 1080), 0);

        assert_eq!(compute_segment_scroll_left(0, 3, 5333.0, 1920.0), 0.0);
        assert_eq!(compute_segment_scroll_left(1, 3, 5333.0, 1920.0), 1707.0);
        assert_eq!(compute_segment_scroll_left(2, 3, 5333.0, 1920.0), 3413.0);
    }

    #[test]
    fn edge_pan_and_proportional_bounds() {
        assert_eq!(compute_edge_pan_velocity(0.5, DEFAULT_EDGE_DEADZONE), 0.0);
        assert_eq!(compute_edge_pan_velocity(0.15, DEFAULT_EDGE_DEADZONE), 0.0);
        assert_eq!(compute_edge_pan_velocity(0.85, DEFAULT_EDGE_DEADZONE), 0.0);
        assert_eq!(compute_edge_pan_velocity(0.0, DEFAULT_EDGE_DEADZONE), -1.0);
        assert_eq!(compute_edge_pan_velocity(1.0, DEFAULT_EDGE_DEADZONE), 1.0);

        assert_eq!(compute_proportional_scroll(0.05, 3000.0, 0.05), 0.0);
        assert_eq!(compute_proportional_scroll(0.95, 3000.0, 0.05), 3000.0);
        assert!((compute_proportional_scroll(0.5, 3000.0, 0.05) - 1500.0).abs() < 0.01);
    }
}
