//! Rendering boundary. Existing renderers remain the implementation during migration.

#[cfg(windows)]
pub(crate) mod home {
    pub(crate) use crate::ui_home::{
        clear_home_state, set_home_chrome_rects, set_home_empty_kind, set_home_search_focused,
        set_home_visuals, update_home_item_bitmap, ActionVisual, HomeEmptyKind,
    };
}
