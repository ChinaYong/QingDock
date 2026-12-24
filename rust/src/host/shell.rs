//! Thin host shell used while the existing App is migrated incrementally.

use super::{
    context::HostContext,
    contracts::{PlatformEvent, SessionId},
};
use crate::pages::{
    home::{HomeCommand, HomePage, HomePageEvent, HomeRequest, HomeTransition},
    pick::{PickCommand, PickPage, PickPageEvent, PickTransition},
};

pub(crate) trait HomeCompatibility {
    fn rebuild_home(&mut self, query_revision: u64);
    fn refresh_home_preview(&mut self);
    fn apply_home_drop(&mut self, accepted: bool);
}

pub(crate) trait PickCompatibility {
    fn refresh_pick(&mut self, session: u64);
    fn check_pick_visibility(&mut self, session: u64);
    fn start_pick_translation(&mut self, session: u64);
    fn dismiss_pick_press(&mut self, session: u64, ticket: usize, point: Option<(i32, i32)>);
}

#[derive(Default)]
pub(crate) struct HostShell {
    context: HostContext,
    home: HomePage,
    pick: PickPage,
    last_platform_event: Option<PlatformEvent>,
}

impl HostShell {
    pub(crate) fn dispatch_home(&mut self, event: HomePageEvent) -> HomeTransition {
        self.home.dispatch(event)
    }

    #[cfg(any(test))]
    pub(crate) fn dispatch_home_with<C: HomeCompatibility>(
        &mut self,
        event: HomePageEvent,
        compatibility: &mut C,
    ) {
        let transition = self.dispatch_home(event);
        Self::execute_home_transition(transition, compatibility);
    }

    pub(crate) fn execute_home_transition<C: HomeCompatibility>(
        transition: HomeTransition,
        compatibility: &mut C,
    ) {
        for command in transition.commands {
            match command {
                HomeCommand::Rebuild { query_revision } => {
                    compatibility.rebuild_home(query_revision);
                }
                HomeCommand::RefreshPreview => {
                    compatibility.refresh_home_preview();
                }
                HomeCommand::ApplyDrop { accepted } => {
                    compatibility.apply_home_drop(accepted);
                }
            }
        }
    }

    pub(crate) fn dispatch_pick(&mut self, event: PickPageEvent) -> PickTransition {
        self.pick.dispatch(event)
    }

    pub(crate) fn execute_pick_transition<C: PickCompatibility>(
        transition: PickTransition,
        compatibility: &mut C,
    ) {
        for command in transition.commands {
            match command {
                PickCommand::Refresh { session } => compatibility.refresh_pick(session),
                PickCommand::CheckVisibility { session } => {
                    compatibility.check_pick_visibility(session)
                }
                PickCommand::StartTranslation { session } => {
                    compatibility.start_pick_translation(session)
                }
                PickCommand::DismissPress {
                    session,
                    ticket,
                    point,
                } => compatibility.dismiss_pick_press(session, ticket, point),
            }
        }
    }

    pub(crate) fn begin_home_request(&mut self, query_revision: u64) -> HomeRequest {
        let identity = HomeRequest {
            request: self.context.next_request(),
            session: self.context.session(),
            query_revision,
        };
        self.home.begin_request(identity);
        identity
    }

    pub(crate) fn session_id(&self) -> SessionId {
        self.context.session()
    }

    pub(crate) fn accepts_session(&self, session: SessionId) -> bool {
        self.session_id() == session
    }

    pub(crate) fn home_mut(&mut self) -> &mut HomePage {
        &mut self.home
    }

    #[allow(dead_code)]
    pub(crate) fn pick(&self) -> &PickPage {
        &self.pick
    }

    pub(crate) fn pick_mut(&mut self) -> &mut PickPage {
        &mut self.pick
    }

    #[allow(dead_code)]
    pub(crate) fn home(&self) -> &HomePage {
        &self.home
    }

