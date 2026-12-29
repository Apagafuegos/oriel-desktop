//! Windows 11 calls Oriel over COM for a passkey, and starts it for that if needed. It only knows
//! Oriel after the installer has registered the package in `packaging/windows/package`.
//!
//! Any program of the user could call the same object, so a request counts only with the signature
//! of Windows.

use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{
    APPMODEL_ERROR_NO_PACKAGE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER,
    ERROR_BUSY, HWND, NTE_BAD_SIGNATURE, NTE_EXISTS, NTE_NOT_FOUND, NTE_NOT_SUPPORTED,
    NTE_USER_CANCELLED, S_OK,
};
use windows::Win32::Security::Cryptography::{
    BCRYPT_PSS_PADDING_INFO, BCRYPT_SHA256_ALGORITHM, MS_KEY_STORAGE_PROVIDER, NCRYPT_FLAGS,
    NCRYPT_HANDLE, NCRYPT_KEY_HANDLE, NCRYPT_PAD_PSS_FLAG, NCRYPT_PROV_HANDLE, NCryptFreeObject,
    NCryptImportKey, NCryptOpenStorageProvider, NCryptVerifySignature,
};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoInitializeEx, CoRegisterClassObject,
    IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
};
use windows::core::{
    BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Ref, Result as WinResult, implement,
    w,
};

use super::api::{
    AddOptions, Api, Assertion, Attestation, AuthenticatorOptions, CancelRequest, Credential,
    CredentialDetails, Extensions, GetAssertionRequest, GetAssertionResponse, IPluginAuthenticator,
    IPluginAuthenticator_Impl, MakeCredentialRequest, OperationRequest, OperationResponse, User,
    VerificationRequest, api,
};
use super::info::authenticator_info;
use super::{
    NewPasskey, PasskeyDesk, PasskeyProvider, PasskeySignIn, ProviderError, ProviderState, Refusal,
    ShownPasskey, Signed, UserCheck,
};

/// Also in `packaging/windows/package/AppxManifest.xml`.
static CLASS: GUID = GUID::from_u128(0x5b0d7a86_5a3e_4c0f_9f37_2f1c7d0e84b1);
const LOGO: &str = include_str!("../../../../packaging/icon.svg");
/// Windows takes no app without one, although Oriel never asks it for a passkey itself.
const OWN_SITE: PCWSTR = w!("apagafuegos.github.io");
const PUBLIC_KEY: PCWSTR = w!("public-key");

