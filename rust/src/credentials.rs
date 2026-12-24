use crate::{
    core::{Provider, Res},
    native::wide,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, ERROR_NO_SUCH_LOGON_SESSION},
    Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    },
};

pub const MAX_KEY_LEN: usize = 2560;

#[derive(Clone, Copy)]
pub(crate) enum Namespace {
    Shared,
    Host,
    MachineTranslation,
}

// The Credential Manager target name comparison is case-insensitive. Encode the
// exact endpoint and delimit all components, so two case-sensitive paths and
// two different configurations cannot inadvertently share authorization.
pub fn target(scope: &Path, provider: &Provider) -> Res<String> {
    target_in(scope, provider, Namespace::Shared)
}

pub(crate) fn target_in(scope: &Path, provider: &Provider, namespace: Namespace) -> Res<String> {
    let url = provider.endpoint()?;
    target_for_endpoint_in(scope, &provider.id, &url, namespace)
}

pub(crate) fn target_for_endpoint(scope: &Path, id: &str, endpoint: &url::Url) -> Res<String> {
    target_for_endpoint_in(scope, id, endpoint, Namespace::Shared)
}

pub(crate) fn target_for_endpoint_in(
    scope: &Path,
    id: &str,
    endpoint: &url::Url,
    namespace: Namespace,
) -> Res<String> {
    use std::fmt::Write;
    let mut key = String::from(match namespace {
        Namespace::Shared => "QingDock/API/v1/",
        Namespace::Host => "QingDock/HostAPI/v1/",
        Namespace::MachineTranslation => "QingDock/MachineTranslation/v1/",
    });
    for n in scope.as_os_str().encode_wide() {
        let _ = write!(key, "{n:04x}");
    }
    let id = id.to_lowercase();
    for field in [id.as_str(), endpoint.as_str()] {
        key.push('/');
        for b in field.bytes() {
            let _ = write!(key, "{b:02x}");
        }
    }
    if key.len() > 32_767 {
        return Err("配置路径或模型地址过长，无法保存 API 密钥。".into());
    }
    Ok(key)
}

pub fn validate(key: &str) -> Res<()> {
    if key.len() > MAX_KEY_LEN {
        return Err("API 密钥过长，无法保存到 Windows 凭据管理器。".into());
    }
    validate_header(key)
}

pub fn validate_header(key: &str) -> Res<()> {
    if key.is_empty() || key.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err("API 密钥格式不正确；请确认未包含空格、换行或非 ASCII 字符。".into());
    }
    Ok(())
}

fn store_error(action: &str, e: io::Error) -> String {
    // Do not include arguments or key bytes in errors that can appear in logs.
    format!(
        "无法{action} Windows 凭据（错误 {}）。",
        e.raw_os_error().unwrap_or(0)
    )
}

fn not_found(e: &io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_NOT_FOUND as i32)
}

struct Cred(*mut CREDENTIALW);
impl Drop for Cred {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CredFree(self.0.cast::<c_void>()) };
        }
    }
}

fn get(target: &str) -> Res<Option<Cred>> {
    let mut raw = null_mut();
    let name = wide(target);
    if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } != 0 {
        return Ok(Some(Cred(raw)));
    }
    let e = io::Error::last_os_error();
    if not_found(&e) || e.raw_os_error() == Some(ERROR_NO_SUCH_LOGON_SESSION as i32) {
        // Service/network logons may have no credential set. Preserve env fallback.
        Ok(None)
    } else {
        Err(store_error("读取", e))
    }
}

pub fn exists(target: &str) -> bool {
    matches!(get(target), Ok(Some(_)))
}

pub fn read(target: &str) -> Res<Option<String>> {
    let Some(c) = get(target)? else {
        return Ok(None);
    };
    let data = unsafe { c.0.as_ref() }.ok_or("Windows 返回了空凭据。")?;
    if data.CredentialBlob.is_null() || data.CredentialBlobSize as usize > MAX_KEY_LEN {
        return Err("Windows 返回了无效的 API 凭据。".into());
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(data.CredentialBlob, data.CredentialBlobSize as usize)
    };
    let key = std::str::from_utf8(bytes).map_err(|_| "已保存的 API 密钥格式不正确。")?;
    validate(key)?;
    Ok(Some(key.to_owned()))
}

fn write(target: &str, value: Option<&str>) -> Res<()> {
    let mut name = wide(target);
    match value {
        Some(key) => {
            validate(key)?;
            let blob = key.as_bytes();
            let credential = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: name.as_mut_ptr(),
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_ptr().cast_mut(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                ..CREDENTIALW::default()
            };
            if unsafe { CredWriteW(&credential, 0) } == 0 {
                return Err(store_error("保存", io::Error::last_os_error()));
            }
        }
        None => {
            if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
                let e = io::Error::last_os_error();
                if !not_found(&e) {
                    return Err(store_error("移除", e));
                }
            }
        }
    }
    Ok(())
}

