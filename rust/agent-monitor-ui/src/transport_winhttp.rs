//! Windows update transport: one HTTPS GET through WinHTTP.
//!
//! Implements the one-hop `Transport` of the update core and nothing else:
//! * the system proxy configuration (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`);
//! * HTTPS only (`WINHTTP_FLAG_SECURE`), TLS 1.2/1.3, certificate and host name
//!   validation by the operating system. **No security flag is ever set to
//!   ignore a certificate error**;
//! * redirects are switched off (`WINHTTP_OPTION_REDIRECT_POLICY_NEVER`): the
//!   core follows them after checking each target against its allow-list;
//! * no cookies, no credentials, no automatic decompression;
//! * per-operation timeouts from the core; the body is read incrementally.
//!
//! Used by the update service on Windows installs that may self-update.
#![allow(dead_code)]

use std::ffi::{OsStr, c_void};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;

use agent_usage_monitor_core::update::{Response, Timeouts, Transport, TransportError, UpdateUrl};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);

// SAFETY: a WinHTTP handle may be used from any thread (not concurrently); the
// body reader owns its handles exclusively.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

/// Maps a WinHTTP error code to the transport error vocabulary.
pub(crate) fn map_error(code: u32) -> TransportError {
    match code {
        12002 => TransportError::Timeout, // ERROR_WINHTTP_TIMEOUT
        // Secure failure, bad/expired/untrusted/revoked certificate, wrong
        // host name or usage, revocation check failure.
        12037..=12045 | 12057 | 12169 | 12170 | 12175 | 12179 => TransportError::Tls,
        _ => TransportError::Offline,
    }
}

/// Applies the TLS policy through `set` (which reports whether WinHTTP accepted
/// the protocol mask): TLS 1.2 and 1.3, or TLS 1.2 alone on a system that does
/// not know the 1.3 flag. If neither is accepted the request must not be made;
/// a weaker or unknown policy is never used. The certificate and host name
/// validation of the system is never relaxed.
pub(crate) fn configure_tls(set: &mut dyn FnMut(u32) -> bool) -> bool {
    set(WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3)
        || set(WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2)
}

fn last_error() -> TransportError {
    map_error(unsafe { GetLastError() })
}

fn millis(duration: std::time::Duration) -> i32 {
    duration.as_millis().clamp(1, i32::MAX as u128) as i32
}

pub struct WinHttpTransport;

struct Body {
    // Field order is the drop order: request, connection, session.
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut read = 0u32;
        let wanted = buf.len().min(u32::MAX as usize) as u32;
        let ok =
            unsafe { WinHttpReadData(self.request.0, buf.as_mut_ptr().cast(), wanted, &mut read) };
        if ok == 0 {
            let kind = match last_error() {
                TransportError::Timeout => std::io::ErrorKind::TimedOut,
                _ => std::io::ErrorKind::ConnectionReset,
            };
            return Err(std::io::Error::from(kind));
        }
        Ok(read as usize)
    }
}

fn query_number(request: *mut c_void, query: u32) -> Option<u32> {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            query | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut value as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(value)
}

fn query_text(request: *mut c_void, query: u32) -> Option<String> {
    let mut size = 0u32;
    // The first call reports the needed size (in bytes, UTF-16).
    unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
        )
    };
    if size == 0 || size > 16 * 1024 {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            std::ptr::null(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let units = (size as usize / 2).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..units]))
}

