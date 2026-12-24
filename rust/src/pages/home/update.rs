use super::{
    events::{HomeCommand, HomePageEvent, HomeTransition},
    model::{HomeRenderModel, HomeRenderRow},
    state::HomeState,
};

pub(crate) fn reduce(
    state: &mut HomeState,
    model: &mut HomeRenderModel,
    event: HomePageEvent,
) -> HomeTransition {
    match event {
        HomePageEvent::QueryChanged { query } => {
            state.set_query(query);
            HomeTransition::command(HomeCommand::Rebuild {
                query_revision: state.advance_results_revision(),
            })
        }
        HomePageEvent::ResultsRebuilt(results) => {
            if state.pending_request() != Some(results.identity)
                || results.identity.query_revision != state.results_revision()
            {
                return HomeTransition::default();
            }
            state.finish_request();
            state.set_query(results.query.clone());
            *model = HomeRenderModel {
                query: results.query,
                rows: results
                    .rows
                    .into_iter()
                    .map(|label| HomeRenderRow { label })
                    .collect(),
                blank: results.blank,
                filtered_out: results.filtered_out,
                recent_count: results.recent_count,
                has_pins: results.has_pins,
            };
            HomeTransition::default()
        }
        HomePageEvent::HelpMoved | HomePageEvent::Layout => HomeTransition::default(),
        HomePageEvent::PreviewChanged => HomeTransition::command(HomeCommand::RefreshPreview),
        HomePageEvent::Dropped { accepted } => {
            HomeTransition::command(HomeCommand::ApplyDrop { accepted })
        }
        HomePageEvent::RecentToggled { .. } => {
            state.toggle_recents();
            HomeTransition::default()
        }
        HomePageEvent::ResultInvoked { .. }
        | HomePageEvent::PreviewInvoked { .. }
        | HomePageEvent::VisionPasteTick
        | HomePageEvent::OfflineTextTick
        | HomePageEvent::PointerMenu { .. }
        | HomePageEvent::LauncherPaste { .. } => HomeTransition::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        host::contracts::{RequestId, SessionId},
        pages::home::events::{HomeRequest, HomeResults},
    };

    fn request(query_revision: u64) -> HomeRequest {
        HomeRequest {
            request: RequestId(query_revision + 1),
            session: SessionId(1),
            query_revision,
        }
    }

    #[test]
    fn query_change_emits_one_rebuild_command() {
        let mut state = HomeState::default();
        let mut model = HomeRenderModel::default();
        state.begin_request(request(0));
        let transition = reduce(
            &mut state,
            &mut model,
            HomePageEvent::QueryChanged {
                query: "轻坞".into(),
            },
        );
        assert_eq!(state.query(), "轻坞");
        assert_eq!(
            transition.commands,
            vec![HomeCommand::Rebuild { query_revision: 1 }]
        );
    }

    #[test]
    fn rebuilt_results_become_a_window_free_render_model() {
        let mut state = HomeState::default();
        let mut model = HomeRenderModel::default();
        state.begin_request(request(0));
        let transition = reduce(
            &mut state,
            &mut model,
            HomePageEvent::ResultsRebuilt(HomeResults {
                identity: request(0),
                query: "记事本".into(),
                rows: vec!["记事本".into()],
                blank: false,
                filtered_out: false,
                recent_count: 1,
                has_pins: true,
            }),
        );
        assert!(transition.commands.is_empty());
        assert_eq!(model.query, "记事本");
        assert_eq!(model.rows[0].label, "记事本");
        assert!(model.has_pins);
    }

    #[test]
    fn publishing_results_does_not_advance_the_query_revision_again() {
        let mut state = HomeState::default();
        let mut model = HomeRenderModel::default();
        let _ = reduce(
            &mut state,
            &mut model,
            HomePageEvent::QueryChanged {
                query: "轻坞".into(),
            },
        );
        state.begin_request(request(1));
        let _ = reduce(
            &mut state,
            &mut model,
            HomePageEvent::ResultsRebuilt(HomeResults {
                identity: request(1),
                query: "轻坞".into(),
                rows: Vec::new(),
                blank: true,
                filtered_out: false,
                recent_count: 0,
                has_pins: false,
            }),
        );
        assert_eq!(state.results_revision(), 1);
    }

    #[test]
    fn stale_results_are_ignored_after_a_newer_query_revision() {
        let mut state = HomeState::default();
        let mut model = HomeRenderModel::default();
        let _ = reduce(
            &mut state,
            &mut model,
            HomePageEvent::QueryChanged {
                query: "新查询".into(),
            },
        );
        state.begin_request(request(1));

        let _ = reduce(
            &mut state,
            &mut model,
            HomePageEvent::ResultsRebuilt(HomeResults {
                identity: request(0),
                query: "旧查询".into(),
                rows: vec!["旧结果".into()],
                blank: false,
                filtered_out: false,
                recent_count: 1,
                has_pins: false,
            }),
        );

        assert!(model.rows.is_empty());
        assert_eq!(state.query(), "新查询");
        assert_eq!(state.results_revision(), 1);
    }

    #[test]
    fn results_from_another_request_are_ignored_in_the_same_session() {
        let mut state = HomeState::default();
        let mut model = HomeRenderModel::default();
        let current = request(1);
        state.begin_request(current);

        let mut stale = current;
        stale.request = RequestId(current.request.0.wrapping_add(1));
        let _ = reduce(
            &mut state,
            &mut model,
            HomePageEvent::ResultsRebuilt(HomeResults {
                identity: stale,
                query: "旧请求".into(),
                rows: vec!["旧结果".into()],
                blank: false,
                filtered_out: false,
                recent_count: 1,
                has_pins: false,
            }),
        );

        assert!(model.rows.is_empty());
        assert_eq!(state.pending_request(), Some(current));
    }
}