pub struct WindowsPasskeys(&'static Api);

impl WindowsPasskeys {
    /// `None` on older versions of Windows, and without the package.
    pub fn new() -> Option<Self> {
        has_package().then(api).flatten().map(Self)
    }
}

fn has_package() -> bool {
    let mut length = 0;
    // SAFETY: Without a buffer, it only says how long the name is.
    unsafe { GetCurrentPackageFullName(&raw mut length, None) != APPMODEL_ERROR_NO_PACKAGE }
}

fn check(result: HRESULT) -> Result<(), ProviderError> {
    result.ok().map_err(|it| ProviderError(it.code().0))
}

fn length(bytes: &[u8]) -> u32 {
    u32::try_from(bytes.len()).unwrap_or_default()
}

/// # Safety
/// `data` has `len` bytes, or is null.
unsafe fn bytes(data: *const u8, len: u32) -> Vec<u8> {
    if data.is_null() {
        return Vec::new();
    }
    // SAFETY: Promised by the caller.
    unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec()
}

/// # Safety
/// `text` ends with a zero, or is null.
unsafe fn text(text: PCWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: Promised by the caller.
    let text = String::from_utf16_lossy(unsafe { text.as_wide() });
    (!text.trim().is_empty()).then_some(text)
}

/// # Safety
/// `list` has `len` pointers to credentials, or is null.
unsafe fn ids(list: *const *const Credential, len: u32) -> Vec<Vec<u8>> {
    if list.is_null() {
        return Vec::new();
    }
    // SAFETY: Promised by the caller.
    unsafe {
        let list = std::slice::from_raw_parts(list, len as usize);
        let list = list.iter().filter_map(|it| it.as_ref());
        list.map(|it| bytes(it.id, it.id_len)).collect()
    }
}

/// A key that Windows made for Oriel. Empty if there is none.
fn key(
    api: &Api,
    get: unsafe extern "system" fn(*const GUID, *mut u32, *mut *mut u8) -> HRESULT,
) -> Vec<u8> {
    let (mut len, mut data) = (0, ptr::null_mut());
    // SAFETY: Both get a value, and the data is freed after it was copied.
    unsafe {
        let result = get(&raw const CLASS, &raw mut len, &raw mut data);
        let key = result.is_ok().then(|| bytes(data, len));
        if !data.is_null() {
            (api.free_key)(data);
        }
        key.unwrap_or_default()
    }
}

/// Whether `signature` is one over the SHA-256 of `data`.
fn is_signed(key: &[u8], data: &[u8], signature: &[u8]) -> bool {
    const RSA_PUBLIC: [u8; 4] = *b"RSA1";
    if key.len() < 8 || signature.is_empty() {
        return false;
    }
    let is_rsa = key.starts_with(&RSA_PUBLIC);
    let hash = Sha256::digest(data);
    let padding = BCRYPT_PSS_PADDING_INFO {
        pszAlgId: BCRYPT_SHA256_ALGORITHM,
        cbSalt: 32,
    };
    let (padding, flags) = if is_rsa {
        (Some((&raw const padding).cast()), NCRYPT_PAD_PSS_FLAG)
    } else {
        (None, NCRYPT_FLAGS(0))
    };
    let mut provider = NCRYPT_PROV_HANDLE::default();
    let mut imported = NCRYPT_KEY_HANDLE::default();
    // SAFETY: The handles are freed, and everything else outlives the calls.
    unsafe {
        if NCryptOpenStorageProvider(&raw mut provider, MS_KEY_STORAGE_PROVIDER, 0).is_err() {
            return false;
        }
        let is_imported = NCryptImportKey(
            provider,
            None,
            w!("PUBLICBLOB"),
            None,
            &raw mut imported,
            key,
            NCRYPT_FLAGS(0),
        )
        .is_ok();
        let is_right = is_imported
            && NCryptVerifySignature(imported, padding, &hash, signature, flags).is_ok();
        if is_imported {
            let _ = NCryptFreeObject(NCRYPT_HANDLE(imported.0));
        }
        let _ = NCryptFreeObject(NCRYPT_HANDLE(provider.0));
        is_right
    }
}

impl PasskeyProvider for WindowsPasskeys {
    fn state(&self) -> ProviderState {
        let mut state = 0;
        // SAFETY: `state` gets a value.
        let result = unsafe { (self.0.state)(&raw const CLASS, &raw mut state) };
        match (result, state) {
            (S_OK, 1) => ProviderState::On,
            (S_OK, _) => ProviderState::Off,
            // Windows Server has the function, but nothing behind it.
            (E_NOTIMPL, _) => ProviderState::Unsupported,
            _ => ProviderState::Unknown,
        }
    }

    fn serve(&self, desk: Arc<dyn PasskeyDesk>) -> Result<(), ProviderError> {
        let api = self.0;
        let (sender, receiver) = std::sync::mpsc::channel();
        let serve = move || {
            let factory: IClassFactory = Factory { api, desk }.into();
            // SAFETY: The factory stays, because this thread never ends. Calls come on others.
            let result = unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED)
                    .ok()
                    .and_then(|()| {
                        CoRegisterClassObject(
                            &raw const CLASS,
                            &factory,
                            CLSCTX_LOCAL_SERVER,
                            REGCLS_MULTIPLEUSE,
                        )
                    })
            };
            let is_serving = result.is_ok();
            let _ = sender.send(is_serving);
            if is_serving {
                loop {
                    std::thread::park();
                }
            }
        };
        let thread = std::thread::Builder::new().name("oriel-passkeys".to_owned());
        thread.spawn(serve).map_err(|_| ProviderError(0))?;
        match receiver.recv() {
            Ok(true) => Ok(()),
            _ => Err(ProviderError(0)),
        }
    }

    fn add(&self, model: &[u8; 16]) -> Result<(), ProviderError> {
        let logo = HSTRING::from(STANDARD.encode(LOGO));
        let info = authenticator_info(model);
        let options = AddOptions {
            name: w!("Oriel"),
            class: &raw const CLASS,
            own_site: OWN_SITE,
            light_logo: PCWSTR(logo.as_ptr()),
            dark_logo: PCWSTR(logo.as_ptr()),
            info_len: length(&info),
            info: info.as_ptr(),
            sites_len: 0,
            sites: ptr::null(),
        };
        let mut added = ptr::null_mut();
        // SAFETY: The options outlive the call, and the answer is freed.
        unsafe {
            let result = (self.0.add)(&raw const options, &raw mut added);
            if !added.is_null() {
                (self.0.free_added)(added);
            }
            check(result)
        }
    }

    fn remove(&self) -> Result<(), ProviderError> {
        // SAFETY: Only reads the class.
        unsafe {
            // There may be none.
            let _ = (self.0.remove_credentials)(&raw const CLASS);
            check((self.0.remove)(&raw const CLASS))
        }
    }

    fn show(&self, passkeys: &[ShownPasskey]) -> Result<(), ProviderError> {
        // SAFETY: Only reads the class. There may be none to remove.
        let _ = unsafe { (self.0.remove_credentials)(&raw const CLASS) };
        if passkeys.is_empty() {
            return Ok(());
        }
        let texts: Vec<[HSTRING; 4]> = passkeys
            .iter()
            .map(|it| {
                [
                    &it.site,
                    &it.site_name,
                    &it.user_name,
                    &it.user_display_name,
                ]
                .map(HSTRING::from)
            })
            .collect();
        let details: Vec<_> = passkeys
            .iter()
            .zip(&texts)
            .map(|(it, texts)| {
                let [site, site_name, user_name, user_display_name] =
                    texts.each_ref().map(|it| PCWSTR(it.as_ptr()));
                CredentialDetails {
                    id_len: length(&it.id),
                    id: it.id.as_ptr(),
                    site,
                    site_name,
                    user_id_len: length(&it.user_id),
                    user_id: it.user_id.as_ptr(),
                    user_name,
                    user_display_name,
                }
            })
            .collect();
        let count = u32::try_from(details.len()).map_err(|_| ProviderError(0))?;
        // SAFETY: `details` has `count` parts, and what they point to outlives the call.
        check(unsafe { (self.0.add_credentials)(&raw const CLASS, count, details.as_ptr()) })
    }

    fn open_settings(&self) {
        let page = w!("ms-settings:passkeys-advancedoptions");
        // SAFETY: All the text is constant.
        unsafe { ShellExecuteW(None, w!("open"), page, None, None, SW_SHOWNORMAL) };
    }
}

