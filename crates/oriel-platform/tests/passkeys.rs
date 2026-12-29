//! With the real Windows, after the installer has run. `package.yml` puts this program next to the
//! app and gives it the name of the package, without which Windows lets it do nothing.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::print_stdout, unsafe_code, non_snake_case)]

use std::ffi::c_void;
use std::ptr;

use oriel_platform::{ProviderState, ShownPasskey, passkey_provider};
use windows::Win32::Foundation::{HWND, NTE_BAD_SIGNATURE, S_OK};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, interface};

static CLASS: GUID = GUID::from_u128(0x5b0d7a86_5a3e_4c0f_9f37_2f1c7d0e84b1);

#[repr(C)]
struct Request {
    window: HWND,
    transaction: GUID,
    signature_len: u32,
    signature: *const u8,
    kind: i32,
    request_len: u32,
    request: *const u8,
}

#[repr(C)]
struct Response {
    len: u32,
    data: *mut u8,
}

#[interface("d26bcf6f-b54c-43ff-9f06-d5bf148625f7")]
unsafe trait IPluginAuthenticator: IUnknown {
    unsafe fn make_credential(&self, request: *const Request, response: *mut Response) -> HRESULT;
    unsafe fn get_assertion(&self, request: *const Request, response: *mut Response) -> HRESULT;
    unsafe fn cancel_operation(&self, request: *const c_void) -> HRESULT;
    unsafe fn get_lock_status(&self, status: *mut i32) -> HRESULT;
}

#[test]
#[ignore = "needs the installed package"]
fn windows_takes_oriel_and_its_passkeys() {
    let provider = passkey_provider();
    assert_ne!(provider.state(), ProviderState::Unsupported);
    let _ = provider.remove();
    assert_eq!(provider.state(), ProviderState::Unknown);
    provider.add(&[7; 16]).unwrap_or_else(|it| panic!("{it}"));
    // Only the user can say more.
    assert_eq!(provider.state(), ProviderState::Off);
    let passkey = ShownPasskey {
        id: vec![1; 32],
        site: "example.com".to_owned(),
        site_name: "Example".to_owned(),
        user_id: vec![2; 16],
        user_name: "jane".to_owned(),
        user_display_name: "Jane".to_owned(),
    };
    provider.show(std::slice::from_ref(&passkey)).unwrap();
    provider.show(&[]).unwrap();
    provider.remove().unwrap();
    assert_eq!(provider.state(), ProviderState::Unknown);
}

/// Windows starts the app for this, if it does not run.
#[test]
#[ignore = "needs the installed package"]
fn the_app_answers_only_windows() {
    // SAFETY: The structures are those of `pluginauthenticator.idl`, and outlive the calls.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        let app: IPluginAuthenticator =
            CoCreateInstance(&raw const CLASS, None, CLSCTX_LOCAL_SERVER).unwrap();
        let mut status = 7;
        assert_eq!(app.get_lock_status(&raw mut status), S_OK);
        // Nobody has signed in.
        assert_eq!(status, 0);
        let bytes = [1_u8; 64];
        let mut request = Request {
            window: HWND::default(),
            transaction: GUID::from_u128(5),
            signature_len: 64,
            signature: bytes.as_ptr(),
            kind: 1,
            request_len: 64,
            request: bytes.as_ptr(),
        };
        let mut response = Response {
            len: 0,
            data: ptr::null_mut(),
        };
        let forged = app.make_credential(&raw const request, &raw mut response);
        assert_eq!(forged, NTE_BAD_SIGNATURE);
        let forged = app.get_assertion(&raw const request, &raw mut response);
        assert_eq!(forged, NTE_BAD_SIGNATURE);
        request.signature_len = 0;
        request.signature = ptr::null();
        let unsigned = app.get_assertion(&raw const request, &raw mut response);
        // RPC_X_NULL_REF_POINTER: COM itself refuses this one.
        assert_eq!(unsigned, HRESULT::from_win32(1780));
        assert!(response.data.is_null());
    }
}
