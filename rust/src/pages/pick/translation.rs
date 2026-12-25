use crate::core;

/// Identity of one automatic translation request in a Pick session.
///
/// A session alone is insufficient for passive side-button captures because
/// the source application can change its selection while the panel remains
/// open. The selection revision and request id make those late replies
/// harmless at the page boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PickTranslationTicket {
    pub(crate) session: u64,
    pub(crate) selection_revision: u64,
    pub(crate) request_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TranslationSkipReason {
    Disabled,
    EmptySelection,
    MissingTargetLanguage,
    UnsupportedSelection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PickTranslationInput<'a> {
    pub(crate) ticket: PickTranslationTicket,
    pub(crate) enabled: bool,
    pub(crate) source_text: &'a str,
    pub(crate) target_language: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PickTranslationPlan {
    pub(crate) ticket: PickTranslationTicket,
    pub(crate) source_text: String,
    pub(crate) target_language: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TranslationDecision {
    Start(PickTranslationPlan),
    Skip(TranslationSkipReason),
}

/// Decide whether the current Pick selection may start automatic translation.
///
/// This planner contains only deterministic input rules. Provider admission,
/// source-window attestation and send-time authorization stay in the host
/// adapter so the page remains free of HWNDs and network state.
pub(crate) fn plan_automatic_pick_translation(
    input: PickTranslationInput<'_>,
) -> TranslationDecision {
    if !input.enabled {
        return TranslationDecision::Skip(TranslationSkipReason::Disabled);
    }
    if input.source_text.trim().is_empty() {
        return TranslationDecision::Skip(TranslationSkipReason::EmptySelection);
    }
    if input.target_language.trim().is_empty() {
        return TranslationDecision::Skip(TranslationSkipReason::MissingTargetLanguage);
    }
    if !core::translate_text(input.source_text, input.target_language) {
        return TranslationDecision::Skip(TranslationSkipReason::UnsupportedSelection);
    }
    TranslationDecision::Start(PickTranslationPlan {
        ticket: input.ticket,
        source_text: input.source_text.to_owned(),
        target_language: input.target_language.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> PickTranslationTicket {
        PickTranslationTicket {
            session: 4,
            selection_revision: 2,
            request_id: 9,
        }
    }

    #[test]
    fn planner_starts_once_for_eligible_text() {
        let decision = plan_automatic_pick_translation(PickTranslationInput {
            ticket: ticket(),
            enabled: true,
            source_text: "A synthetic English sentence.",
            target_language: "zh-CN",
        });
        assert_eq!(
            decision,
            TranslationDecision::Start(PickTranslationPlan {
                ticket: ticket(),
                source_text: "A synthetic English sentence.".into(),
                target_language: "zh-CN".into(),
            })
        );
    }

    #[test]
    fn planner_reports_each_non_eligible_input_without_side_effects() {
        let cases = [
            (false, "composer", "zh-CN", TranslationSkipReason::Disabled),
            (true, "   ", "zh-CN", TranslationSkipReason::EmptySelection),
            (
                true,
                "composer",
                "",
                TranslationSkipReason::MissingTargetLanguage,
            ),
            (
                true,
                "https://example.invalid/docs",
                "zh-CN",
                TranslationSkipReason::UnsupportedSelection,
            ),
        ];
        for (enabled, source_text, target_language, reason) in cases {
            assert_eq!(
                plan_automatic_pick_translation(PickTranslationInput {
                    ticket: ticket(),
                    enabled,
                    source_text,
                    target_language,
                }),
                TranslationDecision::Skip(reason)
            );
        }
    }

    #[test]
    fn planner_keeps_the_full_ticket_and_source_text() {
        let decision = plan_automatic_pick_translation(PickTranslationInput {
            ticket: ticket(),
            enabled: true,
            source_text: "  hello\r\nworld  ",
            target_language: "zh-CN",
        });
        let TranslationDecision::Start(plan) = decision else {
            panic!("eligible text should start");
        };
        assert_eq!(plan.ticket, ticket());
        assert_eq!(plan.source_text, "  hello\r\nworld  ");
    }
}
