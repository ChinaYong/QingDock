//! Pure decision and geometry helpers for keyboard-triggered app/action menus,
//! post-menu search focus restoration, IME composition/candidate priority,
//! scoped context-keyup suppression, and bounded menu smoke watchdogs.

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
    pub is_keyboard_trigger: bool,
    pub is_home_view: bool,
    pub window_visible: bool,
    pub still_foreground: bool,
    pub epoch_unchanged: bool,
    pub has_pending_session_event: bool,
    pub text_unchanged: bool,
}

/// Restoring focus to the search input box after closing a popup menu is only
/// performed for keyboard-invoked Home menus when QingDock is still visible,
/// foreground, and its input session has not changed. Mouse right-click menus
/// never steal focus or rewrite search selection.
pub fn should_restore_search_focus(ctx: PostMenuContext) -> bool {
    ctx.is_keyboard_trigger
        && ctx.is_home_view
        && ctx.window_visible
        && ctx.still_foreground
        && ctx.epoch_unchanged
        && !ctx.has_pending_session_event
        && ctx.text_unchanged
}

/// Avoid redundant `EM_SETSEL` writes when the edit caret/selection already matches.
pub fn needs_selection_restore(current: (u32, u32), saved: (u32, u32)) -> bool {
    current != saved
}

/// Binds duplicate-keyup suppression for `VK_APPS` / `Shift+F10` to the exact
/// original key, input epoch, and view so unrelated keys, foreground changes,
/// or view switches can never leave stale suppression behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuppressedContextKeyup {
    pub key: u16,
    pub epoch: u64,
    pub view_tag: u8,
}

impl SuppressedContextKeyup {
    const VK_SHIFT: u16 = 0x10;
    const VK_F10: u16 = 0x79;

    pub fn consume_if_matching(
        slot: &mut Option<Self>,
        key: u16,
        epoch: u64,
        view_tag: u8,
        still_foreground: bool,
    ) -> bool {
        let Some(saved) = *slot else {
            return false;
        };
        let same_session = still_foreground && saved.epoch == epoch && saved.view_tag == view_tag;
        // Releasing Shift just before F10 in the same session keeps F10 armed.
        if same_session && saved.key == Self::VK_F10 && key == Self::VK_SHIFT {
            return false;
        }
        *slot = None;
        same_session && saved.key == key
    }
}

/// Returns true only for keydown/syskeydown messages that host shortcuts or
/// `IsDialogMessageW` could intercept on an input control, avoiding IMM queries
/// on plain character typing.
pub fn key_needs_ime_check(is_syskeydown: bool, key: u16, ctrl_down: bool) -> bool {
    if is_syskeydown {
        return key == 0x79; // VK_F10
    }
    match key {
        // VK_TAB, VK_RETURN, VK_ESCAPE, VK_PRIOR, VK_NEXT,
        // VK_LEFT..=VK_DOWN, VK_INSERT, VK_APPS, VK_F2, VK_F10
        0x09 | 0x0D | 0x1B | 0x21 | 0x22 | 0x25..=0x28 | 0x2D | 0x5D | 0x71 | 0x79 => true,
        // Ctrl+A, Ctrl+I, Ctrl+V
        0x41 | 0x49 | 0x56 => ctrl_down,
        _ => false,
    }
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

/// Decision for one timer tick of the bounded native-menu smoke watchdog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuWatchdogStep {
    Wait,
    Act,
    Timeout,
}

