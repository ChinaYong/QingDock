//! Home page state and its compatibility bridge to the existing Win32 host.

mod events;
mod model;
mod state;
mod update;
mod view;

pub(crate) use events::{HomeCommand, HomePageEvent, HomeRequest, HomeResults, HomeTransition};
pub(crate) use model::HomeRenderModel;
pub(crate) use state::HomeState;
pub(crate) use view::HomeView;

#[derive(Default)]
pub(crate) struct HomePage {
    state: HomeState,
    model: HomeRenderModel,
}

impl HomePage {
    pub(crate) fn dispatch(&mut self, event: HomePageEvent) -> HomeTransition {
        update::reduce(&mut self.state, &mut self.model, event)
    }

    pub(crate) fn begin_request(&mut self, request: HomeRequest) {
        self.state.begin_request(request);
    }

    pub(crate) fn publish_results(&mut self, results: events::HomeResults) {
        let _ = update::reduce(
            &mut self.state,
            &mut self.model,
            HomePageEvent::ResultsRebuilt(results),
        );
    }

    #[allow(dead_code)]
    pub(crate) fn state(&self) -> &HomeState {
        &self.state
    }

    #[allow(dead_code)]
    pub(crate) fn render_model(&self) -> &HomeRenderModel {
        &self.model
    }

    pub(crate) fn recents_expanded(&self) -> bool {
        self.state.recents_expanded()
    }
}
