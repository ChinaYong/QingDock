//! Current-user packaged catalog, not a second launcher for paths or text.
//! AppsFolder is the Shell's discoverable surface; AppInfo authenticates the
//! registration independently, since AppsFolder also contains desktop apps.
use crate::core::Res;
use std::{collections::HashSet, time::{Duration, Instant}};
use windows::{
    ApplicationModel::AppInfo,
    Win32::{
        Foundation::PROPERTYKEY,
        System::{
            Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER},
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED},
        },
        UI::Shell::{
            ApplicationActivationManager, IApplicationActivationManager, IEnumShellItems, IShellItem, IShellItem2,
            SHCreateItemFromRelativeName, SHGetKnownFolderItem, AO_NONE, BHID_EnumItems,
            FOLDERID_AppsFolder, KF_FLAG_DEFAULT,
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR, PWSTR},
};

// System.AppUserModel.ID (Propkey.h). Do not enable the unrelated storage
// namespace that happens to carry this SDK PROPERTYKEY in windows-rs.
const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};
// SDK APPLICATION_USER_MODEL_ID_MAX_LENGTH includes the terminating NUL.
const MAX_AUMID: usize = 130 - 1;
const MAX_LABEL: usize = 256;
const MAX_SHELL_ITEMS: usize = 4096;
const SCAN_BUDGET: Duration = Duration::from_secs(2);

/// An exact catalog identity from Windows; not constructible from a search
/// query, a persisted history key, a Shell pseudo-path or a guessed suffix.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PackagedAppId(String);

impl PackagedAppId {
    pub(crate) fn as_str(&self) -> &str { &self.0 }

    #[cfg(test)]
    pub(crate) fn icon_test_identity(value: &str) -> Self { Self(value.into()) }

    // Fixed synthetic identities only, for the hosted result-paint fixture.
    pub(crate) fn icon_smoke_identities() -> [Self; 2] {
        ["QdIcon.First_123456789abcd!App", "QdIcon.Second_123456789abcd!App"]
            .map(|name| Self(name.into()))
    }

    /// Persistence key only. A caller may resolve it against a live catalog;
    /// it is never an activation input on its own.
    pub(crate) fn history_key(&self) -> String { self.0.to_ascii_lowercase() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PackagedApp {
    pub(crate) name: String,
    pub(crate) id: PackagedAppId,
}

struct Apartment;
impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        unsafe { RoInitialize(RO_INIT_SINGLETHREADED) }?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) { unsafe { RoUninitialize(); } }
}

/// The native Shell string property returns a null-terminated COM-task allocation
/// on success. Stop at its terminator or our per-field limit; free even if
/// the text is empty, oversize, or invalid UTF-16.
fn shell_text(value: PWSTR, max_units: usize) -> Option<String> {
    if value.is_null() { return None; }
    let result = unsafe {
        (0..=max_units).find(|&n| *value.0.add(n) == 0)
            .and_then(|n| String::from_utf16(std::slice::from_raw_parts(value.0, n)).ok())
    };
    unsafe { CoTaskMemFree(Some(value.0.cast())); }
    result
}

fn id_is_bounded(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_AUMID
        && value.bytes().all(|b| b.is_ascii_graphic())
}

/// AppInfo looks up this exact app for the calling user (full trust desktop).
/// Nonempty package family and a usable real non-framework OS Package prove
/// a packaged registration, not merely a desktop app's custom AppUserModelID.
fn registered_app(value: &str) -> windows::core::Result<Option<(PackagedAppId, AppInfo)>> {
    if !id_is_bounded(value) { return Ok(None); }
    let info = AppInfo::GetFromAppUserModelId(&HSTRING::from(value))?;
    let raw = info.AppUserModelId()?;
    if raw.len() > MAX_AUMID { return Ok(None); }
    let Ok(canonical) = String::from_utf16(&raw) else { return Ok(None); };
    let family = info.PackageFamilyName()?;
    if family.is_empty() || !canonical.eq_ignore_ascii_case(value) { return Ok(None); }
    let package = info.Package()?;
    if package.IsFramework()? || package.Id()?.FamilyName()? != family
        || !package.Status()?.VerifyIsOK()?
    { return Ok(None); }
    Ok(Some((PackagedAppId(canonical), info)))
}

fn app_from_shell_item(item: IShellItem) -> Option<PackagedApp> {
    let props = item.cast::<IShellItem2>().ok()?;
    let advertised = shell_text(unsafe { props.GetString(&APP_USER_MODEL_ID) }.ok()?, MAX_AUMID)?;
    // Do not derive package identity by splitting on punctuation. An exact
    // Windows AppInfo lookup is also required for items with familiar names.
    let (id, info) = registered_app(&advertised).ok()??;
    // A .lnk can advertise an AUMID too. Always use the confirmed package's
    // localized app name, never attach a shortcut's label to this identity.
    let raw_name = info.DisplayInfo().ok()?.DisplayName().ok()?;
    if raw_name.len() > MAX_LABEL { return None; }
    let decoded = String::from_utf16(&raw_name).ok()?;
    let name = decoded.trim();
    if name.is_empty() || name.chars().any(char::is_control) { return None; }
    Some(PackagedApp { name: name.into(), id })
}

