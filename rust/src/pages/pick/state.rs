use super::translation::PickTranslationTicket;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickState {
    session: u64,
    active: bool,
    selection_read: Option<(u64, u64)>,
    selection_revision: u64,
    next_translation_request: u64,
    translation_request: Option<PickTranslationTicket>,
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

    #[allow(dead_code)]
    pub(crate) fn selection_revision(&self) -> u64 {
        self.selection_revision
    }

    pub(crate) fn start(&mut self, session: u64) {
        self.session = session;
        self.active = true;
        self.selection_read = None;
        self.selection_revision = 0;
        self.next_translation_request = 0;
        self.translation_request = None;
    }

    pub(crate) fn invalidate(&mut self, session: u64) {
        self.session = session;
        self.active = false;
        self.selection_read = None;
        self.selection_revision = 0;
        self.next_translation_request = 0;
        self.translation_request = None;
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

    pub(crate) fn accept_selection(&mut self, session: u64) -> bool {
        if !self.accepts(session) {
            return false;
        }
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.translation_request = None;
        true
    }

    pub(crate) fn replace_selection(&mut self, session: u64) {
        self.session = session;
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.translation_request = None;
    }

    pub(crate) fn issue_translation_ticket(
        &mut self,
        session: u64,
    ) -> Option<PickTranslationTicket> {
        if !self.accepts(session) {
            return None;
        }
        self.next_translation_request = self.next_translation_request.wrapping_add(1);
        let ticket = PickTranslationTicket {
            session,
            selection_revision: self.selection_revision,
            request_id: self.next_translation_request,
        };
        self.translation_request = Some(ticket);
        Some(ticket)
    }

    pub(crate) fn accepts_translation(&self, ticket: PickTranslationTicket) -> bool {
        self.active && self.translation_request == Some(ticket)
    }

    pub(crate) fn cancel_translation(&mut self, ticket: PickTranslationTicket) {
        if self.translation_request == Some(ticket) {
            self.translation_request = None;
        }
    }

    pub(crate) fn clear_translation(&mut self, session: u64) {
        if self.session == session {
            self.translation_request = None;
        }
    }
}
