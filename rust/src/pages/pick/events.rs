#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickPageEvent {
    SessionStarted {
        session: u64,
    },
    SessionInvalidated {
        session: u64,
    },
    LayoutRefresh {
        session: u64,
    },
    VisibilityTick {
        session: u64,
    },
    StartTranslation {
        session: u64,
    },
    Press {
        session: u64,
        ticket: usize,
        point: Option<(i32, i32)>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickCommand {
    Refresh {
        session: u64,
    },
    CheckVisibility {
        session: u64,
    },
    StartTranslation {
        session: u64,
    },
    DismissPress {
        session: u64,
        ticket: usize,
        point: Option<(i32, i32)>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickTransition {
    pub(crate) commands: Vec<PickCommand>,
}

impl PickTransition {
    pub(crate) fn command(command: PickCommand) -> Self {
        Self {
            commands: vec![command],
        }
    }
}