#[implement(IClassFactory)]
struct Factory {
    api: &'static Api,
    desk: Arc<dyn PasskeyDesk>,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> WinResult<()> {
        if object.is_null() || interface.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: Not null, and the caller gives room for a pointer.
        unsafe { *object = ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let ours: IPluginAuthenticator = Authenticator {
            api: self.api,
            desk: self.desk.clone(),
        }
        .into();
        // SAFETY: Both are not null.
        unsafe { ours.query(interface, object) }.ok()
    }

    fn LockServer(&self, _: BOOL) -> WinResult<()> {
        Ok(())
    }
}

#[implement(IPluginAuthenticator)]
struct Authenticator {
    api: &'static Api,
    desk: Arc<dyn PasskeyDesk>,
}

/// A request that comes from Windows.
struct Genuine {
    transaction: GUID,
    window: isize,
    request: Vec<u8>,
}

const fn code(refusal: Refusal) -> HRESULT {
    match refusal {
        Refusal::Cancelled => NTE_USER_CANCELLED,
        Refusal::Exists => NTE_EXISTS,
        Refusal::NotFound => NTE_NOT_FOUND,
        Refusal::Unsupported => NTE_NOT_SUPPORTED,
        Refusal::Busy => HRESULT::from_win32(ERROR_BUSY.0),
        Refusal::Failed => E_FAIL,
    }
}

impl Authenticator {
    /// # Safety
    /// `request` is null or one from COM.
    unsafe fn genuine(&self, request: *const OperationRequest) -> Result<Genuine, HRESULT> {
        // SAFETY: Promised by the caller, and COM checks the lengths.
        let (it, signature, request) = unsafe {
            let it = request.as_ref().ok_or(E_INVALIDARG)?;
            let signature = bytes(it.signature, it.signature_len);
            (it, signature, bytes(it.request, it.request_len))
        };
        if it.kind != 1 {
            return Err(NTE_NOT_SUPPORTED);
        }
        if !is_signed(&key(self.api, self.api.request_key), &request, &signature) {
            return Err(NTE_BAD_SIGNATURE);
        }
        Ok(Genuine {
            transaction: it.transaction,
            window: it.window.0 as isize,
            request,
        })
    }

