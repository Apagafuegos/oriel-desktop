//! The functions of `webauthn.dll` for programs that keep passkeys, and what they work with. As in
//! `webauthnplugin.h`, `webauthn.h` and `pluginauthenticator.idl` of <https://github.com/microsoft/webauthn>.
//! Older versions of Windows do not have them, so they are looked up while the app runs.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, PCSTR, PCWSTR, interface, w};

#[repr(C)]
pub struct OperationRequest {
    pub window: HWND,
    pub transaction: GUID,
    pub signature_len: u32,
    pub signature: *const u8,
    /// 1 is CTAP2 in CBOR, the only kind there is.
    pub kind: i32,
    pub request_len: u32,
    pub request: *const u8,
}

#[repr(C)]
pub struct OperationResponse {
    pub len: u32,
    /// From `CoTaskMemAlloc`. The caller frees it.
    pub data: *mut u8,
}

#[repr(C)]
pub struct CancelRequest {
    pub transaction: GUID,
    pub signature_len: u32,
    pub signature: *const u8,
}

#[interface("d26bcf6f-b54c-43ff-9f06-d5bf148625f7")]
pub unsafe trait IPluginAuthenticator: IUnknown {
    pub unsafe fn make_credential(
        &self,
        request: *const OperationRequest,
        response: *mut OperationResponse,
    ) -> HRESULT;
    pub unsafe fn get_assertion(
        &self,
        request: *const OperationRequest,
        response: *mut OperationResponse,
    ) -> HRESULT;
    pub unsafe fn cancel_operation(&self, request: *const CancelRequest) -> HRESULT;
    /// 0 is locked, 1 is unlocked.
    pub unsafe fn get_lock_status(&self, status: *mut i32) -> HRESULT;
}

#[repr(C)]
pub struct AddOptions {
    pub name: PCWSTR,
    pub class: *const GUID,
    pub own_site: PCWSTR,
    pub light_logo: PCWSTR,
    pub dark_logo: PCWSTR,
    pub info_len: u32,
    pub info: *const u8,
    pub sites_len: u32,
    pub sites: *const PCWSTR,
}

#[repr(C)]
pub struct CredentialDetails {
    pub id_len: u32,
    pub id: *const u8,
    pub site: PCWSTR,
    pub site_name: PCWSTR,
    pub user_id_len: u32,
    pub user_id: *const u8,
    pub user_name: PCWSTR,
    pub user_display_name: PCWSTR,
}

#[repr(C)]
pub struct VerificationRequest {
    pub window: HWND,
    pub transaction: *const GUID,
    pub user_name: PCWSTR,
    pub hint: PCWSTR,
}

#[repr(C)]
pub struct Site {
    pub version: u32,
    pub id: PCWSTR,
    pub name: PCWSTR,
    pub icon: PCWSTR,
}

#[repr(C)]
pub struct User {
    pub version: u32,
    pub id_len: u32,
    pub id: *const u8,
    pub name: PCWSTR,
    pub icon: PCWSTR,
    pub display_name: PCWSTR,
}

#[repr(C)]
pub struct CoseParameter {
    pub version: u32,
    pub kind: PCWSTR,
    pub algorithm: i32,
}

#[repr(C)]
pub struct Credential {
    pub version: u32,
    pub id_len: u32,
    pub id: *const u8,
    pub kind: PCWSTR,
}

/// 1 is yes, 0 is not said, -1 is no.
#[repr(C)]
pub struct AuthenticatorOptions {
    pub version: u32,
    pub presence: i32,
    pub verification: i32,
    pub resident_key: i32,
}

/// Only the beginning. Windows makes these, so what follows does not matter here.
#[repr(C)]
pub struct MakeCredentialRequest {
    pub version: u32,
    pub site_id_len: u32,
    pub site_id: *const u8,
    pub hash_len: u32,
    pub hash: *const u8,
    pub site: *const Site,
    pub user: *const User,
    pub algorithms_len: u32,
    pub algorithms: *const CoseParameter,
    /// `WEBAUTHN_CREDENTIAL_EX` begins like [`Credential`].
    pub known_len: u32,
    pub known: *const *const Credential,
    pub extensions_len: u32,
    pub extensions: *const u8,
    pub options: *const AuthenticatorOptions,
}

/// Only the beginning, like [`MakeCredentialRequest`].
#[repr(C)]
pub struct GetAssertionRequest {
    pub version: u32,
    pub site: PCWSTR,
    pub site_id_len: u32,
    pub site_id: *const u8,
    pub hash_len: u32,
    pub hash: *const u8,
    pub allowed_len: u32,
    pub allowed: *const *const Credential,
    pub extensions_len: u32,
    pub extensions: *const u8,
    pub options: *const AuthenticatorOptions,
}

#[repr(C)]
#[derive(Default)]
pub struct Extensions {
    pub len: u32,
    pub items: *const c_void,
}

