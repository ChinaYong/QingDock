use super::{
    events::{PickCommand, PickPageEvent, PickTransition},
    model::PickRenderModel,
    state::PickState,
};

pub(crate) fn reduce(
    state: &mut PickState,
    model: &mut PickRenderModel,
    event: PickPageEvent,
) -> PickTransition {
    match event {
        PickPageEvent::SessionStarted { session } => {
            if !state.accepts_session_change(session) {
                return PickTransition::default();
            }
            state.start(session);
            model.session = session;
            model.row_count = 0;
            model.has_translation = false;
            model.passive = false;
            model.selection = Default::default();
            model.candidates.clear();
            model.translation = None;
            PickTransition::default()
        }
        PickPageEvent::SessionInvalidated { session } => {
            if !state.accepts_session_change(session) {
                return PickTransition::default();
            }
            state.invalidate(session);
            *model = PickRenderModel {
                session,
                ..PickRenderModel::default()
            };
            PickTransition::default()
        }
        PickPageEvent::LayoutRefresh { session } if state.accepts(session) => {
            PickTransition::command(PickCommand::Refresh { session })
        }
        PickPageEvent::VisibilityTick { session } if state.accepts(session) => {
            PickTransition::command(PickCommand::CheckVisibility { session })
        }
        PickPageEvent::StartTranslation { session } if state.accepts(session) => {
            PickTransition::command(PickCommand::StartTranslation { session })
        }
        PickPageEvent::Press {
            session,
            ticket,
            point,
        } if state.accepts(session) => PickTransition::command(PickCommand::DismissPress {
            session,
            ticket,
            point,
        }),
        _ => PickTransition::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_stamps_the_current_session_without_native_state() {
        let mut state = PickState::default();
        let mut model = PickRenderModel::default();

        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionStarted { session: 7 },
        );

        assert!(state.active());
        assert_eq!(state.session(), 7);
        assert_eq!(model.session, 7);
    }

    #[test]
    fn stale_events_do_not_request_native_work() {
        let mut state = PickState::default();
        let mut model = PickRenderModel::default();
        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionStarted { session: 7 },
        );

        let transition = reduce(
            &mut state,
            &mut model,
            PickPageEvent::LayoutRefresh { session: 6 },
        );
        assert!(transition.commands.is_empty());

        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionInvalidated { session: 8 },
        );
        let transition = reduce(
            &mut state,
            &mut model,
            PickPageEvent::StartTranslation { session: 7 },
        );
        assert!(transition.commands.is_empty());
    }

    #[test]
    fn an_old_lifecycle_event_cannot_rewind_the_page_session() {
        let mut state = PickState::default();
        let mut model = PickRenderModel::default();
        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionStarted { session: 8 },
        );
        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionInvalidated { session: 9 },
        );
        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionStarted { session: 8 },
        );

        assert_eq!(state.session(), 9);
        assert!(!state.active());
    }

    #[test]
    fn current_events_describe_only_the_compatibility_effect() {
        let mut state = PickState::default();
        let mut model = PickRenderModel::default();
        reduce(
            &mut state,
            &mut model,
            PickPageEvent::SessionStarted { session: 9 },
        );

        assert_eq!(
            reduce(
                &mut state,
                &mut model,
                PickPageEvent::Press {
                    session: 9,
                    ticket: 3,
                    point: Some((12, 14)),
                },
            )
            .commands,
            vec![PickCommand::DismissPress {
                session: 9,
                ticket: 3,
                point: Some((12, 14)),
            }]
        );
    }
}