/// Resolve only the already-indexed package identity, never a display name,
/// file path or free-form Shell parsing string. Called off the UI thread.
pub(crate) fn icon_item(id: &PackagedAppId) -> Option<IShellItem2> {
    let name = id.as_str();
    // Relative AppsFolder parser: accept only a single application name,
    // with no namespace, path, URI, whitespace or traversal syntax.
    if !id_is_bounded(name) || !name.bytes().all(|b|
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'!'))
        || name.split_once('!').is_none_or(|(family, app)|
            family.is_empty() || app.is_empty() || app.contains('!'))
    {
        return None;
    }
    let _apartment = Apartment::enter().ok()?;
    let (registered, _) = registered_app(name).ok()??;
    if &registered != id { return None; }
    let folder: IShellItem = unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) }.ok()?;
    let relative: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let item: IShellItem2 = unsafe { SHCreateItemFromRelativeName(&folder, PCWSTR(relative.as_ptr()), None) }.ok()?;
    let reported = shell_text(unsafe { item.GetString(&APP_USER_MODEL_ID) }.ok()?, MAX_AUMID)?;
    reported.eq_ignore_ascii_case(name).then_some(item)
}

/// Run on an independent optional catalog worker, never on the hotkey/UI
/// thread or the existing Start-menu .lnk scan. The budget bounds traversal
/// between OS calls; an already-running COM call cannot be cancelled here.
pub(crate) fn enumerate_packaged_apps() -> Res<Vec<PackagedApp>> {
    let fail = |err: windows::core::Error| format!("Windows 应用目录不可用（0x{:08X}）。", err.code().0 as u32);
    let deadline = Instant::now() + SCAN_BUDGET;
    let _apartment = Apartment::enter().map_err(fail)?;
    let folder: IShellItem = unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) }.map_err(fail)?;
    let entries: IEnumShellItems = unsafe { folder.BindToHandler(None, &BHID_EnumItems) }.map_err(fail)?;
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..MAX_SHELL_ITEMS {
        if Instant::now() >= deadline { break; }
        let mut fetched = 0;
        let mut slot = [None];
        // Treat an empty successful batch as EOF; windows-rs converts both
        // S_OK and the enumerator's S_FALSE into Ok.
        unsafe { entries.Next(&mut slot, Some(&mut fetched)) }.map_err(fail)?;
        if fetched == 0 { break; }
        let [Some(item)] = slot else { break; };
        if let Some(app) = app_from_shell_item(item) {
            if seen.insert(app.id.history_key()) { apps.push(app); }
        }
    }
    Ok(apps)
}

/// A successful HRESULT is Windows' acceptance of a normal launch, not
/// proof that a user-visible window has finished opening. Never fall back to
/// an executable, a Shell namespace string, an argument, or another app.
pub(crate) fn activate_packaged_app(id: &PackagedAppId) -> Res<()> {
    let fail = |err: windows::core::Error| format!("未能打开 Windows 应用（0x{:08X}）。", err.code().0 as u32);
    let _apartment = Apartment::enter().map_err(fail)?;
    let registration = registered_app(id.as_str()).map_err(|err|
        format!("无法确认 Windows 应用仍可用（0x{:08X}）。", err.code().0 as u32))?;
    if registration.is_none_or(|(registered, _)| !registered.as_str().eq_ignore_ascii_case(id.as_str())) {
        return Err("此 Windows 应用已不可用。可刷新应用列表后重试。".into());
    }
    let manager: IApplicationActivationManager = unsafe {
        CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER)
    }.map_err(fail)?;
    let wide: Vec<u16> = id.as_str().encode_utf16().chain(Some(0)).collect();
    unsafe { manager.ActivateApplication(PCWSTR(wide.as_ptr()), PCWSTR::null(), AO_NONE) }
        .map(|_| ()).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_identity_retains_exact_case_and_has_a_separate_history_key() {
        let id = PackagedAppId("Contoso.Sample_abcdef1234567!Launcher".into());
        assert_eq!(id.as_str(), "Contoso.Sample_abcdef1234567!Launcher");
        assert_eq!(id.history_key(), "contoso.sample_abcdef1234567!launcher");
        assert_ne!(id, PackagedAppId("Contoso.Sample_abcdef1234567!Other".into()));
    }

    #[test]
    fn aumid_input_bounds_are_not_treated_as_proof_of_registration() {
        // Do not hit the test user's AppsFolder, start an app or use a package.
        for malformed in ["", "a\0b", "App With Spaces", "a\nNewLine", "非ASCII"] {
            assert!(!id_is_bounded(malformed));
        }
        assert!(!id_is_bounded(&"x".repeat(MAX_AUMID + 1)));
        assert!(id_is_bounded("looks!plausible")); // still needs exact AppInfo + Package
    }
}
