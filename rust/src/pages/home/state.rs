use super::events::HomeRequest;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HomeState {
    query: String,
    results_revision: u64,
    recents_expanded: bool,
    pending_request: Option<HomeRequest>,
}

impl HomeState {
    pub(crate) fn set_query(&mut self, query: String) {
        self.query = query;
    }

    #[allow(dead_code)]
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn results_revision(&self) -> u64 {
        self.results_revision
    }

    pub(crate) fn recents_expanded(&self) -> bool {
        self.recents_expanded
    }

    pub(crate) fn toggle_recents(&mut self) {
        self.recents_expanded = !self.recents_expanded;
    }

    pub(crate) fn begin_request(&mut self, request: HomeRequest) {
        self.pending_request = Some(request);
    }

    pub(crate) fn pending_request(&self) -> Option<HomeRequest> {
        self.pending_request
    }

    pub(crate) fn finish_request(&mut self) {
        self.pending_request = None;
    }

    pub(crate) fn advance_results_revision(&mut self) -> u64 {
        self.results_revision = self.results_revision.wrapping_add(1);
        self.results_revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_state_is_independent_of_window_handles() {
        let mut state = HomeState::default();
        state.set_query("轻坞".into());
        assert_eq!(state.query(), "轻坞");
        assert_eq!(state.advance_results_revision(), 1);
    }
}
