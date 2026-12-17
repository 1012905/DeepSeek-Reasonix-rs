//! Image placeholder painting.

use crate::tree::ImageNode;
use crate::{Align, ImagePayload, Painter, Rect, Style, WrapMode};

pub(crate) fn paint(image: &mut ImageNode, rect: Rect, painter: &mut Painter<'_>) {
    if rect.is_empty() {
        return;
    }
    let rect = Rect::new(
        rect.x,
        rect.y,
        rect.width.min(image.width),
        rect.height.min(image.height),
    );
    if rect.is_empty() {
        return;
    }
    if let Some(surface) = image.surface.clone() {
        let payload = image.payload.clone().unwrap_or_else(|| image.id.clone());
        let data = ImagePayload {
            surface,
            encoded: image.encoded.clone(),
            quality: image.quality,
            class: image.class,
        };
        painter.image_data(image.id.clone(), payload, data, rect);
        return;
    }
    painter.fill(rect, image.style);
    painter.image(image.id.clone(), rect);

    let label = if image.alt.is_empty() {
        format!("[image {}×{}]", image.width, image.height)
    } else {
        image.alt.clone()
    };
    let style = Style::default().dim();
    let width = rect.width.saturating_sub(2);
    if width > 0 && rect.height > 0 {
        painter.text(
            Rect::new(rect.x.saturating_add(1), rect.y, width, 1),
            &label,
            style,
            WrapMode::Truncate,
            Align::Left,
        );
    }
}
