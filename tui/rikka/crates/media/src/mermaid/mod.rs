//! Mermaid pipelines: Unicode text (default path) and SVG → RGBA rasters.
//!
//! Only fences whose language is `mermaid` reach this module. Each path
//! validates its own source, so an engine gap falls back to the raw fence.

pub mod raster;
pub mod text;

/// Raster path anchors to the terminal em and caps at the request box.
pub const MERMAID_RASTER_MAX_ROWS: u16 = 52;
/// Font size baked into the generated SVG.
pub const FONT_PX: f32 = 14.0;
/// Hard source cap before parsing.
pub const MERMAID_MAX_SOURCE_CHARS: usize = 16 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MediaTheme;

    /// Intersection types that both engines must handle for the S4 exit gate.
    const INTERSECTION: &[(&str, &str)] = &[
        ("flowchart-lr", "flowchart LR\n  A[Start] --> B[End]"),
        ("flowchart-td", "flowchart TD\n  A --> B"),
        ("sequence", "sequenceDiagram\n  Alice->>Bob: Hi"),
        ("class", "classDiagram\n  class Animal\n  Animal <|-- Dog"),
        (
            "state",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running",
        ),
        ("er", "erDiagram\n  CUSTOMER ||--o{ ORDER : places"),
        ("pie", "pie\n  \"A\" : 30\n  \"B\" : 70"),
        (
            "gantt",
            "gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section S\n  Task :a1, 2024-01-01, 30d",
        ),
        (
            "journey",
            "journey\n  title Day\n  section S\n  Task: 5: Me",
        ),
        ("timeline", "timeline\n  title Plan\n  2024 : Event"),
        ("gitGraph", "gitGraph\n  commit\n  commit"),
        ("mindmap", "mindmap\n  root((Root))\n    Child"),
        (
            "quadrant",
            "quadrantChart\n  title Q\n  x-axis Low --> High\n  y-axis Low --> High\n  A: [0.3, 0.6]",
        ),
        (
            "xychart",
            "xychart-beta\n  title C\n  x-axis [a, b]\n  bar [1, 2]",
        ),
        ("block", "block-beta\n  A[\"A\"]\n  B[\"B\"]\n  A --> B"),
        ("packet", "packet-beta\n  0-15: \"Source Port\""),
        ("sankey", "sankey-beta\nA,B,10\nB,C,5"),
        (
            "architecture",
            "architecture-beta\n  group g[Group]\n  service s1(server)[One] in g\n  service s2(server)[Two] in g\n  s1:R --> L:s2",
        ),
        (
            "requirement",
            "requirementDiagram\n  requirement r {\n    id: 1\n    text: t\n    risk: low\n    verifymethod: test\n  }",
        ),
    ];

    #[test]
    fn intersection_types_render_on_both_paths() {
        for (kind, source) in INTERSECTION {
            text::artwork(source, 60)
                .unwrap_or_else(|error| panic!("{kind} text path failed: {error:?}"));
            raster::render(source, 320, 192, 16, MediaTheme::LIGHT)
                .unwrap_or_else(|error| panic!("{kind} raster path failed: {error:?}"));
        }
    }

    #[test]
    fn svg_only_types_fall_back_to_text_errors() {
        let source = "kanban\n  todo[Todo]\n    task[Task]";
        assert!(
            text::artwork(source, 60).is_err(),
            "kanban must not render as text"
        );
        raster::render(source, 320, 192, 16, MediaTheme::LIGHT)
            .expect("mermaid-svg must render kanban");
    }

    #[test]
    fn unknown_sources_fail_on_both_paths() {
        let source = "not-diagram\n  nonsense";
        assert!(text::artwork(source, 60).is_err());
        assert!(raster::render(source, 320, 192, 16, MediaTheme::LIGHT).is_err());
    }
}
