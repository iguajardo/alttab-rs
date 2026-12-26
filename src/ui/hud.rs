use crate::config::Config;
use crate::macos::capture::Thumbnail;
use crate::macos::windows::{query_space_topology, spaces_for_window};
use crate::state::{Rect, SpaceId, WindowId, WindowInfo};
use crate::ui::layout::{compute_hud_layout, CARD_FOOTER_HEIGHT, CARD_PADDING};
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSFont, NSImage, NSImageScaling, NSImageView,
    NSPanel, NSRunningApplication, NSScreen, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSString;
use std::collections::{HashMap, HashSet};

/// Returns `true` if the HUD panel is present on at least one currently active Space
/// (or if `current_spaces` is empty as a safe fallback to avoid recreation loops).
pub fn panel_matches_active_space(
    panel_spaces: &[SpaceId],
    current_spaces: &HashSet<SpaceId>,
) -> bool {
    if current_spaces.is_empty() {
        return true;
    }
    panel_spaces.iter().any(|sid| current_spaces.contains(sid))
}

struct PanelParts {
    panel: Retained<NSPanel>,
    blur_view: Retained<NSVisualEffectView>,
    cards_container: Retained<NSView>,
    has_shown: bool,
}

impl PanelParts {
    fn new(mtm: MainThreadMarker) -> Self {
        let initial_rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 200.0));
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;

        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            initial_rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        );

        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        // Must call `setFloatingPanel(true)` BEFORE `setLevel(101)`, because AppKit resets
        // the window level back to NSFloatingWindowLevel (3) when toggling floating mode.
        panel.setFloatingPanel(true);
        panel.setLevel(101);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let blur_view =
            NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), initial_rect);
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

        let cards_container = NSView::initWithFrame(NSView::alloc(mtm), initial_rect);
        blur_view.addSubview(&cards_container);
        panel.setContentView(Some(&blur_view));

        Self {
            panel,
            blur_view,
            cards_container,
            has_shown: false,
        }
    }
}

pub struct HudController {
    mtm: MainThreadMarker,
    parts: Option<PanelParts>,
}