/// `WEBAUTHN_CREDENTIAL_ATTESTATION`, version 8.
#[repr(C)]
pub struct Attestation {
    pub version: u32,
    pub format: PCWSTR,
    pub authenticator_data_len: u32,
    pub authenticator_data: *const u8,
    pub attestation_len: u32,
    pub attestation: *const u8,
    pub decode_type: u32,
    pub decode: *const c_void,
    pub object_len: u32,
    pub object: *const u8,
    pub credential_id_len: u32,
    pub credential_id: *const u8,
    pub extensions: Extensions,
    pub used_transport: u32,
    pub is_enterprise: i32,
    pub has_large_blob: i32,
    pub is_resident: i32,
    pub has_prf: i32,
    pub unsigned_len: u32,
    pub unsigned: *const u8,
    pub hmac_secret: *const c_void,
    pub is_for_payment: i32,
    pub transports: u32,
    pub client_data_len: u32,
    pub client_data: *const u8,
    pub json_len: u32,
    pub json: *const u8,
}

/// `WEBAUTHN_ASSERTION`, version 6.
#[repr(C)]
pub struct Assertion {
    pub version: u32,
    pub authenticator_data_len: u32,
    pub authenticator_data: *const u8,
    pub signature_len: u32,
    pub signature: *const u8,
    pub credential: Credential,
    pub user_id_len: u32,
    pub user_id: *const u8,
    pub extensions: Extensions,
    pub large_blob_len: u32,
    pub large_blob: *const u8,
    pub large_blob_status: u32,
    pub hmac_secret: *const c_void,
    pub used_transport: u32,
    pub unsigned_len: u32,
    pub unsigned: *const u8,
    pub client_data_len: u32,
    pub client_data: *const u8,
    pub json_len: u32,
    pub json: *const u8,
}

#[repr(C)]
pub struct GetAssertionResponse {
    pub assertion: Assertion,
    pub user: *const User,
    pub credentials: u32,
    pub user_selected: i32,
    pub large_blob_key_len: u32,
    pub large_blob_key: *const u8,
    pub unsigned_len: u32,
    pub unsigned: *const u8,
}

macro_rules! functions {
    ($($name:ident = $symbol:literal: fn($($type:ty),*) $(-> $reply:ty)?;)*) => {
        pub struct Api { $(pub $name: unsafe extern "system" fn($($type),*) $(-> $reply)?,)* }
        impl Api {
            /// `None` if one of them is missing.
            fn load() -> Option<Self> {
                // SAFETY: Only from the folder of the system. The library is never unloaded, and
                // the types are those of the header.
                unsafe {
                    let name = w!("webauthn.dll");
                    let library = LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
                    Some(Self { $($name: {
                        let symbol = PCSTR(concat!($symbol, "\0").as_ptr());
                        let found = GetProcAddress(library, symbol)?;
                        std::mem::transmute::<
                            unsafe extern "system" fn() -> isize,
                            unsafe extern "system" fn($($type),*) $(-> $reply)?,
                        >(found)
                    },)* })
                }
            }
        }
    };
}

functions! {
    state = "WebAuthNPluginGetAuthenticatorState": fn(*const GUID, *mut i32) -> HRESULT;
    add = "WebAuthNPluginAddAuthenticator":
        fn(*const AddOptions, *mut *mut c_void) -> HRESULT;
    free_added = "WebAuthNPluginFreeAddAuthenticatorResponse": fn(*mut c_void);
    remove = "WebAuthNPluginRemoveAuthenticator": fn(*const GUID) -> HRESULT;
    add_credentials = "WebAuthNPluginAuthenticatorAddCredentials":
        fn(*const GUID, u32, *const CredentialDetails) -> HRESULT;
    remove_credentials = "WebAuthNPluginAuthenticatorRemoveAllCredentials":
        fn(*const GUID) -> HRESULT;
    verify = "WebAuthNPluginPerformUserVerification":
        fn(*const VerificationRequest, *mut u32, *mut *mut u8) -> HRESULT;
    free_verified = "WebAuthNPluginFreeUserVerificationResponse": fn(*mut u8);
    verification_key = "WebAuthNPluginGetUserVerificationPublicKey":
        fn(*const GUID, *mut u32, *mut *mut u8) -> HRESULT;
    request_key = "WebAuthNPluginGetOperationSigningPublicKey":
        fn(*const GUID, *mut u32, *mut *mut u8) -> HRESULT;
    free_key = "WebAuthNPluginFreePublicKeyResponse": fn(*mut u8);
    decode_create = "WebAuthNDecodeMakeCredentialRequest":
        fn(u32, *const u8, *mut *mut MakeCredentialRequest) -> HRESULT;
    free_create = "WebAuthNFreeDecodedMakeCredentialRequest": fn(*mut MakeCredentialRequest);
    encode_created = "WebAuthNEncodeMakeCredentialResponse":
        fn(*const Attestation, *mut u32, *mut *mut u8) -> HRESULT;
    decode_get = "WebAuthNDecodeGetAssertionRequest":
        fn(u32, *const u8, *mut *mut GetAssertionRequest) -> HRESULT;
    free_get = "WebAuthNFreeDecodedGetAssertionRequest": fn(*mut GetAssertionRequest);
    encode_signed = "WebAuthNEncodeGetAssertionResponse":
        fn(*const GetAssertionResponse, *mut u32, *mut *mut u8) -> HRESULT;
}

pub fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(Api::load).as_ref()
}
