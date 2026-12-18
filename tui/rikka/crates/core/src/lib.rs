//! 终端绘制底座：格几何、样式、画布、文本测量、帧与命中区
//!
//! 这一层是终端前后端共用的词汇，不认识渲染树、布局与任何产品语义。
//! 树与布局在 `tui-render`，输入语义在 `tui-input`，系统终端接口在
//! `tui-terminal`

mod border;
mod canvas;
mod frame;
mod geometry;
mod hit;
mod image;
mod snapshot;
mod style;
mod text;
mod textmap;

pub use border::{Border, BorderSet};
pub use canvas::Canvas;
pub use frame::{Frame, Painter};
pub use geometry::{Padding, Rect, Size};
pub use hit::{
    CursorIcon, CursorRequest, CursorShape, HitAction, HitBlocker, HitMap, HitRegion, HitTip,
};
pub use image::{
    CellRect, EncodeLimits, ImageClass, ImageEncodeError, ImageEncodePolicy, ImagePayload,
    ImagePlacement, ImageProtocol, ImageQuality, ImageSurface, InkMargin, PixelRect,
    TERMINAL_ENCODE_BYTES, ink_margin,
};
pub use snapshot::{Snapshot, SnapshotRow};
pub use style::{Cell, Color, Gradient, Style};
pub use text::{
    Align, TextCache, TextNode, TextSpan, WrapMode, WrappedText, floor_boundary, sanitize,
};
pub use textmap::{HighlightSpan, TextBreak, TextMap, TextPoint, TextRegion, TextRow};