    fn check(&self, it: &Genuine) -> Arc<dyn UserCheck> {
        Arc::new(WindowsHello {
            api: self.api,
            transaction: it.transaction,
            window: it.window,
            request: it.request.clone(),
        })
    }

    fn create(&self, it: &Genuine) -> Result<(u32, *mut u8), HRESULT> {
        let mut decoded = ptr::null_mut();
        // SAFETY: The request has its length, and the answer is freed after it was copied.
        let wanted = unsafe {
            let len = length(&it.request);
            (self.api.decode_create)(len, it.request.as_ptr(), &raw mut decoded).ok_or_code()?;
            let wanted = decoded.as_ref().and_then(|it| new_passkey(it));
            (self.api.free_create)(decoded);
            wanted.ok_or(E_INVALIDARG)?
        };
        let data = self
            .desk
            .create(it.transaction.to_u128(), wanted, self.check(it))
            .map_err(code)?;
        let attestation = Attestation {
            version: 8,
            format: w!("none"),
            authenticator_data_len: length(&data),
            authenticator_data: data.as_ptr(),
            attestation_len: 0,
            attestation: ptr::null(),
            decode_type: 0,
            decode: ptr::null(),
            object_len: 0,
            object: ptr::null(),
            credential_id_len: 0,
            credential_id: ptr::null(),
            extensions: Extensions::default(),
            used_transport: 0,
            is_enterprise: 0,
            has_large_blob: 0,
            is_resident: 0,
            has_prf: 0,
            unsigned_len: 0,
            unsigned: ptr::null(),
            hmac_secret: ptr::null(),
            is_for_payment: 0,
            transports: 0,
            client_data_len: 0,
            client_data: ptr::null(),
            json_len: 0,
            json: ptr::null(),
        };
        let (mut len, mut encoded) = (0, ptr::null_mut());
        // SAFETY: What it points to outlives the call.
        let result = unsafe {
            (self.api.encode_created)(&raw const attestation, &raw mut len, &raw mut encoded)
        };
        result.ok_or_code()?;
        Ok((len, encoded))
    }

    fn sign_in(&self, it: &Genuine) -> Result<(u32, *mut u8), HRESULT> {
        let mut decoded = ptr::null_mut();
        // SAFETY: As in `create`.
        let wanted = unsafe {
            let len = length(&it.request);
            (self.api.decode_get)(len, it.request.as_ptr(), &raw mut decoded).ok_or_code()?;
            let wanted = decoded.as_ref().map(|it| sign_in(it));
            (self.api.free_get)(decoded);
            wanted.ok_or(E_INVALIDARG)?.map_err(code)?
        };
        let signed = self
            .desk
            .sign_in(it.transaction.to_u128(), wanted, self.check(it))
            .map_err(code)?;
        self.encode_signed(&signed)
    }

