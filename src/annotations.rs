use serde::{Deserialize, Serialize};

const MAX_UNDO_HISTORY: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbaColor(pub [u8; 4]);

impl RgbaColor {
    pub const RED: Self = Self([239, 68, 68, 255]);
    pub const AMBER: Self = Self([245, 158, 11, 255]);
    pub const EMERALD: Self = Self([16, 185, 129, 255]);
    pub const SKY: Self = Self([56, 189, 248, 255]);
    pub const INDIGO: Self = Self([99, 102, 241, 255]);
    pub const WHITE: Self = Self([248, 250, 252, 255]);
    pub const SLATE: Self = Self([15, 23, 42, 255]);

    pub const PRESETS: [Self; 7] = [
        Self::RED,
        Self::AMBER,
        Self::EMERALD,
        Self::SKY,
        Self::INDIGO,
        Self::WHITE,
        Self::SLATE,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormRect {
    pub fn from_points(a: Point, b: Point) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn contains_with_tolerance(&self, pt: Point, tol: f32) -> bool {
        pt.x >= self.x - tol
            && pt.x <= self.right() + tol
            && pt.y >= self.y - tol
            && pt.y <= self.bottom() + tol
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlurMode {
    Pixelate,
    Blur,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationKind {
    Arrow {
        start: Point,
        end: Point,
        color: RgbaColor,
        stroke_width: f32,
    },
    Rect {
        rect: NormRect,
        color: RgbaColor,
        stroke_width: f32,
        fill: Option<RgbaColor>,
        corner_radius: f32,
    },
    Ellipse {
        rect: NormRect,
        color: RgbaColor,
        stroke_width: f32,
        fill: Option<RgbaColor>,
    },
    Text {
        pos: Point,
        content: String,
        color: RgbaColor,
        font_size: f32,
    },
    StepNumber {
        center: Point,
        number: u32,
        color: RgbaColor,
        radius: f32,
    },
    BlurRegion {
        rect: NormRect,
        mode: BlurMode,
        strength: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub kind: AnnotationKind,
}

fn distance_to_segment(pt: Point, a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f32::EPSILON {
        return (pt.x - a.x).hypot(pt.y - a.y);
    }
    let t = (((pt.x - a.x) * dx + (pt.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.x + t * dx;
    let proj_y = a.y + t * dy;
    (pt.x - proj_x).hypot(pt.y - proj_y)
}

impl Annotation {
    pub fn bounding_box(&self) -> NormRect {
        match &self.kind {
            AnnotationKind::Arrow {
                start,
                end,
                stroke_width,
                ..
            } => {
                let mut r = NormRect::from_points(*start, *end);
                let pad = stroke_width.max(8.0);
                r.x -= pad;
                r.y -= pad;
                r.width += pad * 2.0;
                r.height += pad * 2.0;
                r
            }
            AnnotationKind::Rect { rect, .. }
            | AnnotationKind::Ellipse { rect, .. }
            | AnnotationKind::BlurRegion { rect, .. } => *rect,
            AnnotationKind::Text {
                pos,
                content,
                font_size,
                ..
            } => {
                let line_count = content.lines().count().max(1) as f32;
                let max_chars = content
                    .lines()
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1) as f32;
                NormRect {
                    x: pos.x,
                    y: pos.y,
                    width: (max_chars * font_size * 0.6).max(*font_size),
                    height: line_count * font_size * 1.25,
                }
            }
            AnnotationKind::StepNumber { center, radius, .. } => NormRect {
                x: center.x - radius,
                y: center.y - radius,
                width: radius * 2.0,
                height: radius * 2.0,
            },
        }
    }

    pub fn hit_test(&self, pt: Point, tolerance: f32) -> bool {
        match &self.kind {
            AnnotationKind::Arrow {
                start,
                end,
                stroke_width,
                ..
            } => distance_to_segment(pt, *start, *end) <= tolerance + stroke_width * 0.5,
            AnnotationKind::Rect { rect, fill, .. } => {
                if fill.is_some() {
                    return rect.contains_with_tolerance(pt, tolerance);
                }
                if !rect.contains_with_tolerance(pt, tolerance) {
                    return false;
                }
                let inner = NormRect {
                    x: rect.x + tolerance,
                    y: rect.y + tolerance,
                    width: (rect.width - tolerance * 2.0).max(0.0),
                    height: (rect.height - tolerance * 2.0).max(0.0),
                };
                if rect.width <= tolerance * 2.0 || rect.height <= tolerance * 2.0 {
                    true
                } else {
                    !inner.contains_with_tolerance(pt, 0.0)
                }
            }
            AnnotationKind::Ellipse { rect, fill, .. } => {
                let rx = rect.width * 0.5;
                let ry = rect.height * 0.5;
                if rx <= f32::EPSILON || ry <= f32::EPSILON {
                    return rect.contains_with_tolerance(pt, tolerance);
                }
                let cx = rect.x + rx;
                let cy = rect.y + ry;
                let nx = (pt.x - cx) / rx;
                let ny = (pt.y - cy) / ry;
                let d = (nx * nx + ny * ny).sqrt();
                if fill.is_some() {
                    let tol_norm = tolerance / rx.min(ry);
                    d <= 1.0 + tol_norm
                } else {
                    let tol_norm = tolerance / rx.min(ry);
                    (d - 1.0).abs() <= tol_norm
                }
            }
            AnnotationKind::Text { .. } | AnnotationKind::BlurRegion { .. } => {
                self.bounding_box().contains_with_tolerance(pt, tolerance)
            }
            AnnotationKind::StepNumber { center, radius, .. } => {
                (pt.x - center.x).hypot(pt.y - center.y) <= radius + tolerance
            }
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match &mut self.kind {
            AnnotationKind::Arrow { start, end, .. } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            AnnotationKind::Rect { rect, .. }
            | AnnotationKind::Ellipse { rect, .. }
            | AnnotationKind::BlurRegion { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            AnnotationKind::Text { pos, .. } => {
                pos.x += dx;
                pos.y += dy;
            }
            AnnotationKind::StepNumber { center, .. } => {
                center.x += dx;
                center.y += dy;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GradientPreset {
    None,
    Sunset,
    Ocean,
    Aurora,
    Midnight,
    Lavender,
    Peach,
}

impl GradientPreset {
    pub const ALL: [Self; 7] = [
        Self::None,
        Self::Sunset,
        Self::Ocean,
        Self::Aurora,
        Self::Midnight,
        Self::Lavender,
        Self::Peach,
    ];

    pub fn colors(self) -> (RgbaColor, RgbaColor) {
        match self {
            Self::None => (
                RgbaColor([241, 245, 249, 255]),
                RgbaColor([226, 232, 240, 255]),
            ),
            Self::Sunset => (
                RgbaColor([244, 63, 94, 255]),
                RgbaColor([251, 146, 60, 255]),
            ),
            Self::Ocean => (
                RgbaColor([14, 165, 233, 255]),
                RgbaColor([99, 102, 241, 255]),
            ),
            Self::Aurora => (
                RgbaColor([16, 185, 129, 255]),
                RgbaColor([59, 130, 246, 255]),
            ),
            Self::Midnight => (RgbaColor([15, 23, 42, 255]), RgbaColor([51, 65, 85, 255])),
            Self::Lavender => (
                RgbaColor([168, 85, 247, 255]),
                RgbaColor([236, 72, 153, 255]),
            ),
            Self::Peach => (
                RgbaColor([253, 186, 116, 255]),
                RgbaColor([251, 113, 133, 255]),
            ),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Slate",
            Self::Sunset => "Sunset",
            Self::Ocean => "Ocean",
            Self::Aurora => "Aurora",
            Self::Midnight => "Midnight",
            Self::Lavender => "Lavender",
            Self::Peach => "Peach",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeautifyConfig {
    pub enabled: bool,
    pub padding: u32,
    pub corner_radius: f32,
    pub shadow_blur: f32,
    pub shadow_offset_y: f32,
    pub shadow_alpha: u8,
    pub gradient: GradientPreset,
}

impl Default for BeautifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            padding: 48,
            corner_radius: 16.0,
            shadow_blur: 24.0,
            shadow_offset_y: 12.0,
            shadow_alpha: 110,
            gradient: GradientPreset::Ocean,
        }
    }
}

#[derive(Debug, Clone)]
struct DocSnapshot {
    annotations: Vec<Annotation>,
    beautify: BeautifyConfig,
    next_step_number: u32,
}

#[derive(Debug, Clone)]
pub struct AnnotationDocument {
    pub annotations: Vec<Annotation>,
    pub beautify: BeautifyConfig,
    next_id: u64,
    next_step_number: u32,
    undo_stack: Vec<DocSnapshot>,
    redo_stack: Vec<DocSnapshot>,
}

impl Default for AnnotationDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnotationDocument {
    pub fn new() -> Self {
        Self {
            annotations: Vec::new(),
            beautify: BeautifyConfig::default(),
            next_id: 1,
            next_step_number: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn snapshot(&self) -> DocSnapshot {
        DocSnapshot {
            annotations: self.annotations.clone(),
            beautify: self.beautify.clone(),
            next_step_number: self.next_step_number,
        }
    }

    fn restore(&mut self, snap: DocSnapshot) {
        self.annotations = snap.annotations;
        self.beautify = snap.beautify;
        self.next_step_number = snap.next_step_number;
    }

    pub fn push_undo_checkpoint(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.snapshot());
        self.redo_stack.clear();
    }

    pub fn add_annotation(&mut self, kind: AnnotationKind) -> u64 {
        self.push_undo_checkpoint();
        let id = self.next_id;
        self.next_id += 1;
        if let AnnotationKind::StepNumber { number, .. } = kind {
            self.next_step_number = self.next_step_number.max(number.saturating_add(1));
        }
        self.annotations.push(Annotation { id, kind });
        id
    }

    pub fn delete_annotation(&mut self, id: u64) -> bool {
        if let Some(pos) = self.annotations.iter().position(|a| a.id == id) {
            self.push_undo_checkpoint();
            self.annotations.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn move_annotation(&mut self, id: u64, dx: f32, dy: f32) -> bool {
        if let Some(ann) = self.annotations.iter_mut().find(|a| a.id == id) {
            ann.translate(dx, dy);
            true
        } else {
            false
        }
    }

    pub fn set_beautify(&mut self, cfg: BeautifyConfig) {
        if self.beautify != cfg {
            self.push_undo_checkpoint();
            self.beautify = cfg;
        }
    }

    pub fn hit_test_topmost(&self, pt: Point, tolerance: f32) -> Option<u64> {
        self.annotations
            .iter()
            .rev()
            .find(|a| a.hit_test(pt, tolerance))
            .map(|a| a.id)
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.snapshot());
            self.restore(prev);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.snapshot());
            self.restore(next);
            true
        } else {
            false
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn next_step(&self) -> u32 {
        self.next_step_number
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_move_delete_and_undo_redo() {
        let mut doc = AnnotationDocument::new();
        assert!(!doc.can_undo());
        assert!(!doc.can_redo());

        let id = doc.add_annotation(AnnotationKind::Rect {
            rect: NormRect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 50.0,
            },
            color: RgbaColor::RED,
            stroke_width: 3.0,
            fill: None,
            corner_radius: 4.0,
        });
        assert_eq!(doc.annotations.len(), 1);
        assert!(doc.can_undo());

        doc.push_undo_checkpoint();
        assert!(doc.move_annotation(id, 25.0, -5.0));
        assert_eq!(doc.annotations[0].bounding_box().x, 35.0);
        assert_eq!(doc.annotations[0].bounding_box().y, 15.0);

        assert!(doc.undo());
        assert_eq!(doc.annotations[0].bounding_box().x, 10.0);
        assert!(doc.can_redo());

        assert!(doc.redo());
        assert_eq!(doc.annotations[0].bounding_box().x, 35.0);

        assert!(doc.delete_annotation(id));
        assert!(doc.annotations.is_empty());
        assert!(doc.undo());
        assert_eq!(doc.annotations.len(), 1);

        // New mutation clears redo stack.
        doc.add_annotation(AnnotationKind::StepNumber {
            center: Point::new(50.0, 50.0),
            number: doc.next_step(),
            color: RgbaColor::INDIGO,
            radius: 16.0,
        });
        assert!(!doc.can_redo());
        assert_eq!(doc.next_step(), 2);
    }

    #[test]
    fn step_number_increments_and_restores_on_undo() {
        let mut doc = AnnotationDocument::new();
        assert_eq!(doc.next_step(), 1);
        doc.add_annotation(AnnotationKind::StepNumber {
            center: Point::new(10.0, 10.0),
            number: doc.next_step(),
            color: RgbaColor::RED,
            radius: 16.0,
        });
        assert_eq!(doc.next_step(), 2);
        doc.add_annotation(AnnotationKind::StepNumber {
            center: Point::new(40.0, 40.0),
            number: doc.next_step(),
            color: RgbaColor::RED,
            radius: 16.0,
        });
        assert_eq!(doc.next_step(), 3);
        assert!(doc.undo());
        assert_eq!(doc.next_step(), 2);
    }

    #[test]
    fn hit_test_all_annotation_kinds() {
        let mut doc = AnnotationDocument::new();
        let arrow = doc.add_annotation(AnnotationKind::Arrow {
            start: Point::new(0.0, 0.0),
            end: Point::new(100.0, 0.0),
            color: RgbaColor::RED,
            stroke_width: 4.0,
        });
        let rect = doc.add_annotation(AnnotationKind::Rect {
            rect: NormRect {
                x: 200.0,
                y: 10.0,
                width: 80.0,
                height: 60.0,
            },
            color: RgbaColor::SKY,
            stroke_width: 3.0,
            fill: None,
            corner_radius: 0.0,
        });
        let ellipse = doc.add_annotation(AnnotationKind::Ellipse {
            rect: NormRect {
                x: 320.0,
                y: 10.0,
                width: 60.0,
                height: 60.0,
            },
            color: RgbaColor::EMERALD,
            stroke_width: 3.0,
            fill: None,
        });
        let text = doc.add_annotation(AnnotationKind::Text {
            pos: Point::new(10.0, 120.0),
            content: "Hello".to_string(),
            color: RgbaColor::WHITE,
            font_size: 20.0,
        });
        let step = doc.add_annotation(AnnotationKind::StepNumber {
            center: Point::new(200.0, 150.0),
            number: 1,
            color: RgbaColor::INDIGO,
            radius: 16.0,
        });
        let blur = doc.add_annotation(AnnotationKind::BlurRegion {
            rect: NormRect {
                x: 300.0,
                y: 120.0,
                width: 50.0,
                height: 40.0,
            },
            mode: BlurMode::Pixelate,
            strength: 8,
        });

        assert_eq!(
            doc.hit_test_topmost(Point::new(50.0, 2.0), 6.0),
            Some(arrow)
        );
        // Rect border hits, interior misses when unfilled.
        assert_eq!(
            doc.hit_test_topmost(Point::new(200.0, 40.0), 6.0),
            Some(rect)
        );
        assert_eq!(doc.hit_test_topmost(Point::new(240.0, 40.0), 6.0), None);
        // Ellipse edge hits, center misses when unfilled.
        assert_eq!(
            doc.hit_test_topmost(Point::new(350.0, 10.0), 6.0),
            Some(ellipse)
        );
        assert_eq!(doc.hit_test_topmost(Point::new(350.0, 40.0), 6.0), None);
        assert_eq!(
            doc.hit_test_topmost(Point::new(25.0, 130.0), 4.0),
            Some(text)
        );
        assert_eq!(
            doc.hit_test_topmost(Point::new(205.0, 152.0), 4.0),
            Some(step)
        );
        assert_eq!(
            doc.hit_test_topmost(Point::new(325.0, 140.0), 2.0),
            Some(blur)
        );
    }

    #[test]
    fn beautify_undo_redo() {
        let mut doc = AnnotationDocument::new();
        assert!(!doc.beautify.enabled);
        let mut b = doc.beautify.clone();
        b.enabled = true;
        b.padding = 64;
        b.gradient = GradientPreset::Sunset;
        doc.set_beautify(b.clone());
        assert_eq!(doc.beautify, b);

        assert!(doc.undo());
        assert!(!doc.beautify.enabled);
        assert!(doc.redo());
        assert_eq!(doc.beautify.padding, 64);
    }
}
