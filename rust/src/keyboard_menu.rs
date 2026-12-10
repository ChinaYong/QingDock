//! Pure decision and geometry helpers for keyboard-triggered app/action menus,
//! post-menu search focus restoration, and IME composition/candidate priority.

/// Screen- or client-space axis-aligned rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoxRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl BoxRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }
}

/// Returns true when the selected item is not fully visible inside `client`
/// and needs minimal scrolling into view before anchoring a keyboard menu.
pub fn needs_reveal(item: BoxRect, client: BoxRect) -> bool {
    if client.width() <= 0 || client.height() <= 0 {
        return false;
    }
    let vert_visible = if item.height() > client.height() {
        item.top == client.top
    } else {
        item.top >= client.top && item.bottom <= client.bottom
    };
    let horiz_visible = if item.width() > client.width() {
        item.left == client.left
    } else {
        item.left >= client.left && item.right <= client.right
    };
    !(vert_visible && horiz_visible)
}

/// Minimal `LB_SETTOPINDEX` target for a fixed-height Win32 ListBox so that
/// `selected` becomes visible without jumping back to index 0.
pub fn listbox_reveal_top(top_index: usize, selected: usize, visible_rows: usize) -> Option<usize> {
    let visible_rows = visible_rows.max(1);
    if selected < top_index {
        Some(selected)
    } else if selected >= top_index.saturating_add(visible_rows) {
        Some(selected.saturating_sub(visible_rows - 1))
    } else {
        None
    }
}

/// Computes a client-space anchor point for a keyboard-invoked popup menu.
/// The returned point is always clamped inside `client` so menus never open at
/// stale off-viewport coordinates.
pub fn keyboard_menu_anchor(item: BoxRect, client: BoxRect, inset_x: i32) -> Option<(i32, i32)> {
    if client.width() <= 0 || client.height() <= 0 {
        return None;
    }
    let max_x = client.right.saturating_sub(1);
    let visible_left = item.left.clamp(client.left, max_x);
    let visible_right = item.right.saturating_sub(1).clamp(visible_left, max_x);
    let x = item
        .left
        .saturating_add(inset_x.max(0))
        .clamp(visible_left, visible_right);
    let y = item.bottom.clamp(client.top, client.bottom);
    Some((x, y))
}

/// Snapshot of launcher state right after a popup menu closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostMenuContext {
    pub is_home_view: bool,
    pub window_visible: bool,
    pub still_foreground: bool,
    pub epoch_unchanged: bool,
    pub has_pending_session_event: bool,
    pub text_unchanged: bool,
}

/// Restoring focus to the search input box after closing a popup menu is only
/// safe when QingDock is still in the Home view, visible, foreground, and its
/// input session has not changed (never steal foreground from another app).
pub fn should_restore_search_focus(ctx: PostMenuContext) -> bool {
    ctx.is_home_view
        && ctx.window_visible
        && ctx.still_foreground
        && ctx.epoch_unchanged
        && !ctx.has_pending_session_event
        && ctx.text_unchanged
}

/// Per-edit tracked IME composition and candidate window state observed from
/// `WM_IME_STARTCOMPOSITION`, `WM_IME_ENDCOMPOSITION`, `WM_IME_NOTIFY`,
/// `WM_IME_SETCONTEXT`, and `WM_KILLFOCUS`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImeUiState {
    composing: bool,
    candidate_mask: u32,
}

impl ImeUiState {
    pub fn on_start_composition(&mut self) {
        self.composing = true;
    }

    pub fn on_end_composition(&mut self) {
        self.composing = false;
        // Defensively clear candidate bits when composition ends: some IMEs
        // open candidates during composition without sending IMN_CLOSECANDIDATE.
        // Post-commit associative candidates send a fresh IMN_OPENCANDIDATE.
        self.candidate_mask = 0;
    }

    pub fn on_open_candidate(&mut self, list_bits: u32) {
        self.candidate_mask |= if list_bits == 0 { 1 } else { list_bits };
    }