    fn encode_signed(&self, signed: &Signed) -> Result<(u32, *mut u8), HRESULT> {
        let user = User {
            version: 1,
            id_len: length(&signed.user_id),
            id: signed.user_id.as_ptr(),
            name: PCWSTR::null(),
            icon: PCWSTR::null(),
            display_name: PCWSTR::null(),
        };
        let has_user = !signed.user_id.is_empty();
        let answer = GetAssertionResponse {
            assertion: Assertion {
                version: 6,
                authenticator_data_len: length(&signed.authenticator_data),
                authenticator_data: signed.authenticator_data.as_ptr(),
                signature_len: length(&signed.signature),
                signature: signed.signature.as_ptr(),
                credential: Credential {
                    version: 1,
                    id_len: length(&signed.passkey_id),
                    id: signed.passkey_id.as_ptr(),
                    kind: PUBLIC_KEY,
                },
                user_id_len: user.id_len,
                user_id: if has_user { user.id } else { ptr::null() },
                extensions: Extensions::default(),
                large_blob_len: 0,
                large_blob: ptr::null(),
                large_blob_status: 0,
                hmac_secret: ptr::null(),
                used_transport: 0,
                unsigned_len: 0,
                unsigned: ptr::null(),
                client_data_len: 0,
                client_data: ptr::null(),
                json_len: 0,
                json: ptr::null(),
            },
            user: if has_user {
                &raw const user
            } else {
                ptr::null()
            },
            credentials: 1,
            user_selected: 0,
            large_blob_key_len: 0,
            large_blob_key: ptr::null(),
            unsigned_len: 0,
            unsigned: ptr::null(),
        };
        let (mut len, mut encoded) = (0, ptr::null_mut());
        // SAFETY: What it points to outlives the call.
        let result =
            unsafe { (self.api.encode_signed)(&raw const answer, &raw mut len, &raw mut encoded) };
        result.ok_or_code()?;
        Ok((len, encoded))
    }
}

trait OrCode {
    fn ok_or_code(self) -> Result<(), HRESULT>;
}
impl OrCode for HRESULT {
    fn ok_or_code(self) -> Result<(), HRESULT> {
        if self.is_ok() { Ok(()) } else { Err(self) }
    }
}

/// # Safety
/// `options` is null or points to options.
unsafe fn needs_verification(options: *const AuthenticatorOptions) -> bool {
    // SAFETY: Promised by the caller.
    unsafe { options.as_ref() }.is_some_and(|it| it.verification == 1)
}

/// # Safety
/// Windows made the request.
unsafe fn new_passkey(it: &MakeCredentialRequest) -> Option<NewPasskey> {
    // SAFETY: Promised by the caller.
    unsafe {
        let user = it.user.as_ref()?;
        let algorithms = if it.algorithms.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(it.algorithms, it.algorithms_len as usize)
        };
        Some(NewPasskey {
            // What the site gets is made from these bytes, not from the text next to them.
            site: String::from_utf8(bytes(it.site_id, it.site_id_len)).ok()?,
            site_name: it.site.as_ref().and_then(|it| text(it.name)),
            user_id: bytes(user.id, user.id_len),
            user_name: text(user.name),
            user_display_name: text(user.display_name),
            algorithms: algorithms.iter().map(|it| it.algorithm.into()).collect(),
            known: ids(it.known, it.known_len),
            client_data_hash: bytes(it.hash, it.hash_len).try_into().ok()?,
            needs_verification: needs_verification(it.options),
        })
    }
}

