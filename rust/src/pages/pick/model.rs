use crate::host_input::{HostInput, ShellItemKind};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickSelectionModel {
    pub(crate) text: String,
    pub(crate) error: Option<String>,
    pub(crate) object: HostInput,
    pub(crate) item_kinds: Vec<ShellItemKind>,
    pub(crate) confirmed_empty: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickCandidate {
    pub(crate) label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickTranslationModel {
    pub(crate) session: u64,
    pub(crate) text: String,
    pub(crate) status: String,
    pub(crate) complete: bool,
}

/// Semantic Pick data exposed to a renderer. Native handles and controls stay
/// in the Win32 compatibility layer while this model remains safe to rebuild.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickRenderModel {
    pub(crate) session: u64,
    pub(crate) row_count: usize,
    pub(crate) has_translation: bool,
    pub(crate) passive: bool,
    pub(crate) selection: PickSelectionModel,
    pub(crate) candidates: Vec<PickCandidate>,
    pub(crate) translation: Option<PickTranslationModel>,
}