    pub(crate) fn observe_platform(&mut self, event: PlatformEvent) {
        // Platform events are recorded at the shell boundary first. The old
        // App dispatcher remains the behavior source until each event family
        // is migrated to a page-specific handler.
        self.last_platform_event = Some(event);
        let _ = &mut self.context;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::{
        home::HomeResults,
        pick::{PickCommand, PickPageEvent},
    };

    #[derive(Default)]
    struct CompatibilitySpy {
        rebuilds: Vec<u64>,
        preview_refreshes: usize,
        drops: Vec<bool>,
    }

    impl HomeCompatibility for CompatibilitySpy {
        fn rebuild_home(&mut self, query_revision: u64) {
            self.rebuilds.push(query_revision);
        }

        fn refresh_home_preview(&mut self) {
            self.preview_refreshes += 1;
        }

        fn apply_home_drop(&mut self, accepted: bool) {
            self.drops.push(accepted);
        }
    }

    #[test]
    fn query_change_routes_compatibility_rebuild_through_shell() {
        let mut shell = HostShell::default();
        let mut compatibility = CompatibilitySpy::default();

        shell.dispatch_home_with(
            HomePageEvent::QueryChanged {
                query: "轻坞".into(),
            },
            &mut compatibility,
        );

        assert_eq!(compatibility.rebuilds, vec![1]);
        assert_eq!(compatibility.preview_refreshes, 0);
        assert!(compatibility.drops.is_empty());
        assert_eq!(shell.home().state().query(), "轻坞");
    }

    #[test]
    fn non_command_home_events_do_not_trigger_compatibility_side_effects() {
        let mut shell = HostShell::default();
        let mut compatibility = CompatibilitySpy::default();

        shell.dispatch_home_with(HomePageEvent::Layout, &mut compatibility);

        assert!(compatibility.rebuilds.is_empty());
        assert_eq!(compatibility.preview_refreshes, 0);
        assert!(compatibility.drops.is_empty());
    }

    #[test]
    fn preview_change_routes_refresh_through_shell() {
        let mut shell = HostShell::default();
        let mut compatibility = CompatibilitySpy::default();

        shell.dispatch_home_with(HomePageEvent::PreviewChanged, &mut compatibility);

        assert_eq!(compatibility.preview_refreshes, 1);
        assert!(compatibility.rebuilds.is_empty());
        assert!(compatibility.drops.is_empty());
    }

    #[test]
    fn dropped_home_event_routes_accepted_state_through_shell() {
        let mut shell = HostShell::default();
        let mut compatibility = CompatibilitySpy::default();

        shell.dispatch_home_with(
            HomePageEvent::Dropped { accepted: true },
            &mut compatibility,
        );

        assert_eq!(compatibility.drops, vec![true]);
        assert!(compatibility.rebuilds.is_empty());
        assert_eq!(compatibility.preview_refreshes, 0);
    }

    #[test]
    fn rebuilt_results_route_to_the_shell_model_without_rebuilding_again() {
        let mut shell = HostShell::default();
        let mut compatibility = CompatibilitySpy::default();
        let identity = shell.begin_home_request(0);

        shell.dispatch_home_with(
            HomePageEvent::ResultsRebuilt(HomeResults {
                identity,
                query: "记事本".into(),
                rows: vec!["记事本".into()],
                blank: false,
                filtered_out: false,
                recent_count: 0,
                has_pins: false,
            }),
            &mut compatibility,
        );

        assert!(compatibility.rebuilds.is_empty());
        assert_eq!(shell.home().render_model().query, "记事本");
        assert_eq!(shell.home().render_model().rows[0].label, "记事本");
    }

    #[test]
    fn results_from_another_session_are_rejected() {
        let mut shell = HostShell::default();
        let mut compatibility = CompatibilitySpy::default();
        let mut stale = shell.begin_home_request(0);
        stale.session.0 = stale.session.0.wrapping_add(1);

        shell.dispatch_home_with(
            HomePageEvent::ResultsRebuilt(HomeResults {
                identity: stale,
                query: "旧会话".into(),
                rows: vec!["旧结果".into()],
                blank: false,
                filtered_out: false,
                recent_count: 1,
                has_pins: false,
            }),
            &mut compatibility,
        );

        assert!(shell.home().render_model().rows.is_empty());
    }

    #[test]
    fn host_shell_accepts_only_its_worker_session() {
        let shell = HostShell::default();
        let own = shell.session_id();
        assert!(shell.accepts_session(own));
        assert!(!shell.accepts_session(SessionId(own.0.wrapping_add(1))));
    }

    #[derive(Default)]
    struct PickCompatibilitySpy {
        commands: Vec<PickCommand>,
    }

    impl PickCompatibility for PickCompatibilitySpy {
        fn refresh_pick(&mut self, session: u64) {
            self.commands.push(PickCommand::Refresh { session });
        }

        fn check_pick_visibility(&mut self, session: u64) {
            self.commands.push(PickCommand::CheckVisibility { session });
        }

        fn start_pick_translation(&mut self, session: u64) {
            self.commands
                .push(PickCommand::StartTranslation { session });
        }

        fn dismiss_pick_press(&mut self, session: u64, ticket: usize, point: Option<(i32, i32)>) {
            self.commands.push(PickCommand::DismissPress {
                session,
                ticket,
                point,
            });
        }
    }

    #[test]
    fn pick_events_route_current_session_to_compatibility() {
        let mut shell = HostShell::default();
        let mut compatibility = PickCompatibilitySpy::default();
        shell.dispatch_pick(PickPageEvent::SessionStarted { session: 12 });

        let transition = shell.dispatch_pick(PickPageEvent::LayoutRefresh { session: 12 });
        HostShell::execute_pick_transition(transition, &mut compatibility);
        let transition = shell.dispatch_pick(PickPageEvent::VisibilityTick { session: 12 });
        HostShell::execute_pick_transition(transition, &mut compatibility);

        assert_eq!(
            compatibility.commands,
            vec![
                PickCommand::Refresh { session: 12 },
                PickCommand::CheckVisibility { session: 12 },
            ]
        );
        assert!(shell.pick().state().active());
    }

    #[test]
    fn pick_events_reject_a_late_session_before_compatibility() {
        let mut shell = HostShell::default();
        let mut compatibility = PickCompatibilitySpy::default();
        shell.dispatch_pick(PickPageEvent::SessionStarted { session: 12 });
        shell.dispatch_pick(PickPageEvent::SessionInvalidated { session: 13 });

        let transition = shell.dispatch_pick(PickPageEvent::StartTranslation { session: 12 });
        HostShell::execute_pick_transition(transition, &mut compatibility);

        assert!(compatibility.commands.is_empty());
        assert_eq!(shell.pick().state().session(), 13);
    }
}