#[derive(Default, Clone)]
pub struct Changes(BTreeMap<String, Option<String>>);

impl Changes {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn lookup(&self, name: &str) -> Option<Option<&str>> {
        self.0.get(name).map(|value| value.as_deref())
    }
    pub fn set(&mut self, name: String, value: String) {
        self.0.insert(name, Some(value));
    }
    pub fn remove(&mut self, name: String) {
        self.0.insert(name, None);
    }
    pub fn discard(&mut self, name: &str) {
        self.0.remove(name);
    }
    pub fn reconcile(&mut self, old: &BTreeSet<String>, new: &BTreeSet<String>) {
        self.0.retain(|name, _| new.contains(name));
        for name in old.difference(new) {
            self.remove(name.clone());
        }
    }
    pub fn commit_with(self, save_config: impl FnOnce() -> Res<()>) -> Res<()> {
        self.commit_using(read, write, save_config)
    }
    fn commit_using(
        self,
        mut read: impl FnMut(&str) -> Res<Option<String>>,
        mut write: impl FnMut(&str, Option<&str>) -> Res<()>,
        save_config: impl FnOnce() -> Res<()>,
    ) -> Res<()> {
        // Capture all prior credentials before changing any, and restore any
        // completed mutations if the credential write or config save fails.
        let backups = self
            .0
            .keys()
            .map(|name| read(name))
            .collect::<Res<Vec<_>>>()?;
        let mut applied: Vec<(&str, Option<&str>)> = Vec::new();
        let result = (|| {
            for ((name, value), prior) in self.0.iter().zip(&backups) {
                if value != prior {
                    write(name, value.as_deref())?;
                    applied.push((name, prior.as_deref()));
                }
            }
            save_config()
        })();
        if let Err(error) = result {
            let mut restored = true;
            for (name, prior) in applied.into_iter().rev() {
                if write(name, prior).is_err() {
                    restored = false;
                }
            }
            if !restored {
                return Err(format!(
                    "{error} 部分 API 凭据无法还原；请在模型连接中重新填写。"
                ));
            }
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn host_credentials_have_a_separate_target_even_for_identical_connections() {
        let provider = Provider {
            id: "same".into(),
            model: "same-model".into(),
            url: "https://example.invalid/v1/chat/completions".into(),
            token_env: None,
        };
        let profile = Path::new("fixture-profile");
        let shared = target(profile, &provider).unwrap();
        let host = target_in(profile, &provider, Namespace::Host).unwrap();
        assert_ne!(host, shared);
        assert_eq!(target(profile, &provider).unwrap(), shared);
    }

    #[test]
    fn targets_are_bound_to_scope_and_exact_endpoint() {
        let mut provider = Provider {
            id: "Example".into(),
            url: "https://example.com/Case".into(),
            model: "one".into(),
            token_env: None,
        };
        let first = target(Path::new("A"), &provider).unwrap();
        assert_ne!(first, target(Path::new("B"), &provider).unwrap());
        provider.id = "EXAMPLE".into();
        provider.model = "two".into();
        assert_eq!(first, target(Path::new("A"), &provider).unwrap());
        provider.url = "https://example.com/case".into();
        assert_ne!(first, target(Path::new("A"), &provider).unwrap());
    }

    #[test]
    fn validate_rejects_header_injection_or_invalid_bytes() {
        assert!(validate("key-local").is_ok());
        for invalid in ["", "Bearer key", "abc\r\nX-Key:bad", "密钥", "key\0"] {
            assert!(validate(invalid).is_err());
        }
    }

    #[test]
    fn staged_changes_rollback_if_settings_cannot_save() {
        let storage = RefCell::new(BTreeMap::from([("first".to_owned(), "old".to_owned())]));
        let mut c = Changes::default();
        c.remove("first".into());
        c.set("second".into(), "new".into());
        let res = c.commit_using(
            |name| Ok(storage.borrow().get(name).cloned()),
            |name, value| {
                if let Some(value) = value {
                    storage
                        .borrow_mut()
                        .insert(name.to_owned(), value.to_owned());
                } else {
                    storage.borrow_mut().remove(name);
                }
                Ok(())
            },
            || Err("config failed".into()),
        );
        assert_eq!(res.unwrap_err(), "config failed");
        assert_eq!(storage.borrow().len(), 1);
        assert_eq!(&storage.borrow()["first"], "old");
    }

    #[test]
    fn removing_connection_drops_pending_secret_and_stages_old_removal() {
        let mut c = Changes::default();
        c.set("discard".into(), "draft".into());
        c.set("keep".into(), "draft".into());
        c.reconcile(
            &BTreeSet::from(["old".to_owned()]),
            &BTreeSet::from(["keep".to_owned()]),
        );
        assert_eq!(c.lookup("old"), Some(None));
        assert_eq!(c.lookup("discard"), None);
        assert_eq!(c.lookup("keep"), Some(Some("draft")));
    }
}
