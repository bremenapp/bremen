use crate::host::{AppHost, Request};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{
    ffi::{c_char, CStr, CString},
    sync::{Mutex, OnceLock},
};

static APP: OnceLock<Mutex<Option<AppHost>>> = OnceLock::new();

fn dispatch(input: &[u8]) -> Result<Value> {
    anyhow::ensure!(input.len() <= 1024 * 1024, "앱 요청이 너무 큽니다");
    let request: Request = serde_json::from_slice(input)?;
    let mut host = APP
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| anyhow::anyhow!("앱 실행기가 중단됐습니다. 앱을 다시 실행하세요"))?;
    if let Request::Open { directory } = request {
        anyhow::ensure!(host.is_none(), "앱이 이미 열려 있습니다");
        *host = Some(AppHost::open(&directory)?);
        return host
            .as_mut()
            .unwrap()
            .dispatch(Request::Home { before: None });
    }
    let shutdown = matches!(request, Request::Shutdown {});
    if shutdown && host.is_none() {
        return Ok(json!({ "stopped": true }));
    }
    let result = host
        .as_mut()
        .context("앱을 먼저 열어야 합니다")?
        .dispatch(request)?;
    if shutdown {
        *host = None;
    }
    Ok(result)
}

/// The native app serializes calls off its UI thread. Returned JSON must be freed
/// with sitta_desktop_free. Model/project content never calls this native bridge.
///
/// # Safety
/// `input` must point to a valid NUL-terminated UTF-8 string for this call.
#[no_mangle]
pub unsafe extern "C" fn sitta_desktop_request(input: *const c_char) -> *mut c_char {
    let result = std::panic::catch_unwind(|| {
        anyhow::ensure!(!input.is_null(), "빈 앱 요청입니다");
        dispatch(unsafe { CStr::from_ptr(input) }.to_bytes())
    });
    let response = match result {
        Ok(Ok(data)) => json!({ "ok": true, "data": data }),
        Ok(Err(error)) => json!({ "ok": false, "error": format!("{error:#}") }),
        Err(_) => {
            json!({ "ok": false, "error": "앱 실행기가 예기치 않게 중단됐습니다. 작업 상태를 확인한 뒤 앱을 다시 실행하세요" })
        }
    };
    CString::new(response.to_string()).unwrap().into_raw()
}

/// # Safety
/// `value` must be a live pointer returned by sitta_desktop_request, freed once.
#[no_mangle]
pub unsafe extern "C" fn sitta_desktop_free(value: *mut c_char) {
    if !value.is_null() {
        drop(unsafe { CString::from_raw(value) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn call(input: *const c_char) -> Value {
        let output = unsafe { sitta_desktop_request(input) };
        let result = serde_json::from_slice(unsafe { CStr::from_ptr(output) }.to_bytes()).unwrap();
        unsafe { sitta_desktop_free(output) };
        result
    }

    #[test]
    fn ffi_owns_responses_rejects_invalid_input_and_reopens_after_shutdown() -> Result<()> {
        assert_eq!(unsafe { call(std::ptr::null()) }["ok"], false);
        for input in [
            "{".to_string(),
            "x".repeat(1024 * 1024 + 1),
            r#"{"op":"shutdown","unrecognized":true}"#.into(),
        ] {
            let input = CString::new(input)?;
            assert_eq!(unsafe { call(input.as_ptr()) }["ok"], false);
        }
        let directory = tempfile::tempdir()?;
        let input = CString::new(json!({"op":"open","directory":directory.path()}).to_string())?;
        assert_eq!(unsafe { call(input.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(input.as_ptr()) }["ok"], false);
        let shutdown = CString::new(r#"{"op":"shutdown"}"#)?;
        assert_eq!(unsafe { call(shutdown.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(shutdown.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(input.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(shutdown.as_ptr()) }["ok"], true);
        unsafe { sitta_desktop_free(std::ptr::null_mut()) };
        Ok(())
    }
}
