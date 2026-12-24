use crate::core::{Preset, Turn};
use std::{borrow::Cow, collections::VecDeque};

struct IncompleteAnswer {
    notice: &'static str,
    reason: String,
}

#[derive(Default)]
pub struct Conversation {
    pub preset: Option<Preset>,
    pub draft: String,
    pub text: String,
    pub last: String,
    last_incomplete: Option<IncompleteAnswer>,
    history: Vec<Turn>,
}
impl Conversation {
    fn new(preset: Preset) -> Self {
        Self {
            preset: Some(preset),
            ..Self::default()
        }
    }
    pub fn clear_for(&mut self, p: Preset) {
        *self = Self::new(p);
    }
    pub fn request(&self, input: &str) -> Vec<Turn> {
        let mut m = vec![];
        if let Some(p) = &self.preset {
            if !p.system_prompt.is_empty() {
                m.push(Turn::new("system", &p.system_prompt));
            }
        }
        m.extend(self.history.iter().cloned());
        m.push(Turn::new("user", input));
        m
    }
    pub fn begin_answer(&mut self) {
        self.last.clear();
        self.last_incomplete = None;
    }
    pub fn mark_incomplete(&mut self, reason: String) {
        let notice = if self.last.trim().is_empty() {
            "［本次未生成正文］"
        } else {
            "［回答未完成，已保留收到的正文］"
        };
        self.last_incomplete = Some(IncompleteAnswer { notice, reason });
        self.text.push_str("\n\n");
        self.text.push_str(notice);
    }
    pub fn incomplete(&self) -> bool {
        self.last_incomplete.is_some()
    }
    pub fn incomplete_reason(&self) -> Option<&str> {
        self.last_incomplete
            .as_ref()
            .map(|answer| answer.reason.as_str())
    }
    pub fn quick_display(&self) -> Cow<'_, str> {
        match self.last_incomplete.as_ref() {
            Some(answer) if self.last.trim().is_empty() => Cow::Borrowed(answer.notice),
            Some(answer) => Cow::Owned(format!("{}\n\n{}", self.last, answer.notice)),
            None => Cow::Borrowed(&self.last),
        }
    }
    pub fn received(&mut self, question: String, answer: String) {
        self.history
            .extend([Turn::new("user", question), Turn::new("assistant", answer)]);
        while self.history.len() > 12 {
            self.history.drain(..2);
        }
    }
    #[cfg(windows)]
    pub(crate) fn begin_ordinary_turn(&mut self, input: &str) {
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str("输入：");
        self.text.push_str(input);
        self.text.push_str("\n\n回答：\n");
        self.begin_answer();
        self.draft.clear();
    }
    #[cfg(windows)]
    pub(crate) fn append_ordinary_chunk(&mut self, delta: &str) {
        self.last.push_str(delta);
        self.text.push_str(delta);
    }
    #[cfg(windows)]
    pub(crate) fn complete_ordinary_turn(&mut self, input: String, answer: String) {
        if self.last != answer {
            // The latest reply is the exact suffix during a live ordinary turn.
            if let Some(prefix) = self.text.strip_suffix(&self.last) {
                self.text.truncate(prefix.len());
                self.text.push_str(&answer);
            }
            self.last = answer;
        }
        self.received(input, self.last.clone());
    }
    pub fn same(&self, p: &Preset) -> bool {
        self.preset.as_ref().is_some_and(|a| {
            a.keyword.eq_ignore_ascii_case(&p.keyword)
                && a.provider == p.provider
                && a.system_prompt == p.system_prompt
        })
    }
}
#[derive(Default)]
pub struct Recent(VecDeque<Conversation>);
impl Recent {
    pub fn select(&mut self, current: &mut Conversation, preset: Preset) {
        if current.same(&preset) {
            current.preset = Some(preset);
            return;
        }
        let found = self
            .0
            .iter()
            .position(|x| x.same(&preset))
            .and_then(|i| self.0.remove(i));
        let mut next = found.unwrap_or_default();
        next.preset = Some(preset);
        self.park(current);
        *current = next;
    }
    pub fn new_session(&mut self, current: &mut Conversation) -> bool {
        let Some(preset) = current.preset.clone() else {
            return false;
        };
        self.park(current);
        *current = Conversation::new(preset);
        true
    }
    pub fn list(&self) -> impl Iterator<Item = &Conversation> {
        self.0.iter()
    }
    pub fn switch(&mut self, current: &mut Conversation, i: usize) -> bool {
        let Some(next) = self.0.remove(i) else {
            return false;
        };
        self.park(current);
        *current = next;
        true
    }
    fn park(&mut self, current: &mut Conversation) {
        let old = std::mem::take(current);
        if old.preset.is_some()
            && (!old.text.is_empty() || !old.draft.is_empty() || !old.history.is_empty())
        {
            self.0.push_front(old);
            self.0.truncate(7);
        }
    }
}
#[cfg(test)]
mod incomplete_answer_tests {
    use super::Conversation;

    #[test]
    fn incomplete_notice_is_visible_but_not_copied_or_sent_as_chat_history() {
        let mut conv = Conversation::default();
        conv.last = "部分正文".into();
        conv.text = "回答：\n部分正文".into();
        conv.mark_incomplete("合成中断原因".into());
        assert!(conv.incomplete());
        assert_eq!(conv.incomplete_reason(), Some("合成中断原因"));
        assert!(!conv.text.contains("合成中断原因"));
        assert!(!conv.quick_display().contains("合成中断原因"));
        assert!(conv.quick_display().contains("未完成"));
        assert!(conv.text.contains("未完成"));
        assert_eq!(conv.last, "部分正文");
        assert_eq!(conv.request("重试").len(), 1);
        conv.begin_answer();
        assert!(!conv.incomplete());
        assert!(conv.quick_display().is_empty());
        assert_eq!(conv.incomplete_reason(), None);
        conv.mark_incomplete("已取消。".into());
        assert_eq!(conv.quick_display(), "［本次未生成正文］");
        assert!(conv.last.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile(key: &str) -> Preset {
        Preset {
            history_id: None,
            name: key.into(),
            keyword: key.into(),
            provider: Some("local".into()),
            web_url: None,
            quick_reply: false,
            text_dispatch: None,
            system_prompt: "规则".into(),
        }
    }
    #[test]
    fn switching_agents_preserves_context_not_mixes_it() {
        let mut r = Recent::default();
        let mut c = Conversation::default();
        r.select(&mut c, profile("rw"));
        c.draft = "改我的文字".into();
        c.received("第一问".into(), "答复 A".into());
        r.select(&mut c, profile("ask"));
        assert_eq!(c.request("第二问").len(), 2);
        c.received("别的问".into(), "答复 B".into());
        let mut saved = profile("RW");
        saved.history_id = Some("a".repeat(32));
        r.select(&mut c, saved);
        assert_eq!(c.draft, "改我的文字");
        assert_eq!(
            c.request("再问")
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["规则", "第一问", "答复 A", "再问"]
        );
    }
    #[test]
    fn start_new_and_return_without_destroying_previous_transcript() {
        let mut r = Recent::default();
        let mut c = Conversation::default();
        c.clear_for(profile("ask"));
        c.text = "旧记录".into();
        c.last = "旧回答".into();
        assert!(r.new_session(&mut c));
        assert!(c.text.is_empty());
        assert_eq!(r.list().count(), 1);
        assert!(r.switch(&mut c, 0));
        assert_eq!(c.text, "旧记录");
        assert_eq!(c.last, "旧回答");
    }
}
