use crate::config::Config;
use crate::macos::capture::Thumbnail;
use crate::macos::windows::{query_space_topology, spaces_for_window};
use crate::state::{Pid, Rect, SpaceId, WindowId, WindowInfo};
use crate::ui::layout::{compute_hud_layout, CARD_FOOTER_HEIGHT, CARD_PADDING};
use objc2::rc::{autoreleasepool, Retained};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSFont, NSImage, NSImageScaling, NSImageView, NSPanel,
    NSRunningApplication, NSScreen, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSString;
use std::collections::{HashMap, HashSet};

/// Returns `true` if the HUD panel is present on at least one currently active Space
/// (or if `current_spaces` is empty as a safe fallback to avoid recreation loops).
pub fn panel_matches_active_space(panel_spaces: &[SpaceId], current_spaces: &HashSet<SpaceId>) -> bool {
    current_spaces.is_empty() || panel_spaces.iter().any(|sid| current_spaces.contains(sid))
}

#[inline]
fn rect_from_cg(f: CGRect) -> Rect {
    Rect { x: f.origin.x, y: f.origin.y, width: f.size.width, height: f.size.height }
}

fn make_label(text: &str, frame: Option<CGRect>, font: &NSFont, color: &NSColor, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    if let Some(f) = frame {
        label.setFrame(f);
    } else {
        label.sizeToFit();
    }
    label
}

#[derive(Debug, Default)]
struct RenderedState {
    ids: Vec<WindowId>,
    thumb_gen: u64,
    screen: Rect,
    selected_index: usize,
    panel_visible: bool,
}

impl RenderedState {
    fn can_fast_update_selection(
        &self,
        incoming_ids: &[WindowId],
        thumb_gen: u64,
        screen: Rect,
        card_count: usize,
    ) -> bool {
        self.panel_visible
            && self.thumb_gen == thumb_gen
            && self.screen == screen
            && card_count == incoming_ids.len()
            && self.ids == incoming_ids
    }
}

struct CardPalette {
    sel_bg: Retained<NSColor>,
    sel_border: Retained<NSColor>,
    idle_bg: Retained<NSColor>,
    idle_border: Retained<NSColor>,
    thumb_bg: Retained<NSColor>,
    badge_text: Retained<NSColor>,
}

impl CardPalette {
    fn new() -> Self {
        Self {
            sel_bg: NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.52, 0.98, 0.28),
            sel_border: NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.67, 1.0, 0.95),
            idle_bg: NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.06),
            idle_border: NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.10),
            thumb_bg: NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.08, 0.10, 0.65),
            badge_text: NSColor::colorWithSRGBRed_green_blue_alpha(0.85, 0.92, 1.0, 0.95),
        }
    }
}

fn apply_card_selection(card_view: &NSView, selected: bool, palette: &CardPalette) {
    if let Some(layer) = card_view.layer() {
        let (bg, border, width) = if selected {
            (&palette.sel_bg, &palette.sel_border, 2.5)
        } else {
            (&palette.idle_bg, &palette.idle_border, 1.0)
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
        layer.setBorderColor(Some(&border.CGColor()));
        layer.setBorderWidth(width);
    }
}

struct PanelParts {
    panel: Retained<NSPanel>,
    blur_view: Retained<NSVisualEffectView>,
    cards_container: Retained<NSView>,
    palette: CardPalette,
    card_views: Vec<Retained<NSView>>,
    rendered: RenderedState,
    has_shown: bool,
}

impl PanelParts {
    fn new(mtm: MainThreadMarker) -> Self {
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 200.0));
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        // Must call `setFloatingPanel(true)` BEFORE `setLevel(101)`.
        panel.setFloatingPanel(true);
        panel.setLevel(101);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let blur_view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), rect);
        blur_view.setMaterial(NSVisualEffectMaterial::HUDWindow);
        blur_view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        blur_view.setState(NSVisualEffectState::Active);
        blur_view.setWantsLayer(true);
        if let Some(layer) = blur_view.layer() {
            layer.setCornerRadius(16.0);
            layer.setMasksToBounds(true);
            layer.setBorderWidth(1.0);
            let border = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.18).CGColor();
            layer.setBorderColor(Some(&border));
        }

        let cards_container = NSView::initWithFrame(NSView::alloc(mtm), rect);
        blur_view.addSubview(&cards_container);
        panel.setContentView(Some(&blur_view));

        Self {
            panel,
            blur_view,
            cards_container,
            palette: CardPalette::new(),
            card_views: Vec::new(),
            rendered: RenderedState::default(),
            has_shown: false,
        }
    }

    fn prepare_frame(&mut self, panel_x: f64, panel_y: f64, width: f64, height: f64) {
        self.panel.setFrame_display(
            CGRect::new(CGPoint::new(panel_x, panel_y), CGSize::new(width, height)),
            true,
        );
        let local = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height));
        self.blur_view.setFrame(local);
        self.cards_container.setFrame(local);
        for sv in self.cards_container.subviews().iter() {
            sv.removeFromSuperview();
        }
        self.card_views.clear();
    }
}

