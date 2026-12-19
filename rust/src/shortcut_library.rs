//! Quick Commands editor projection. Never sort or mutate the host's command registry.
use super::{Res, Shortcut};
use std::collections::BTreeSet;

pub(crate) fn category(value: &str) -> Res<Option<String>> {
    if value.chars().any(char::is_control) {
        return Err("分类名不能包含换行或控制字符。".into());
    }
    let value = value.trim();
    if value.chars().count() > 32 {
        return Err("分类名最多 32 个字符。".into());
    }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    All,
    Unfiled,
    Named(String),
}

impl Scope {
    pub(crate) fn includes(&self, command: &Shortcut) -> bool {
        match self {
            Self::All => true,
            Self::Unfiled => command.category.is_none(),
            Self::Named(value) => command.category.as_ref() == Some(value),
        }
    }

    pub(crate) fn rows(&self, commands: &[Shortcut]) -> Vec<usize> {
        commands.iter().enumerate().filter_map(|(i, command)| self.includes(command).then_some(i)).collect()
    }

    pub(crate) fn new_category(&self) -> Option<String> {
        if let Self::Named(name) = self { Some(name.clone()) } else { None }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Self::All => "全部指令".into(),
            Self::Unfiled => "未分类".into(),
            Self::Named(name) => format!("分类：{name}"),
        }
    }

    pub(crate) fn choices(commands: &[Shortcut]) -> Vec<Self> {
        let mut seen = BTreeSet::new();
        let mut scopes = vec![Self::All, Self::Unfiled];
        for name in commands.iter().filter_map(|item| item.category.as_ref()) {
            if seen.insert(name) { scopes.push(Self::Named(name.clone())); }
        }
        scopes
    }
}

pub(crate) fn find_next(commands: &[Shortcut], rows: &[usize], current: usize, needle: &str) -> Option<(usize, usize)> {
    let from = rows.iter().position(|&row| row == current)?;
    (from+1..rows.len()).chain(0..=from).find_map(|visible| {
        let record = *rows.get(visible)?;
        let command = commands.get(record)?;
        (command.name.to_lowercase().contains(needle) || command.keyword.to_lowercase().contains(needle))
            .then_some((visible, record))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_category_roundtrip_scoped_identity_and_order() {
        let mut seed = super::super::Settings::default();
        let sample = seed.shortcuts[0].clone();
        for (i, (key, group)) in [("same-first", None), ("tool-a", Some("开发")), ("tool-a-old", Some("其他")), ("same-last", Some("开发"))].into_iter().enumerate() {
            let mut s = sample.clone();
            s.name = "近似名称".into();
            s.keyword = key.into();
            s.history_id = Some(format!("{i:032x}"));
            s.category = group.map(str::to_owned);
            if i == 0 { seed.shortcuts.clear(); }
            seed.shortcuts.push(s);
        }
        let group = Scope::Named("开发".into());
        assert_eq!(Scope::choices(&seed.shortcuts), [Scope::All, Scope::Unfiled, group.clone(), Scope::Named("其他".into())]);
        let rows = group.rows(&seed.shortcuts);
        assert_eq!(rows, [1, 3]);
        assert_eq!(find_next(&seed.shortcuts, &rows, 1, "same"), Some((1, 3)));
        assert_eq!(find_next(&seed.shortcuts, &rows, 3, "近似"), Some((0, 1)));
        assert_eq!(find_next(&seed.shortcuts, &rows, 1, "old"), None);
        let before = seed.shortcuts.clone();
        seed.shortcuts[3].category = category("  新分类  ").unwrap();
        let mut again = super::super::Settings::parse(&serde_json::to_string(&seed).unwrap()).unwrap();
        assert_eq!(again.shortcuts[..3], before[..3]);
        assert_eq!(again.shortcuts[3].history_id, before[3].history_id);
        assert_eq!(group.rows(&again.shortcuts), [1]);
        assert_eq!(again.shortcuts[3].category.as_deref(), Some("新分类"));
        again.shortcuts[3].category = category(" ").unwrap();
        assert!(serde_json::to_value(&again.shortcuts[3]).unwrap().get("Category").is_none());
        assert_eq!(Scope::Unfiled.rows(&again.shortcuts), [0, 3]);
        assert_eq!(Scope::All.rows(&again.shortcuts), [0, 1, 2, 3]);
        assert!(category(&"景".repeat(33)).is_err());
        assert!(category("分\n类").is_err());
        assert!(category(&"🦜".repeat(32)).is_ok());
    }
}