    pub fn on_close_candidate(&mut self, list_bits: u32) {
        if list_bits == 0 {
            self.candidate_mask = 0;
        } else {
            self.candidate_mask &= !list_bits;
        }
    }

    pub fn reset(&mut self) {
        self.composing = false;
        self.candidate_mask = 0;
    }

    pub fn is_active(&self) -> bool {
        self.composing || self.candidate_mask != 0
    }
}

/// Combined live IMM32 query and tracked IME UI notifications for one edit box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImeProbe {
    pub comp_str_bytes: i32,
    pub candidate_list_bytes: u32,
    pub candidate_list_count: u32,
    pub tracked: ImeUiState,
}

impl ImeProbe {
    pub fn is_active(self) -> bool {
        self.comp_str_bytes > 0
            || (self.candidate_list_bytes > 0 && self.candidate_list_count > 0)
            || self.tracked.is_active()
    }
}

/// Host shortcuts and dialog preprocessing (`IsDialogMessageW`) must yield to
/// the IME whenever an edit control has active composition OR an open candidate
/// window—even if the composition string itself is empty.
pub fn should_bypass_host_for_ime(is_input_control: bool, ime: ImeProbe) -> bool {
    is_input_control && ime.is_active()
}

/// Keyboard `(-1, -1)` `WM_CONTEXTMENU` must not fall through to the host menu
/// while IME composition or candidates are active. Mouse right-click menus
/// (`is_keyboard == false`) are unaffected.
pub fn should_ignore_keyboard_context_menu(
    is_keyboard: bool,
    focus_is_input: bool,
    ime: ImeProbe,
) -> bool {
    is_keyboard && should_bypass_host_for_ime(focus_is_input, ime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_is_skipped_when_already_visible_and_requested_when_clipped_or_offscreen() {
        let client = BoxRect::new(0, 0, 560, 280);
        assert!(!needs_reveal(BoxRect::new(0, 40, 540, 72), client));
        assert!(!needs_reveal(BoxRect::new(156, 56, 308, 112), client));
        assert!(!needs_reveal(BoxRect::new(0, 248, 540, 280), client));
        // Off-screen above or below after scrolling.
        assert!(needs_reveal(BoxRect::new(0, -64, 540, -32), client));
        assert!(needs_reveal(BoxRect::new(0, 310, 540, 342), client));
        // Partially clipped rows or tiles.
        assert!(needs_reveal(BoxRect::new(0, -8, 540, 24), client));
        assert!(needs_reveal(BoxRect::new(0, 260, 540, 292), client));
        assert!(needs_reveal(BoxRect::new(500, 40, 620, 96), client));
        // Zero-sized viewport cannot scroll meaningfully.
        assert!(!needs_reveal(BoxRect::new(0, 40, 540, 72), BoxRect::default()));
    }

    #[test]
    fn listbox_minimal_scroll_never_jumps_back_to_top() {
        // Already visible in [10..16): no scroll.
        assert_eq!(listbox_reveal_top(10, 10, 6), None);
        assert_eq!(listbox_reveal_top(10, 13, 6), None);
        assert_eq!(listbox_reveal_top(10, 15, 6), None);
        // Above viewport: scroll up minimally to bring item to top (not 0).
        assert_eq!(listbox_reveal_top(10, 5, 6), Some(5));
        // Below viewport: scroll down minimally to bring item to bottom.
        assert_eq!(listbox_reveal_top(10, 20, 6), Some(15));
        // Degenerate 0 visible rows clamps to 1.
        assert_eq!(listbox_reveal_top(4, 7, 0), Some(7));
    }

    #[test]
    fn keyboard_menu_anchor_stays_inside_visible_client_for_list_and_grouped_tiles() {
        let client = BoxRect::new(0, 0, 560, 280);
        // Standard list row.
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(0, 60, 540, 92), client, 16),
            Some((16, 92))
        );
        // Grouped tile in second column at 150% DPI (24px inset).
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(156, 112, 308, 168), client, 24),
            Some((180, 168))
        );
        // Narrow tile clamps x inside tile width.
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(20, 40, 30, 70), client, 24),
            Some((29, 70))
        );
        // Degenerate off-viewport item still clamps within client bounds.
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(-40, -50, 20, -10), client, 16),
            Some((0, 0))
        );
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(500, 320, 640, 360), client, 16),
            Some((516, 280))
        );
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(0, 0, 100, 30), BoxRect::default(), 16),
            None
        );
    }

    #[test]
    fn post_menu_focus_restore_requires_foreground_home_and_unchanged_session() {
        let valid = PostMenuContext {
            is_home_view: true,
            window_visible: true,
            still_foreground: true,
            epoch_unchanged: true,
            has_pending_session_event: false,
            text_unchanged: true,
        };
        assert!(should_restore_search_focus(valid));
        // Never steal foreground from a third-party app.
        assert!(!should_restore_search_focus(PostMenuContext {
            still_foreground: false,
            ..valid
        }));
        // Never interfere with Super Panel passive/active Pick view.
        assert!(!should_restore_search_focus(PostMenuContext {
            is_home_view: false,
            ..valid
        }));
        // Never restore onto a hidden window or stale session.
        assert!(!should_restore_search_focus(PostMenuContext {
            window_visible: false,
            ..valid
        }));
        assert!(!should_restore_search_focus(PostMenuContext {
            epoch_unchanged: false,
            ..valid
        }));
        assert!(!should_restore_search_focus(PostMenuContext {
            has_pending_session_event: true,
            ..valid
        }));
        assert!(!should_restore_search_focus(PostMenuContext {
            text_unchanged: false,
            ..valid
        }));
    }

    #[test]
    fn ime_candidate_window_with_empty_composition_blocks_host_and_keyboard_context_menu() {
        // Case 1: IMM32 reports candidate list while composition string is empty.
        let imm_candidate_only = ImeProbe {
            comp_str_bytes: 0,
            candidate_list_bytes: 64,
            candidate_list_count: 1,
            tracked: ImeUiState::default(),
        };
        assert!(should_bypass_host_for_ime(true, imm_candidate_only));
        assert!(should_ignore_keyboard_context_menu(true, true, imm_candidate_only));
        // Mouse right-click is never blocked by the keyboard (-1, -1) IME guard.
        assert!(!should_ignore_keyboard_context_menu(false, true, imm_candidate_only));
        // Non-edit controls (e.g. results ListView) do not own the edit's IME state.
        assert!(!should_bypass_host_for_ime(false, imm_candidate_only));

        // Case 2: TSF / associative candidates open via WM_IME_NOTIFY with empty compstr.
        let mut tracked = ImeUiState::default();
        tracked.on_start_composition();
        assert!(tracked.is_active());
        tracked.on_open_candidate(0x1);
        tracked.on_end_composition();
        // Defensively cleared on end composition so buggy IMEs cannot stick.
        assert!(!tracked.is_active());

        // Post-commit associative candidate window opens without composition.
        tracked.on_open_candidate(0x1);
        let notify_candidate_only = ImeProbe {
            comp_str_bytes: 0,
            candidate_list_bytes: 0,
            candidate_list_count: 0,
            tracked,
        };
        assert!(should_bypass_host_for_ime(true, notify_candidate_only));
        assert!(should_ignore_keyboard_context_menu(true, true, notify_candidate_only));

        // Closing candidate list restores normal host handling.
        tracked.on_close_candidate(0x1);
        let idle = ImeProbe { tracked, ..notify_candidate_only };
        assert!(!should_bypass_host_for_ime(true, idle));
        assert!(!should_ignore_keyboard_context_menu(true, true, idle));

        // Focus loss resets any open candidate bits.
        tracked.on_open_candidate(0x3);
        assert!(tracked.is_active());
        tracked.reset();
        assert!(!tracked.is_active());
    }
}
