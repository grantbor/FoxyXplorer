//! Read-only rectangle queries; adapters own additive/subtractive selection.
use super::{LineQueryStats, VertexRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarqueeMode {
    /// All original vertices inside, with at least one source vertex.
    Contained,
    /// Any visible anchor or displayed source edge intersects the rectangle.
    Intersects,
}

#[derive(Debug, Default, Clone)]
pub struct ObjectMarqueeResult {
    pub tracks: Vec<u64>,
    pub waypoints: Vec<u64>,
    pub stats: LineQueryStats,
}

#[derive(Debug, Default, Clone)]
pub struct VertexMarqueeResult {
    pub vertices: Vec<VertexRef>,
    pub stats: LineQueryStats,
}
