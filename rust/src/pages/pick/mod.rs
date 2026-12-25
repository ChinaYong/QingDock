//! Window-free state and event routing for the Super Panel page.

mod events;
mod model;
mod state;
mod translation;
mod update;

pub(crate) use events::{PickCommand, PickPageEvent, PickTransition};
pub(crate) use model::{PickCandidate, PickRenderModel, PickSelectionModel, PickTranslationModel};
pub(crate) use state::PickState;
pub(crate) use translation::{
    plan_automatic_pick_translation, PickTranslationInput, PickTranslationTicket,
    TranslationDecision,
};

#[derive(Default)]
pub(crate) struct PickPage {
    state: PickState,
    model: PickRenderModel,
}

impl PickPage {
    pub(crate) fn dispatch(&mut self, event: PickPageEvent) -> PickTransition {
        update::reduce(&mut self.state, &mut self.model, event)
    }

    pub(crate) fn begin_selection_read(&mut self, session: u64, request: u64) {
        self.state.begin_selection_read(session, request);
    }

    pub(crate) fn cancel_selection_read(&mut self, session: u64) {
        self.state.cancel_selection_read(session);
    }

    pub(crate) fn finish_selection_read(&mut self, session: u64, request: u64) -> bool {
        self.state.finish_selection_read(session, request)
    }

    pub(crate) fn publish_selection(
        &mut self,
        session: u64,
        selection: PickSelectionModel,
    ) -> bool {
        if !self.state.accepts(session) {
            return false;
        }
        self.state.accept_selection(session);
        self.model.selection = selection;
        self.model.translation = None;
        self.model.has_translation = false;
        true
    }

    /// Replace a semantic snapshot for a compatibility fixture that is not
    /// running an active Pick session. Production capture uses `publish_selection`
    /// so stale session data is rejected.
    pub(crate) fn replace_selection(&mut self, session: u64, selection: PickSelectionModel) {
        self.model.session = session;
        self.state.replace_selection(session);
        self.model.selection = selection;
        self.model.translation = None;
        self.model.has_translation = false;
    }

    pub(crate) fn session(&self) -> u64 {
        self.model.session
    }

    #[allow(dead_code)]
    pub(crate) fn selection_revision(&self) -> u64 {
        self.state.selection_revision()
    }

    pub(crate) fn issue_translation_ticket(
        &mut self,
        session: u64,
    ) -> Option<PickTranslationTicket> {
        self.state.issue_translation_ticket(session)
    }

    pub(crate) fn cancel_translation(&mut self, ticket: PickTranslationTicket) {
        self.state.cancel_translation(ticket);
    }

    pub(crate) fn publish_candidates(&mut self, session: u64, labels: Vec<String>) -> bool {
        if !self.state.accepts(session) {
            return false;
        }
        self.model.candidates = labels
            .into_iter()
            .map(|label| PickCandidate { label })
            .collect();
        self.model.row_count = self.model.candidates.len();
        true
    }

    pub(crate) fn set_passive(&mut self, session: u64, passive: bool) {
        if self.state.accepts(session) {
            self.model.passive = passive;
        }
    }

    pub(crate) fn begin_translation(
        &mut self,
        ticket: PickTranslationTicket,
        status: impl Into<String>,
    ) -> bool {
        if !self.state.accepts_translation(ticket) {
            return false;
        }
        self.model.translation = Some(PickTranslationModel {
            session: ticket.session,
            selection_revision: ticket.selection_revision,
            request_id: ticket.request_id,
            status: status.into(),
            ..PickTranslationModel::default()
        });
        self.model.has_translation = false;
        true
    }

    pub(crate) fn publish_translation(
        &mut self,
        ticket: PickTranslationTicket,
        text: String,
        status: String,
        complete: bool,
    ) -> bool {
        if !self.state.accepts_translation(ticket)
            || self
                .model
                .translation
                .as_ref()
                .is_some_and(|translation| translation.ticket() == ticket && translation.complete)
        {
            return false;
        }
        self.model.translation = Some(PickTranslationModel {
            session: ticket.session,
            selection_revision: ticket.selection_revision,
            request_id: ticket.request_id,
            text,
            status,
            complete,
        });
        self.model.has_translation = self
            .model
            .translation
            .as_ref()
            .is_some_and(|translation| !translation.text.trim().is_empty());
        true
    }

    pub(crate) fn clear_translation(&mut self, session: u64) {
        if self.state.session() == session {
            self.state.clear_translation(session);
            self.model.translation = None;
            self.model.has_translation = false;
        }
    }

