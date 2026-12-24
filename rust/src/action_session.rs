use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActionStamp {
    pub input: u64,
    pub catalog: u64,
}

pub(crate) struct Consent<T> {
    stamp: ActionStamp,
    action: Option<T>,
    confirmed: bool,
}

impl<T> Consent<T> {
    pub(crate) fn new(stamp: ActionStamp, action: T) -> Self {
        Self {
            stamp,
            action: Some(action),
            confirmed: false,
        }
    }

    pub(crate) fn decide(&mut self, confirmed: bool) {
        self.confirmed = confirmed;
        if !confirmed {
            self.action = None;
        }
    }

    pub(crate) fn take(&mut self, current: ActionStamp) -> Option<T> {
        let action = self.action.take()?;
        (self.confirmed && self.stamp == current).then_some(action)
    }
}

#[derive(Default)]
pub(crate) struct InputEpoch(Arc<AtomicU64>);

impl InputEpoch {
    pub(crate) fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn invalidate(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn guard(&self) -> impl Fn() -> bool + Send + 'static {
        let epoch = self.0.clone();
        let expected = self.current();
        move || epoch.load(Ordering::Acquire) == expected
    }

    pub(crate) fn automatic_translation(
        &self,
        enabled: bool,
        text: &str,
        target: &str,
    ) -> Option<TranslationPermit> {
        (enabled && crate::core::translate_text(text, target)).then(|| TranslationPermit {
            epoch: self.0.clone(),
            generation: self.current(),
            before_send: None,
        })
    }
}

#[derive(Clone)]
pub(crate) struct TranslationPermit {
    epoch: Arc<AtomicU64>,
    generation: u64,
    before_send: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl TranslationPermit {
    pub(crate) fn is_current(&self) -> bool {
        self.epoch.load(Ordering::Acquire) == self.generation
    }

    #[cfg(any(windows, test))]
    pub(crate) fn with_send_check(
        mut self,
        check: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        self.before_send = Some(Arc::new(check));
        self
    }
}

pub(crate) fn send_if_current<T>(
    permit: Option<&TranslationPermit>,
    stop: &AtomicBool,
    send: impl FnOnce() -> T,
) -> Option<T> {
    if permit.is_some_and(|permit| {
        !permit.is_current() || permit.before_send.as_ref().is_some_and(|check| !check())
    }) {
        return None;
    }
    // The final check may involve disk I/O. A cancellation during that check
    // must still prevent the send.
    if stop.load(Ordering::Acquire) || permit.is_some_and(|permit| !permit.is_current()) {
        return None;
    }
    Some(send())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT_CLICK: ActionStamp = ActionStamp {
        input: 7,
        catalog: 2,
    };
    const URL: &str = "https://example.invalid/a?x=1";

    #[test]
    fn automatic_translation_checks_the_connection_and_input_at_send_time() {
        let epoch = Arc::new(InputEpoch::default());
        let stop = AtomicBool::new(false);
        let permit = epoch
            .automatic_translation(true, "composer", "zh-CN")
            .unwrap();
        let revoked = permit.clone().with_send_check(|| false);
        assert_eq!(
            send_if_current(Some(&revoked), &stop, || "request sent"),
            None
        );

        let stale = permit.with_send_check(move || {
            epoch.invalidate();
            true
        });
        assert_eq!(
            send_if_current(Some(&stale), &stop, || "request sent"),
            None
        );
    }

    #[test]
    fn delayed_write_guard_does_not_revive_in_a_new_input() {
        let epoch = InputEpoch::default();
        let old = epoch.guard();
        assert!(old());
        epoch.invalidate();
        let new = epoch.guard();
        assert!(!old() && new());
    }

    #[test]
    fn launch_requires_current_input_catalog_and_one_confirmation() {
        let mut no_consent = Consent::new(AT_CLICK, URL);
        assert_eq!(no_consent.take(AT_CLICK), None);

        let mut declined = Consent::new(AT_CLICK, URL);
        declined.decide(false);
        declined.decide(true);
        assert_eq!(declined.take(AT_CLICK), None);

        for changed in [
            ActionStamp {
                input: 8,
                ..AT_CLICK
            },
            // A disable followed by an enable is a new catalog, even if the same ID appears.
            ActionStamp {
                catalog: 4,
                ..AT_CLICK
            },
        ] {
            let mut old = Consent::new(AT_CLICK, URL);
            old.decide(true);
            assert_eq!(old.take(changed), None);
            assert_eq!(old.take(AT_CLICK), None);
        }

        let mut confirmed = Consent::new(AT_CLICK, URL);
        confirmed.decide(true);
        assert_eq!(confirmed.take(AT_CLICK), Some(URL));
        assert_eq!(confirmed.take(AT_CLICK), None);
    }

    #[test]
    fn automatic_translation_uses_only_current_opted_in_text() {
        let epoch = InputEpoch::default();
        let stop = AtomicBool::new(false);
        let sentence = "A synthetic English sentence for the test.";
        assert!(epoch.automatic_translation(true, URL, "zh-CN").is_none());
        assert!(epoch
            .automatic_translation(false, sentence, "zh-CN")
            .is_none());

        let permit = epoch
            .automatic_translation(true, sentence, "zh-CN")
            .unwrap();
        let mut sent = Vec::new();
        assert_eq!(
            send_if_current(Some(&permit), &stop, || sent.push(sentence)),
            Some(())
        );
        assert_eq!(sent, [sentence]);

        // A later selection or an Anywhere catalog change invalidates the in-flight permit.
        epoch.invalidate();
        assert_eq!(
            send_if_current(Some(&permit), &stop, || sent.push(sentence)),
            None
        );
        let current = epoch
            .automatic_translation(true, sentence, "zh-CN")
            .unwrap();
        stop.store(true, Ordering::Release);
        assert_eq!(
            send_if_current(Some(&current), &stop, || sent.push(sentence)),
            None
        );
        assert_eq!(sent, [sentence]);
    }
}
