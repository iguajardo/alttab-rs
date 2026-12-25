use crate::state::Rect;

pub const CARD_PADDING: f64 = 10.0;
pub const CARD_FOOTER_HEIGHT: f64 = 30.0;
pub const CARD_GAP: f64 = 14.0;
pub const PANEL_MARGIN: f64 = 20.0;

#[derive(Debug, Clone, PartialEq)]
pub struct CardRect {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub thumb_width: f64,
    pub thumb_height: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HudLayout {
    pub panel_x: f64,
    pub panel_y: f64,
    pub panel_width: f64,
    pub panel_height: f64,
    pub columns: usize,
    pub rows: usize,
    pub cards: Vec<CardRect>,
}

/// Computes panel frame (in AppKit screen bottom-left coordinates) and card rects
/// (in panel content view bottom-left coordinates).
pub fn compute_hud_layout(
    item_count: usize,
    screen: Rect,
    max_columns: usize,
    thumb_w: f64,
    thumb_h: f64,
) -> HudLayout {
    if item_count == 0 {
        return HudLayout {
            panel_x: screen.x + screen.width * 0.5,
            panel_y: screen.y + screen.height * 0.5,
            panel_width: 0.0,
            panel_height: 0.0,
            columns: 0,
            rows: 0,
            cards: Vec::new(),
        };
    }

    let safe_max_cols = max_columns.max(1);
    let columns = item_count.min(safe_max_cols);
    let rows = item_count.div_ceil(columns);

    let raw_card_w = thumb_w + CARD_PADDING * 2.0;
    let raw_card_h = thumb_h + CARD_PADDING * 2.0 + CARD_FOOTER_HEIGHT;

    let raw_panel_w =
        PANEL_MARGIN * 2.0 + columns as f64 * raw_card_w + (columns.saturating_sub(1)) as f64 * CARD_GAP;
    let raw_panel_h =
        PANEL_MARGIN * 2.0 + rows as f64 * raw_card_h + (rows.saturating_sub(1)) as f64 * CARD_GAP;

    let max_panel_w = (screen.width * 0.85).max(120.0);
    let max_panel_h = (screen.height * 0.80).max(120.0);

    let scale_w = if raw_panel_w > max_panel_w {
        max_panel_w / raw_panel_w
    } else {
        1.0
    };
    let scale_h = if raw_panel_h > max_panel_h {
        max_panel_h / raw_panel_h
    } else {
        1.0
    };
    let scale = scale_w.min(scale_h);

    let scaled_thumb_w = thumb_w * scale;
    let scaled_thumb_h = thumb_h * scale;
    let card_w = scaled_thumb_w + CARD_PADDING * 2.0;
    let card_h = scaled_thumb_h + CARD_PADDING * 2.0 + CARD_FOOTER_HEIGHT;

    let panel_w =
        PANEL_MARGIN * 2.0 + columns as f64 * card_w + (columns.saturating_sub(1)) as f64 * CARD_GAP;
    let panel_h =
        PANEL_MARGIN * 2.0 + rows as f64 * card_h + (rows.saturating_sub(1)) as f64 * CARD_GAP;

    let panel_x = screen.x + (screen.width - panel_w) * 0.5;
    let panel_y = screen.y + (screen.height - panel_h) * 0.5;

    let mut cards = Vec::with_capacity(item_count);
    for idx in 0..item_count {
        let row = idx / columns;
        let col = idx % columns;
        // Center incomplete last row horizontally
        let items_in_row = if row == rows - 1 {
            item_count - row * columns
        } else {
            columns
        };
        let row_w =
            items_in_row as f64 * card_w + (items_in_row.saturating_sub(1)) as f64 * CARD_GAP;
        let row_start_x = (panel_w - row_w) * 0.5;

        let x = row_start_x + col as f64 * (card_w + CARD_GAP);
        // Row 0 is at the top of the panel in AppKit bottom-left coordinates
        let y = panel_h - PANEL_MARGIN - (row + 1) as f64 * card_h - row as f64 * CARD_GAP;

        cards.push(CardRect {
            index: idx,
            x,
            y,
            width: card_w,
            height: card_h,
            thumb_width: scaled_thumb_w,
            thumb_height: scaled_thumb_h,
        });
    }

    HudLayout {
        panel_x,
        panel_y,
        panel_width: panel_w,
        panel_height: panel_h,
        columns,
        rows,
        cards,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macbook_screen() -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            width: 1470.0,
            height: 923.0,
        }
    }

    #[test]
    fn empty_layout_returns_zero_cards() {
        let layout = compute_hud_layout(0, macbook_screen(), 5, 240.0, 150.0);
        assert_eq!(layout.cards.len(), 0);
        assert_eq!(layout.columns, 0);
        assert_eq!(layout.rows, 0);
    }

    #[test]
    fn single_row_is_centered_on_screen() {
        let screen = macbook_screen();
        let layout = compute_hud_layout(3, screen, 5, 240.0, 150.0);
        assert_eq!(layout.columns, 3);
        assert_eq!(layout.rows, 1);
        assert_eq!(layout.cards.len(), 3);
        let center_x = layout.panel_x + layout.panel_width * 0.5;
        let center_y = layout.panel_y + layout.panel_height * 0.5;
        assert!((center_x - screen.width * 0.5).abs() < 0.01);
        assert!((center_y - screen.height * 0.5).abs() < 0.01);
        assert!(layout.cards[0].x < layout.cards[1].x);
        assert!(layout.cards[1].x < layout.cards[2].x);
    }

    #[test]
    fn multi_row_wraps_top_to_bottom_and_centers_last_row() {
        let layout = compute_hud_layout(7, macbook_screen(), 5, 240.0, 150.0);
        assert_eq!(layout.columns, 5);
        assert_eq!(layout.rows, 2);
        // Row 0 is visually higher (greater y in AppKit coords) than row 1
        assert!(layout.cards[0].y > layout.cards[5].y);
        // Last row (2 cards) is centered horizontally
        let last_row_left = layout.cards[5].x;
        let last_row_right = layout.panel_width - (layout.cards[6].x + layout.cards[6].width);
        assert!((last_row_left - last_row_right).abs() < 0.01);
    }

    #[test]
    fn many_windows_downscale_to_fit_small_screen() {
        let small = Rect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let layout = compute_hud_layout(20, small, 5, 240.0, 150.0);
        assert!(layout.cards[0].thumb_width < 240.0);
        assert!(layout.cards[0].thumb_height < 150.0);
        assert!(layout.panel_width <= small.width);
        assert!(layout.panel_height <= small.height);
    }
}