/// # Safety
/// Windows made the request.
unsafe fn sign_in(it: &GetAssertionRequest) -> Result<PasskeySignIn, Refusal> {
    // SAFETY: Promised by the caller.
    unsafe {
        if it.options.as_ref().is_some_and(|it| it.presence == -1) {
            // A question that the user would not see.
            return Err(Refusal::Unsupported);
        }
        let hash = bytes(it.hash, it.hash_len).try_into();
        Ok(PasskeySignIn {
            site: String::from_utf8(bytes(it.site_id, it.site_id_len))
                .map_err(|_| Refusal::Failed)?,
            allowed: ids(it.allowed, it.allowed_len),
            client_data_hash: hash.map_err(|_| Refusal::Failed)?,
            needs_verification: needs_verification(it.options),
        })
    }
}

/// # Safety
/// `response` is null or has room for a response.
unsafe fn answer(
    response: *mut OperationResponse,
    run: impl FnOnce() -> Result<(u32, *mut u8), HRESULT>,
) -> HRESULT {
    let empty = OperationResponse {
        len: 0,
        data: ptr::null_mut(),
    };
    if response.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: Promised by the caller. COM frees the data.
    unsafe { response.write(empty) };
    match run() {
        Ok((len, data)) => {
            // SAFETY: As above.
            unsafe { response.write(OperationResponse { len, data }) };
            S_OK
        }
        Err(error) => error,
    }
}

impl IPluginAuthenticator_Impl for Authenticator_Impl {
    unsafe fn make_credential(
        &self,
        request: *const OperationRequest,
        response: *mut OperationResponse,
    ) -> HRESULT {
        // SAFETY: COM gives both.
        unsafe { answer(response, || self.create(&self.genuine(request)?)) }
    }

    unsafe fn get_assertion(
        &self,
        request: *const OperationRequest,
        response: *mut OperationResponse,
    ) -> HRESULT {
        // SAFETY: COM gives both.
        unsafe { answer(response, || self.sign_in(&self.genuine(request)?)) }
    }

    unsafe fn cancel_operation(&self, request: *const CancelRequest) -> HRESULT {
        // SAFETY: COM gives it. Whoever knows the number of a request may end it.
        let Some(it) = (unsafe { request.as_ref() }) else {
            return E_INVALIDARG;
        };
        self.desk.cancel(it.transaction.to_u128());
        S_OK
    }

    unsafe fn get_lock_status(&self, status: *mut i32) -> HRESULT {
        if status.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: Not null, and COM gives room for it.
        unsafe { status.write(i32::from(!self.desk.is_locked())) };
        S_OK
    }
}

/// Face, finger or PIN, as Windows asks for them.
struct WindowsHello {
    api: &'static Api,
    transaction: GUID,
    /// Of the browser or app that asks.
    window: isize,
    request: Vec<u8>,
}

impl WindowsHello {
    /// The window that the question belongs to: ours if the user is there.
    fn window(&self) -> HWND {
        let mut process = 0;
        // SAFETY: Only asks.
        let front = unsafe {
            let front = GetForegroundWindow();
            GetWindowThreadProcessId(front, Some(&raw mut process));
            front
        };
        if process == std::process::id() {
            front
        } else {
            HWND(self.window as *mut c_void)
        }
    }
}