    #[allow(dead_code)]
    pub(crate) fn state(&self) -> &PickState {
        &self.state
    }

    #[allow(dead_code)]
    pub(crate) fn render_model(&self) -> &PickRenderModel {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_input::HostInput;

    #[test]
    fn selection_candidates_and_translation_are_published_for_the_active_session() {
        let mut page = PickPage::default();
        page.dispatch(PickPageEvent::SessionStarted { session: 4 });
        assert_eq!(page.session(), 4);

        assert!(page.publish_selection(
            4,
            PickSelectionModel {
                text: "composer".into(),
                object: HostInput::None,
                ..PickSelectionModel::default()
            },
        ));
        assert!(page.publish_candidates(4, vec!["翻译".into(), "复制".into()]));
        let ticket = page.issue_translation_ticket(4).unwrap();
        assert_eq!(ticket.selection_revision, 1);
        assert!(page.begin_translation(ticket, "正在翻译…"));
        assert!(page.publish_translation(ticket, "作曲家".into(), "翻译\r\n作曲家".into(), true));
        assert!(!page.publish_translation(ticket, "重复译文".into(), "重复".into(), true));

        let model = page.render_model();
        assert_eq!(model.selection.text, "composer");
        assert_eq!(model.candidates.len(), 2);
        assert_eq!(model.translation.as_ref().unwrap().text, "作曲家");
        assert!(model.has_translation);
    }

    #[test]
    fn stale_pick_data_cannot_replace_the_active_page_model() {
        let mut page = PickPage::default();
        page.dispatch(PickPageEvent::SessionStarted { session: 4 });
        assert!(!page.publish_candidates(3, vec!["旧动作".into()]));
        assert!(!page.publish_translation(
            PickTranslationTicket {
                session: 3,
                selection_revision: 0,
                request_id: 1,
            },
            "旧译文".into(),
            "旧".into(),
            true
        ));
        assert!(page.render_model().candidates.is_empty());
        assert!(page.render_model().translation.is_none());
    }

    #[test]
    fn a_new_selection_retires_the_old_translation_ticket_and_card() {
        let mut page = PickPage::default();
        page.dispatch(PickPageEvent::SessionStarted { session: 4 });
        assert!(page.publish_selection(
            4,
            PickSelectionModel {
                text: "first".into(),
                ..PickSelectionModel::default()
            },
        ));
        let old = page.issue_translation_ticket(4).unwrap();
        assert!(page.begin_translation(old, "正在翻译…"));
        assert!(page.publish_translation(old, "旧译文".into(), "旧".into(), true));

        assert!(page.publish_selection(
            4,
            PickSelectionModel {
                text: "second".into(),
                ..PickSelectionModel::default()
            },
        ));
        assert_eq!(page.selection_revision(), 2);
        assert!(page.render_model().translation.is_none());
        assert!(!page.publish_translation(old, "晚到译文".into(), "晚到".into(), true));
    }

    #[test]
    fn translation_requests_are_unique_within_one_selection() {
        let mut page = PickPage::default();
        page.dispatch(PickPageEvent::SessionStarted { session: 4 });
        page.publish_selection(4, PickSelectionModel::default());
        let first = page.issue_translation_ticket(4).unwrap();
        page.cancel_translation(first);
        let second = page.issue_translation_ticket(4).unwrap();
        assert_eq!(first.selection_revision, second.selection_revision);
        assert_eq!(second.request_id, first.request_id + 1);
        assert_ne!(first, second);
    }

    #[test]
    fn selection_read_ticket_is_single_use_and_session_bound() {
        let mut page = PickPage::default();
        page.dispatch(PickPageEvent::SessionStarted { session: 4 });
        page.begin_selection_read(4, 8);
        assert!(!page.finish_selection_read(4, 7));
        assert!(page.finish_selection_read(4, 8));
        assert!(!page.finish_selection_read(4, 8));
    }

    #[test]
    fn compatibility_replacement_updates_only_the_semantic_snapshot() {
        let mut page = PickPage::default();
        page.replace_selection(
            11,
            PickSelectionModel {
                text: "fixture".into(),
                ..PickSelectionModel::default()
            },
        );

        assert_eq!(page.render_model().session, 11);
        assert_eq!(page.session(), 11);
        assert_eq!(page.render_model().selection.text, "fixture");
        assert!(!page.state().active());
    }
}