pub struct HudController {
    mtm: MainThreadMarker,
    parts: Option<PanelParts>,
    icon_cache: HashMap<Pid, Retained<NSImage>>,
}

impl HudController {
    /// Creates the controller lazily so macOS never anchors the panel to Desktop 1 at login.
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self { mtm, parts: None, icon_cache: HashMap::new() }
    }

    pub fn prune_icons(&mut self, active_pids: &[Pid]) {
        if !self.icon_cache.is_empty() {
            self.icon_cache.retain(|pid, _| active_pids.contains(pid));
        }
    }

    fn cached_app_icon(&mut self, pid: Pid) -> Option<Retained<NSImage>> {
        if let Some(icon) = self.icon_cache.get(&pid) {
            return Some(icon.clone());
        }
        let icon = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .and_then(|app| app.icon())?;
        self.icon_cache.insert(pid, icon.clone());
        Some(icon)
    }

    fn target_screen_rect(&self) -> Rect {
        let mouse = NSEvent::mouseLocation();
        for screen in NSScreen::screens(self.mtm).iter() {
            let f = screen.frame();
            if mouse.x >= f.origin.x
                && mouse.x <= f.origin.x + f.size.width
                && mouse.y >= f.origin.y
                && mouse.y <= f.origin.y + f.size.height
            {
                return rect_from_cg(f);
            }
        }
        NSScreen::mainScreen(self.mtm)
            .map(|s| rect_from_cg(s.frame()))
            .unwrap_or(Rect { x: 0.0, y: 0.0, width: 1440.0, height: 900.0 })
    }

    fn ensure_panel_on_active_space(&mut self) -> &mut PanelParts {
        let current_spaces = query_space_topology().current_spaces;
        let needs_recreate = match self.parts {
            None => true,
            Some(ref p) if p.has_shown => {
                let win_num = p.panel.windowNumber();
                if win_num <= 0 {
                    true
                } else {
                    let panel_spaces = spaces_for_window(win_num as u32);
                    if !panel_matches_active_space(&panel_spaces, &current_spaces) {
                        log::info!(
                            "HUD panel wid={} not in active spaces {:?} (had {:?}); recreating panel",
                            win_num, current_spaces, panel_spaces
                        );
                        p.panel.orderOut(None);
                        true
                    } else {
                        false
                    }
                }
            }
            Some(_) => false,
        };
        if needs_recreate {
            self.parts = Some(PanelParts::new(self.mtm));
        }
        self.parts.as_mut().expect("panel parts initialized")
    }

    pub fn sync_active_space(&mut self) {
        let _ = self.ensure_panel_on_active_space();
    }

    pub fn show_or_update(
        &mut self,
        windows: &[&WindowInfo],
        selected_index: usize,
        thumbnails: &HashMap<WindowId, Thumbnail>,
        thumb_gen: u64,
        cfg: &Config,
    ) {
        if windows.is_empty() {
            self.hide();
            return;
        }

        let screen = self.target_screen_rect();
        let incoming_ids: Vec<WindowId> = windows.iter().map(|w| w.id).collect();

        // O(1) fast path: when HUD is already visible with identical cards & thumbnails,
        // update only the old and new selected card CALayers (0 IPC, 0 subview rebuilds).
        if let Some(ref mut parts) = self.parts {
            if parts.rendered.can_fast_update_selection(&incoming_ids, thumb_gen, screen, parts.card_views.len()) {
                let prev = parts.rendered.selected_index;
                if prev != selected_index {
                    if let Some(v) = parts.card_views.get(prev) {
                        apply_card_selection(v, false, &parts.palette);
                    }
                    if let Some(v) = parts.card_views.get(selected_index) {
                        apply_card_selection(v, true, &parts.palette);
                    }
                    parts.rendered.selected_index = selected_index;
                }
                return;
            }
        }

        let icons: Vec<_> = windows.iter().map(|w| self.cached_app_icon(w.pid)).collect();
        let layout = compute_hud_layout(windows.len(), screen, cfg.max_columns, cfg.thumbnail_width, cfg.thumbnail_height);
        let mtm = self.mtm;
        let parts = self.ensure_panel_on_active_space();

        autoreleasepool(|_| {
            parts.prepare_frame(layout.panel_x, layout.panel_y, layout.panel_width, layout.panel_height);
            parts.card_views.reserve(windows.len());

            let thumb_bg_cg = parts.palette.thumb_bg.CGColor();
            let title_font = NSFont::systemFontOfSize(12.0);
            let badge_font = NSFont::boldSystemFontOfSize(10.0);
            let white = NSColor::whiteColor();

            for ((win, card), app_icon) in windows.iter().zip(&layout.cards).zip(&icons) {
                let card_view = NSView::initWithFrame(
                    NSView::alloc(mtm),
                    CGRect::new(CGPoint::new(card.x, card.y), CGSize::new(card.width, card.height)),
                );
                card_view.setWantsLayer(true);
                if let Some(layer) = card_view.layer() {
                    layer.setCornerRadius(10.0);
                    layer.setMasksToBounds(true);
                }
                apply_card_selection(&card_view, card.index == selected_index, &parts.palette);

                // Thumbnail view
                let thumb_view = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(
                        CGPoint::new(CARD_PADDING, CARD_PADDING + CARD_FOOTER_HEIGHT),
                        CGSize::new(card.thumb_width, card.thumb_height),
                    ),
                );
                thumb_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                thumb_view.setWantsLayer(true);
                if let Some(layer) = thumb_view.layer() {
                    layer.setCornerRadius(6.0);
                    layer.setMasksToBounds(true);
                    layer.setBackgroundColor(Some(&thumb_bg_cg));
                }
                if let Some(thumb) = thumbnails.get(&win.id) {
                    let size = CGSize::new(thumb.width as f64, thumb.height as f64);
                    let cg_ref: &CGImage = unsafe { &*(thumb.cg_image.as_ptr() as *const CGImage) };
                    let ns_img = NSImage::initWithCGImage_size(<NSImage as AnyThread>::alloc(), cg_ref, size);
                    thumb_view.setImage(Some(&ns_img));
                } else if let Some(ref icon) = app_icon {
                    thumb_view.setImage(Some(icon));
                }
                card_view.addSubview(&thumb_view);

                // Footer: app icon + title + optional Space/Min badge
                let icon_size = 18.0;
                let footer_y = CARD_PADDING + (CARD_FOOTER_HEIGHT - icon_size) * 0.5 - 2.0;
                let icon_view = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(CARD_PADDING, footer_y), CGSize::new(icon_size, icon_size)),
                );
                icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                if let Some(ref icon) = app_icon {
                    icon_view.setImage(Some(icon));
                }
                card_view.addSubview(&icon_view);

                let badge_text = if win.is_minimized {
                    Some("Min")
                } else if !win.is_on_current_space {
                    win.space_label.as_deref()
                } else {
                    None
                };

                let title_x = CARD_PADDING + icon_size + 6.0;
                let title_w = (card.width - title_x - CARD_PADDING - if badge_text.is_some() { 34.0 } else { 0.0 }).max(20.0);
                let display_title = if win.title.is_empty() {
                    std::borrow::Cow::Borrowed(win.app_name.as_str())
                } else {
                    std::borrow::Cow::Owned(format!("{} — {}", win.app_name, win.title))
                };
                let title_frame = CGRect::new(CGPoint::new(title_x, footer_y), CGSize::new(title_w, 18.0));
                card_view.addSubview(&make_label(&display_title, Some(title_frame), &title_font, &white, mtm));

                if let Some(badge) = badge_text {
                    let badge_frame = CGRect::new(
                        CGPoint::new(card.width - CARD_PADDING - 30.0, footer_y),
                        CGSize::new(30.0, 17.0),
                    );
                    card_view.addSubview(&make_label(badge, Some(badge_frame), &badge_font, &parts.palette.badge_text, mtm));
                }

                parts.cards_container.addSubview(&card_view);
                parts.card_views.push(card_view);
            }

            parts.panel.orderFrontRegardless();
            parts.has_shown = true;
            parts.rendered = RenderedState {
                ids: incoming_ids,
                thumb_gen,
                screen,
                selected_index,
                panel_visible: true,
            };
        });
    }

    pub fn show_toast(&mut self, message: &str) {
        let screen = self.target_screen_rect();
        let mtm = self.mtm;
        let parts = self.ensure_panel_on_active_space();

        let (toast_w, toast_h) = ((message.len() as f64 * 8.2 + 48.0).clamp(240.0, 560.0), 48.0);
        let (px, py) = (screen.x + (screen.width - toast_w) * 0.5, screen.y + (screen.height - toast_h) * 0.5);

        autoreleasepool(|_| {
            parts.prepare_frame(px, py, toast_w, toast_h);
            parts.rendered.panel_visible = false;
            let font = NSFont::boldSystemFontOfSize(13.0);
            let label = make_label(message, None, &font, &NSColor::whiteColor(), mtm);
            let sz = label.frame().size;
            label.setFrame(CGRect::new(
                CGPoint::new((toast_w - sz.width) * 0.5, (toast_h - sz.height) * 0.5),
                sz,
            ));
            parts.cards_container.addSubview(&label);
            parts.panel.orderFrontRegardless();
            parts.has_shown = true;
        });
    }

    pub fn hide(&mut self) {
        if let Some(ref mut parts) = self.parts {
            parts.rendered.panel_visible = false;
            parts.panel.orderOut(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_stuck_on_space_1_does_not_match_active_space_5() {
        let current: HashSet<SpaceId> = [5].into_iter().collect();
        assert!(!panel_matches_active_space(&[1], &current));
    }

    #[test]
    fn panel_joined_to_all_spaces_matches_active_space() {
        let current: HashSet<SpaceId> = [5].into_iter().collect();
        assert!(panel_matches_active_space(&[1, 4, 5, 6, 7, 8], &current));
    }

    #[test]
    fn empty_panel_spaces_fails_when_current_space_known() {
        let current: HashSet<SpaceId> = [5].into_iter().collect();
        assert!(!panel_matches_active_space(&[], &current));
    }

    #[test]
    fn empty_current_spaces_falls_back_to_true() {
        let current: HashSet<SpaceId> = HashSet::new();
        assert!(panel_matches_active_space(&[1], &current));
        assert!(panel_matches_active_space(&[], &current));
    }

    #[test]
    fn selection_only_fast_path_detection() {
        let screen = Rect { x: 0.0, y: 0.0, width: 1470.0, height: 923.0 };
        let state = RenderedState {
            ids: vec![10, 20, 30],
            thumb_gen: 7,
            screen,
            selected_index: 1,
            panel_visible: true,
        };
        assert!(state.can_fast_update_selection(&[10, 20, 30], 7, screen, 3));
        assert!(!state.can_fast_update_selection(&[10, 20, 30], 8, screen, 3));
        assert!(!state.can_fast_update_selection(&[10, 30, 20], 7, screen, 3));
        assert!(!state.can_fast_update_selection(&[10, 20, 30], 7, Rect { x: 1470.0, ..screen }, 3));
        assert!(!RenderedState { panel_visible: false, ..state }.can_fast_update_selection(&[10, 20, 30], 7, screen, 3));
    }
}