impl HudController {
    /// Creates the controller lazily without instantiating an `NSPanel` before `app.run()`,
    /// avoiding early-login Space binding bugs where macOS anchors the panel to Desktop 1 only.
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self { mtm, parts: None }
    }

    fn target_screen_rect(&self) -> Rect {
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(self.mtm);
        for screen in screens.iter() {
            let f = screen.frame();
            if mouse.x >= f.origin.x
                && mouse.x <= f.origin.x + f.size.width
                && mouse.y >= f.origin.y
                && mouse.y <= f.origin.y + f.size.height
            {
                return Rect {
                    x: f.origin.x,
                    y: f.origin.y,
                    width: f.size.width,
                    height: f.size.height,
                };
            }
        }
        if let Some(main) = NSScreen::mainScreen(self.mtm) {
            let f = main.frame();
            return Rect {
                x: f.origin.x,
                y: f.origin.y,
                width: f.size.width,
                height: f.size.height,
            };
        }
        Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        }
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
                    let wid = win_num as u32;
                    let panel_spaces = spaces_for_window(wid);
                    if !panel_matches_active_space(&panel_spaces, &current_spaces) {
                        log::info!(
                            "HUD panel wid={wid} not in active spaces {:?} (had {:?}); recreating panel",
                            current_spaces,
                            panel_spaces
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

    /// Proactively ensures the HUD panel exists and covers the active Space
    /// (called on `WorkspaceEvent::SpaceChanged` while the HUD is idle).
    pub fn sync_active_space(&mut self) {
        let _ = self.ensure_panel_on_active_space();
    }

    pub fn show_or_update(
        &mut self,
        windows: &[WindowInfo],
        selected_index: usize,
        thumbnails: &HashMap<WindowId, Thumbnail>,
        cfg: &Config,
    ) {
        if windows.is_empty() {
            self.hide();
            return;
        }

        let screen = self.target_screen_rect();
        let layout = compute_hud_layout(
            windows.len(),
            screen,
            cfg.max_columns,
            cfg.thumbnail_width,
            cfg.thumbnail_height,
        );
        let mtm = self.mtm;
        let parts = self.ensure_panel_on_active_space();

        let panel_rect = CGRect::new(
            CGPoint::new(layout.panel_x, layout.panel_y),
            CGSize::new(layout.panel_width, layout.panel_height),
        );
        parts.panel.setFrame_display(panel_rect, true);

        let local_bounds = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(layout.panel_width, layout.panel_height),
        );
        parts.blur_view.setFrame(local_bounds);
        parts.cards_container.setFrame(local_bounds);

        // Rebuild card subviews cleanly
        let existing_subviews = parts.cards_container.subviews();
        for sv in existing_subviews.iter() {
            sv.removeFromSuperview();
        }

        let sel_bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.52, 0.98, 0.28).CGColor();
        let sel_border =
            NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.67, 1.0, 0.95).CGColor();
        let idle_bg = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.06).CGColor();
        let idle_border =
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.10).CGColor();

        for (win, card) in windows.iter().zip(layout.cards.iter()) {
            let is_selected = card.index == selected_index;
            let card_frame = CGRect::new(
                CGPoint::new(card.x, card.y),
                CGSize::new(card.width, card.height),
            );
            let card_view = NSView::initWithFrame(NSView::alloc(mtm), card_frame);
            card_view.setWantsLayer(true);
            if let Some(layer) = card_view.layer() {
                layer.setCornerRadius(10.0);
                layer.setMasksToBounds(true);
                if is_selected {
                    layer.setBackgroundColor(Some(&sel_bg));
                    layer.setBorderColor(Some(&sel_border));
                    layer.setBorderWidth(2.5);
                } else {
                    layer.setBackgroundColor(Some(&idle_bg));
                    layer.setBorderColor(Some(&idle_border));
                    layer.setBorderWidth(1.0);
                }
            }

            // Thumbnail area
            let thumb_frame = CGRect::new(
                CGPoint::new(CARD_PADDING, CARD_PADDING + CARD_FOOTER_HEIGHT),
                CGSize::new(card.thumb_width, card.thumb_height),
            );
            let thumb_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), thumb_frame);
            thumb_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            thumb_view.setWantsLayer(true);
            if let Some(layer) = thumb_view.layer() {
                layer.setCornerRadius(6.0);
                layer.setMasksToBounds(true);
                let bg =
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.08, 0.10, 0.65).CGColor();
                layer.setBackgroundColor(Some(&bg));
            }

            let app_icon = NSRunningApplication::runningApplicationWithProcessIdentifier(win.pid)
                .and_then(|app| app.icon());

            if let Some(thumb) = thumbnails.get(&win.id) {
                let size = CGSize::new(thumb.width as f64, thumb.height as f64);
                let cg_ref: &CGImage = unsafe { &*(thumb.cg_image.as_ptr() as *const CGImage) };
                let ns_img =
                    NSImage::initWithCGImage_size(<NSImage as AnyThread>::alloc(), cg_ref, size);
                thumb_view.setImage(Some(&ns_img));
            } else if let Some(ref icon) = app_icon {
                thumb_view.setImage(Some(icon));
            }
            card_view.addSubview(&thumb_view);

            // Footer: small app icon + title + optional Space/Min badge
            let icon_size = 18.0;
            let footer_y = CARD_PADDING + (CARD_FOOTER_HEIGHT - icon_size) * 0.5 - 2.0;
            let icon_frame = CGRect::new(
                CGPoint::new(CARD_PADDING, footer_y),
                CGSize::new(icon_size, icon_size),
            );
            let icon_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), icon_frame);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(ref icon) = app_icon {
                icon_view.setImage(Some(icon));
            }
            card_view.addSubview(&icon_view);

            let badge_text = if win.is_minimized {
                Some("Min".to_string())
            } else if !win.is_on_current_space {
                win.space_label.clone()
            } else {
                None
            };

            let badge_width = if badge_text.is_some() { 34.0 } else { 0.0 };
            let title_x = CARD_PADDING + icon_size + 6.0;
            let title_w = (card.width - title_x - CARD_PADDING - badge_width).max(20.0);
            let title_frame = CGRect::new(
                CGPoint::new(title_x, footer_y),
                CGSize::new(title_w, 18.0),
            );

            let display_title = if win.title.is_empty() {
                win.app_name.clone()
            } else {
                format!("{} — {}", win.app_name, win.title)
            };
            let ns_title = NSString::from_str(&display_title);
            let label = NSTextField::labelWithString(&ns_title, mtm);
            label.setFrame(title_frame);
            label.setTextColor(Some(&NSColor::whiteColor()));
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            card_view.addSubview(&label);

            if let Some(badge) = badge_text {
                let badge_frame = CGRect::new(
                    CGPoint::new(card.width - CARD_PADDING - 30.0, footer_y),
                    CGSize::new(30.0, 17.0),
                );
                let ns_badge = NSString::from_str(&badge);
                let badge_label = NSTextField::labelWithString(&ns_badge, mtm);
                badge_label.setFrame(badge_frame);
                badge_label.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.85, 0.92, 1.0, 0.95,
                )));
                badge_label.setFont(Some(&NSFont::boldSystemFontOfSize(10.0)));
                card_view.addSubview(&badge_label);
            }

            parts.cards_container.addSubview(&card_view);
        }

        parts.panel.orderFrontRegardless();
        parts.has_shown = true;
    }

    pub fn show_toast(&mut self, message: &str) {
        let screen = self.target_screen_rect();
        let mtm = self.mtm;
        let parts = self.ensure_panel_on_active_space();

        let toast_w = (message.len() as f64 * 8.2 + 48.0).clamp(240.0, 560.0);
        let toast_h = 48.0;
        let panel_x = screen.x + (screen.width - toast_w) * 0.5;
        let panel_y = screen.y + (screen.height - toast_h) * 0.5;

        let panel_rect = CGRect::new(
            CGPoint::new(panel_x, panel_y),
            CGSize::new(toast_w, toast_h),
        );
        parts.panel.setFrame_display(panel_rect, true);

        let local_bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(toast_w, toast_h));
        parts.blur_view.setFrame(local_bounds);
        parts.cards_container.setFrame(local_bounds);

        let existing_subviews = parts.cards_container.subviews();
        for sv in existing_subviews.iter() {
            sv.removeFromSuperview();
        }

        let ns_msg = NSString::from_str(message);
        let label = NSTextField::labelWithString(&ns_msg, mtm);
        label.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        label.setTextColor(Some(&NSColor::whiteColor()));
        label.sizeToFit();
        let label_size = label.frame().size;
        let label_frame = CGRect::new(
            CGPoint::new(
                (toast_w - label_size.width) * 0.5,
                (toast_h - label_size.height) * 0.5,
            ),
            label_size,
        );
        label.setFrame(label_frame);
        parts.cards_container.addSubview(&label);

        parts.panel.orderFrontRegardless();
        parts.has_shown = true;
    }

    pub fn hide(&mut self) {
        if let Some(ref parts) = self.parts {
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
}
