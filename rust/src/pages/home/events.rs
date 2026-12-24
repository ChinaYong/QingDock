use crate::host::contracts::{RequestId, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HomeRequest {
    pub(crate) request: RequestId,
    pub(crate) session: SessionId,
    pub(crate) query_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HomeResults {
    pub(crate) identity: HomeRequest,
    pub(crate) query: String,
    pub(crate) rows: Vec<String>,
    pub(crate) blank: bool,
    pub(crate) filtered_out: bool,
    pub(crate) recent_count: usize,
    pub(crate) has_pins: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeCommand {
    Rebuild { query_revision: u64 },
    RefreshPreview,
    ApplyDrop { accepted: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HomeTransition {
    pub(crate) commands: Vec<HomeCommand>,
}

impl HomeTransition {
    pub(crate) fn command(command: HomeCommand) -> Self {
        Self {
            commands: vec![command],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HomePageEvent {
    QueryChanged {
        query: String,
    },
    ResultsRebuilt(HomeResults),
    Layout,
    PreviewChanged,
    Dropped {
        accepted: bool,
    },
    HelpMoved,
    ResultInvoked {
        row: usize,
        input: u64,
        rows: u64,
    },
    RecentToggled {
        input: u64,
        rows: u64,
    },
    PreviewInvoked {
        token: isize,
    },
    VisionPasteTick,
    OfflineTextTick,
    PointerMenu {
        window: usize,
        row: usize,
        point: (i32, i32),
        input: u64,
        rows: u64,
    },
    LauncherPaste {
        sequence: u32,
    },
}
