#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickState {
    session: u64,
    active: bool,
    selection_read: Option<(u64, u64)>,
}

impl PickState {
    pub(crate) fn accepts_session_change(&self, session: u64) -> bool {
        let delta = session.wrapping_sub(self.session);
        delta == 0 || delta < (u64::MAX / 2) + 1
    }

    #[allow(dead_code)]
    pub(crate) fn session(&self) -> u64 {
        self.session
    }

    #[allow(dead_code)]
    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn start(&mut self, session: u64) {
        self.session = session;
        self.active = true;
        self.selection_read = None;
    }

    pub(crate) fn invalidate(&mut self, session: u64) {
        self.session = session;
        self.active = false;
        self.selection_read = None;
    }

    pub(crate) fn accepts(&self, session: u64) -> bool {
        self.active && self.session == session
    }

    pub(crate) fn begin_selection_read(&mut self, session: u64, request: u64) {
        if self.session == session {
            self.selection_read = Some((session, request));
        }
    }

    pub(crate) fn cancel_selection_read(&mut self, session: u64) {
        if self.session == session {
            self.selection_read = None;
        }
    }

    pub(crate) fn finish_selection_read(&mut self, session: u64, request: u64) -> bool {
        if self.selection_read == Some((session, request)) {
            self.selection_read = None;
            true
        } else {
            false
        }
    }
}