impl Transport for WinHttpTransport {
    fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError> {
        if timeouts.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        unsafe {
            let agent = wide("AgentUsageMonitor-Updater");
            let session = Handle(WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            ));
            if session.0.is_null() {
                return Err(TransportError::Offline);
            }
            // TLS 1.2 and 1.3 only. The result is checked: a session whose
            // protocol policy could not be set is never used.
            let mut set_protocols = |protocols: u32| {
                WinHttpSetOption(
                    session.0,
                    WINHTTP_OPTION_SECURE_PROTOCOLS,
                    (&protocols as *const u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                ) != 0
            };
            if !configure_tls(&mut set_protocols) {
                return Err(TransportError::Tls);
            }
            let connect = millis(timeouts.connect);
            // One read never outlives what is left of the whole budget.
            let read = millis(timeouts.read.min(timeouts.total));
            if WinHttpSetTimeouts(session.0, connect, connect, read, read) == 0 {
                return Err(TransportError::Offline);
            }
            let host = wide(url.host());
            let connection = Handle(WinHttpConnect(
                session.0,
                host.as_ptr(),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ));
            if connection.0.is_null() {
                return Err(last_error());
            }
            let path = wide(url.path_and_query());
            let request = Handle(WinHttpOpenRequest(
                connection.0,
                wide("GET").as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ));
            if request.0.is_null() {
                return Err(last_error());
            }
            let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            if WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&policy as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            ) == 0
            {
                return Err(TransportError::Offline);
            }
            let headers = wide("Accept: */*\r\n");
            if WinHttpSendRequest(
                request.0,
                headers.as_ptr(),
                u32::MAX,
                std::ptr::null(),
                0,
                0,
                0,
            ) == 0
            {
                return Err(last_error());
            }
            if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
                return Err(last_error());
            }
            let status = query_number(request.0, WINHTTP_QUERY_STATUS_CODE)
                .ok_or(TransportError::Offline)?;
            let location = query_text(request.0, WINHTTP_QUERY_LOCATION);
            let content_length =
                query_number(request.0, WINHTTP_QUERY_CONTENT_LENGTH).map(u64::from);
            Ok(Response {
                status: status.min(u16::MAX as u32) as u16,
                location,
                content_length,
                body: Box::new(Body {
                    request,
                    _connection: connection,
                    _session: session,
                }),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_usage_monitor_core::update::{
        CancelFlag, Fetcher, Limits, RELEASE_URL_PREFIX, SystemClock,
    };
    use std::time::Duration;

    #[test]
    fn winhttp_error_codes_map_to_the_transport_vocabulary() {
        assert_eq!(map_error(12002), TransportError::Timeout);
        for tls in [
            12037, 12038, 12044, 12045, 12057, 12169, 12170, 12175, 12179,
        ] {
            assert_eq!(map_error(tls), TransportError::Tls, "{tls}");
        }
        for offline in [12007, 12029, 12030, 12152, 0] {
            assert_eq!(map_error(offline), TransportError::Offline, "{offline}");
        }
    }

    #[test]
    fn a_failed_tls_configuration_aborts_the_request() {
        let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        let both = tls12 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        // Accepted at once: one call with 1.2 + 1.3.
        let mut seen = Vec::new();
        assert!(configure_tls(&mut |mask| {
            seen.push(mask);
            true
        }));
        assert_eq!(seen, vec![both]);
        // An older system rejects the 1.3 flag: fall back to 1.2 only, never
        // to anything weaker.
        let mut seen = Vec::new();
        assert!(configure_tls(&mut |mask| {
            seen.push(mask);
            mask == tls12
        }));
        assert_eq!(seen, vec![both, tls12]);
        // Nothing accepted: the configuration failed and the caller aborts.
        let mut seen = Vec::new();
        assert!(!configure_tls(&mut |mask| {
            seen.push(mask);
            false
        }));
        assert_eq!(seen, vec![both, tls12]);
        // The policy never includes TLS 1.0/1.1 or SSL.
        for mask in seen {
            assert_eq!(mask & !both, 0, "{mask:#x}");
        }
    }

    /// Manual smoke test against the real public release server (no tokens, no
    /// accounts): follows the CDN redirect with the real WinHTTP adapter.
    /// Never runs in CI; start it with `cargo test -- --ignored winhttp_live`.
    #[test]
    #[ignore = "contacts github.com; run manually"]
    fn winhttp_live_download_follows_the_allow_listed_redirect() {
        let url = UpdateUrl::release_asset(&format!("{RELEASE_URL_PREFIX}v0.4.1/SHA256SUMS.txt"))
            .unwrap();
        let clock = SystemClock::new();
        let cancel = CancelFlag::new();
        let fetcher = Fetcher::new(&WinHttpTransport, &clock, &cancel);
        let body = fetcher
            .get_bytes(
                &url,
                &Limits {
                    max_bytes: 64 * 1024,
                    expected_len: None,
                    budget: Duration::from_secs(30),
                    stall: Duration::from_secs(15),
                },
            )
            .expect("download through WinHTTP");
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("Setup") || text.contains(".exe"), "{text}");
    }
}