impl UserCheck for WindowsHello {
    fn verify(&self, user_name: &str) -> Result<(), Refusal> {
        let user_name = HSTRING::from(user_name);
        let request = VerificationRequest {
            window: self.window(),
            transaction: &raw const self.transaction,
            user_name: PCWSTR(user_name.as_ptr()),
            hint: w!("Oriel"),
        };
        let (mut len, mut data) = (0, ptr::null_mut());
        // SAFETY: The request outlives the call, and the answer is freed after it was copied.
        let (result, signature) = unsafe {
            let result = (self.api.verify)(&raw const request, &raw mut len, &raw mut data);
            let signature = bytes(data, len);
            if !data.is_null() {
                (self.api.free_verified)(data);
            }
            (result, signature)
        };
        if result == NTE_USER_CANCELLED {
            return Err(Refusal::Cancelled);
        }
        result.ok().map_err(|_| Refusal::Failed)?;
        // Windows signs the request with a key that it uses only after it has seen the user.
        let key = key(self.api, self.api.verification_key);
        if is_signed(&key, &self.request, &signature) {
            Ok(())
        } else {
            Err(Refusal::Failed)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Mutex;

    use windows::Win32::System::Com::CoTaskMemFree;

    use super::*;
    use crate::passkeys::RequestId;

    const HASH: [u8; 32] = [9; 32];

    #[derive(Default)]
    struct Desk {
        created: Mutex<Option<NewPasskey>>,
        signed: Mutex<Option<PasskeySignIn>>,
    }
    impl PasskeyDesk for Desk {
        fn create(
            &self,
            _: RequestId,
            wanted: NewPasskey,
            _: Arc<dyn UserCheck>,
        ) -> Result<Vec<u8>, Refusal> {
            *self.created.lock().unwrap() = Some(wanted);
            // Somebody was there, and there is no new key in it.
            Ok([vec![5; 32], vec![0x05, 0, 0, 0, 0]].concat())
        }
        fn sign_in(
            &self,
            _: RequestId,
            wanted: PasskeySignIn,
            _: Arc<dyn UserCheck>,
        ) -> Result<Signed, Refusal> {
            *self.signed.lock().unwrap() = Some(wanted);
            Ok(Signed {
                passkey_id: vec![0xa1; 32],
                user_id: vec![0xa2; 16],
                authenticator_data: [vec![5; 32], vec![0x05, 0, 0, 0, 0]].concat(),
                signature: vec![0xa3; 70],
            })
        }
        fn cancel(&self, _: RequestId) {}
        fn is_locked(&self) -> bool {
            true
        }
    }

    /// The pieces of CBOR that these requests need.
    fn text(it: &str) -> Vec<u8> {
        [&[0x60 + u8::try_from(it.len()).unwrap()], it.as_bytes()].concat()
    }
    fn bytes(it: &[u8]) -> Vec<u8> {
        [&[0x58, u8::try_from(it.len()).unwrap()], it].concat()
    }
    fn map(pairs: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut all = vec![0xa0 + u8::try_from(pairs.len()).unwrap()];
        for (key, value) in pairs {
            all.extend_from_slice(key);
            all.extend_from_slice(value);
        }
        all
    }
    fn passkey(id: &[u8]) -> Vec<u8> {
        let of = map(&[(text("id"), bytes(id)), (text("type"), text("public-key"))]);
        [vec![0x81], of].concat()
    }

    fn try_with(request: Vec<u8>) -> Option<(Arc<Desk>, Authenticator, Genuine)> {
        // Older versions of Windows cannot read these, and Windows Server only says so.
        let mut decoded = ptr::null_mut();
        let api = api().filter(|it| {
            // SAFETY: One byte is there, and it is no request.
            unsafe { (it.decode_get)(1, [0].as_ptr(), &raw mut decoded) != E_NOTIMPL }
        });
        // Where they have to work, nobody may skip them.
        assert!(api.is_some() || std::env::var_os("ORIEL_NEEDS_PASSKEYS").is_none());
        let api = api?;
        let desk = Arc::new(Desk::default());
        let ours = Authenticator {
            api,
            desk: desk.clone(),
        };
        let genuine = Genuine {
            transaction: GUID::from_u128(1),
            window: 0,
            request,
        };
        Some((desk, ours, genuine))
    }
    fn taken((len, data): (u32, *mut u8)) -> Vec<u8> {
        // SAFETY: Windows has made it with its length, and nobody else frees it.
        unsafe {
            let all = super::bytes(data, len);
            CoTaskMemFree(Some(data.cast()));
            all
        }
    }
    fn has(all: &[u8], part: &[u8]) -> bool {
        all.windows(part.len()).any(|it| it == part)
    }

    #[test]
    fn a_new_passkey_comes_and_goes_as_windows_writes_it() {
        let site = map(&[
            (text("id"), text("example.com")),
            (text("name"), text("Example")),
        ]);
        let user = map(&[
            (text("id"), bytes(&[2; 24])),
            (text("name"), text("jane")),
            (text("displayName"), text("Jane")),
        ]);
        let key = map(&[
            (text("alg"), vec![0x26]),
            (text("type"), text("public-key")),
        ]);
        let request = map(&[
            (vec![1], bytes(&HASH)),
            (vec![2], site),
            (vec![3], user),
            (vec![4], [vec![0x81], key].concat()),
            (vec![5], passkey(&[4; 32])),
            (
                vec![7],
                map(&[(text("rk"), vec![0xf5]), (text("uv"), vec![0xf5])]),
            ),
        ]);
        let Some((desk, ours, genuine)) = try_with(request) else {
            return;
        };
        let answer = taken(ours.create(&genuine).unwrap());
        let wanted = desk.created.lock().unwrap().clone().unwrap();
        let expected = NewPasskey {
            site: "example.com".to_owned(),
            site_name: Some("Example".to_owned()),
            user_id: vec![2; 24],
            user_name: Some("jane".to_owned()),
            user_display_name: Some("Jane".to_owned()),
            algorithms: vec![-7],
            known: vec![vec![4; 32]],
            client_data_hash: HASH,
            needs_verification: true,
        };
        assert_eq!(wanted, expected);
        assert!(has(&answer, &text("none")) && has(&answer, &[5; 32]));
    }

    #[test]
    fn a_sign_in_comes_and_goes_as_windows_writes_it() {
        let request = |options: Vec<u8>| {
            map(&[
                (vec![1], text("example.com")),
                (vec![2], bytes(&HASH)),
                (vec![3], passkey(&[4; 32])),
                (vec![5], options),
            ])
        };
        let Some((desk, ours, genuine)) = try_with(request(map(&[(text("uv"), vec![0xf5])])))
        else {
            return;
        };
        let answer = taken(ours.sign_in(&genuine).unwrap());
        let wanted = desk.signed.lock().unwrap().clone().unwrap();
        let expected = PasskeySignIn {
            site: "example.com".to_owned(),
            allowed: vec![vec![4; 32]],
            client_data_hash: HASH,
            needs_verification: true,
        };
        assert_eq!(wanted, expected);
        for part in [vec![0xa1; 32], vec![0xa2; 16], vec![0xa3; 70], vec![5; 32]] {
            assert!(has(&answer, &part), "{answer:02x?}");
        }

        // Nobody would see that anybody asks.
        let quiet = request(map(&[(text("up"), vec![0xf4])]));
        let (desk, ours, genuine) = try_with(quiet).unwrap();
        assert_eq!(ours.sign_in(&genuine).unwrap_err(), NTE_NOT_SUPPORTED);
        assert!(desk.signed.lock().unwrap().is_none());
    }

    #[test]
    fn nonsense_is_no_request() {
        let Some((_, ours, genuine)) = try_with(vec![0xff; 20]) else {
            return;
        };
        assert!(ours.create(&genuine).is_err());
        assert!(ours.sign_in(&genuine).is_err());
    }

    #[test]
    fn only_the_right_key_signs() {
        // From openssl: RSA with 2048 bits, PSS with SHA-256 and a salt of 32 bytes, over `passkey`.
        let key = include_bytes!("fixtures/rsa.pub");
        let signature = include_bytes!("fixtures/rsa.sig");
        assert!(is_signed(key, b"passkey", signature));
        assert!(!is_signed(key, b"passkeys", signature));
        assert!(!is_signed(key, b"passkey", &[1; 256]));
        assert!(!is_signed(key, b"passkey", &[]));
        assert!(!is_signed(&[], b"passkey", signature));
        // The same with P-256.
        let key = include_bytes!("fixtures/p256.pub");
        let signature = include_bytes!("fixtures/p256.sig");
        assert!(is_signed(key, b"passkey", signature));
        assert!(!is_signed(key, b"passkeys", signature));
    }
}