/// Deadline expiration always wins—even when the popup menu is visible and a
/// previous dismissal attempt failed (`acted == false`)—so the modal menu loop
/// can never retry past the monotonic deadline.
pub fn menu_watchdog_step(
    expired: bool,
    menu_visible: bool,
    acted: bool,
    fail_on_menu: bool,
) -> MenuWatchdogStep {
    if expired || (menu_visible && fail_on_menu) {
        MenuWatchdogStep::Timeout
    } else if menu_visible && !acted {
        MenuWatchdogStep::Act
    } else {
        MenuWatchdogStep::Wait
    }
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
        assert!(needs_reveal(BoxRect::new(0, -64, 540, -32), client));
        assert!(needs_reveal(BoxRect::new(0, 310, 540, 342), client));
        assert!(needs_reveal(BoxRect::new(0, -8, 540, 24), client));
        assert!(needs_reveal(BoxRect::new(0, 260, 540, 292), client));
        assert!(needs_reveal(BoxRect::new(500, 40, 620, 96), client));
        assert!(!needs_reveal(BoxRect::new(0, 40, 540, 72), BoxRect::default()));
    }

    #[test]
    fn listbox_minimal_scroll_never_jumps_back_to_top() {
        assert_eq!(listbox_reveal_top(10, 10, 6), None);
        assert_eq!(listbox_reveal_top(10, 13, 6), None);
        assert_eq!(listbox_reveal_top(10, 15, 6), None);
        assert_eq!(listbox_reveal_top(10, 5, 6), Some(5));
        assert_eq!(listbox_reveal_top(10, 20, 6), Some(15));
        assert_eq!(listbox_reveal_top(4, 7, 0), Some(7));
    }

    #[test]
    fn keyboard_menu_anchor_stays_inside_visible_client_for_list_and_grouped_tiles() {
        let client = BoxRect::new(0, 0, 560, 280);
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(0, 60, 540, 92), client, 16),
            Some((16, 92))
        );
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(156, 112, 308, 168), client, 24),
            Some((180, 168))
        );
        assert_eq!(
            keyboard_menu_anchor(BoxRect::new(20, 40, 30, 70), client, 24),
            Some((29, 70))
        );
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
    fn post_menu_focus_restore_is_keyboard_only_and_skips_unchanged_selection() {
        let valid = PostMenuContext {
            is_keyboard_trigger: true,
            is_home_view: true,
            window_visible: true,
            still_foreground: true,
            epoch_unchanged: true,
            has_pending_session_event: false,
            text_unchanged: true,
        };
        assert!(should_restore_search_focus(valid));
        // Mouse right-click menus must never move focus or touch search selection.
        assert!(!should_restore_search_focus(PostMenuContext {
            is_keyboard_trigger: false,
            ..valid
        }));
        assert!(!should_restore_search_focus(PostMenuContext {
            still_foreground: false,
            ..valid
        }));
        assert!(!should_restore_search_focus(PostMenuContext {
            is_home_view: false,
            ..valid
        }));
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
        assert!(!needs_selection_restore((4, 8), (4, 8)));
        assert!(needs_selection_restore((0, 0), (4, 8)));
    }

    #[test]
    fn suppressed_context_keyup_binds_to_key_and_session_without_residue() {
        let mut slot = Some(SuppressedContextKeyup { key: 0x5D, epoch: 7, view_tag: 0 });
        assert!(SuppressedContextKeyup::consume_if_matching(&mut slot, 0x5D, 7, 0, true));
        assert_eq!(slot, None);

        // Unrelated key clears slot without suppressing.
        slot = Some(SuppressedContextKeyup { key: 0x5D, epoch: 7, view_tag: 0 });
        assert!(!SuppressedContextKeyup::consume_if_matching(&mut slot, 0x41, 7, 0, true));
        assert_eq!(slot, None);

        // Foreground loss or session/view change invalidates and clears slot.
        for (epoch, view, fg) in [(8, 0, true), (7, 1, true), (7, 0, false)] {
            slot = Some(SuppressedContextKeyup { key: 0x5D, epoch: 7, view_tag: 0 });
            assert!(!SuppressedContextKeyup::consume_if_matching(&mut slot, 0x5D, epoch, view, fg));
            assert_eq!(slot, None);
        }

        // Shift release before F10 release in the same session keeps F10 armed once.
        slot = Some(SuppressedContextKeyup { key: 0x79, epoch: 7, view_tag: 0 });
        assert!(!SuppressedContextKeyup::consume_if_matching(&mut slot, 0x10, 7, 0, true));
        assert!(slot.is_some());
        assert!(SuppressedContextKeyup::consume_if_matching(&mut slot, 0x79, 7, 0, true));
        assert_eq!(slot, None);
    }

    #[test]
    fn ime_candidate_window_and_key_filter_preserve_priority_without_plain_key_queries() {
        // Plain typing does not trigger IMM queries.
        assert!(!key_needs_ime_check(false, b'B' as u16, false));
        assert!(!key_needs_ime_check(false, b'A' as u16, false));
        assert!(!key_needs_ime_check(false, b'V' as u16, false));
        assert!(!key_needs_ime_check(false, b'I' as u16, false));
        // Host/dialog/menu keys do check IME.
        assert!(key_needs_ime_check(false, 0x1B, false)); // Esc
        assert!(key_needs_ime_check(false, 0x5D, false)); // VK_APPS
        assert!(key_needs_ime_check(true, 0x79, false)); // Shift+F10 syskeydown
        assert!(key_needs_ime_check(false, 0x0D, false)); // Enter
        assert!(key_needs_ime_check(false, b'A' as u16, true)); // Ctrl+A
        assert!(key_needs_ime_check(false, b'V' as u16, true)); // Ctrl+V
        assert!(key_needs_ime_check(false, b'I' as u16, true)); // Ctrl+I

        // Empty composition + IMM32 candidate count > 0 is active.
        let imm_candidate_only = ImeProbe {
            comp_str_bytes: 0,
            candidate_list_bytes: 64,
            candidate_list_count: 1,
            tracked: ImeUiState::default(),
        };
        assert!(imm_candidate_only.is_active());

        // TSF / associative candidates open via WM_IME_NOTIFY with empty compstr.
        let mut tracked = ImeUiState::default();
        tracked.on_start_composition();
        assert!(tracked.is_active());
        tracked.on_open_candidate(0x1);
        tracked.on_end_composition();
        assert!(!tracked.is_active());

        tracked.on_open_candidate(0x1);
        assert!(ImeProbe { tracked, ..ImeProbe::default() }.is_active());
        tracked.on_close_candidate(0x1);
        assert!(!ImeProbe { tracked, ..ImeProbe::default() }.is_active());

        tracked.on_open_candidate(0x3);
        tracked.reset();
        assert!(!tracked.is_active());
    }

    #[test]
    fn menu_watchdog_deadline_overrides_failed_dismissal_retries() {
        // Before deadline: act when menu visible and not yet acted.
        assert_eq!(menu_watchdog_step(false, false, false, false), MenuWatchdogStep::Wait);
        assert_eq!(menu_watchdog_step(false, true, false, false), MenuWatchdogStep::Act);
        assert_eq!(menu_watchdog_step(false, true, true, false), MenuWatchdogStep::Wait);
        // Deadline ALWAYS wins, even when menu is visible and acted stayed false.
        assert_eq!(menu_watchdog_step(true, true, false, false), MenuWatchdogStep::Timeout);
        assert_eq!(menu_watchdog_step(true, true, true, false), MenuWatchdogStep::Timeout);
        assert_eq!(menu_watchdog_step(true, false, false, false), MenuWatchdogStep::Timeout);
        // Negative-test mode fails immediately if an unexpected menu appears.
        assert_eq!(menu_watchdog_step(false, true, false, true), MenuWatchdogStep::Timeout);
    }
}
