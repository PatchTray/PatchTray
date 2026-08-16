#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Synchronous WinHTTP transport, manual redirect policy, retry/backoff, and streaming response sinks.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use std::time::{Duration, Instant};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, Weekday};

use crate::feed::{RawFeedResponse, MAX_MANIFEST_BYTES};
use crate::minisign::MAX_SIGNATURE_ENVELOPE_BYTES;
use crate::payload::{ApprovedPayload, ApprovedUrl};
use crate::policy::{FeedEndpoints, RuntimePolicy};
use crate::{CancellationToken, FatalErrorCode};

/// Maximum allowable manual redirect hops per request.
pub const MAX_REDIRECT_HOPS: usize = 5;

/// Maximum number of retry attempts per logical request (3 total attempts across all redirect hops).
pub const MAX_RETRY_ATTEMPTS: usize = 2;

/// Cap on Retry-After delay in seconds.
pub const MAX_RETRY_AFTER_CAP_SECONDS: u64 = 30;

/// Total metadata transaction budget in seconds (5 minutes).
pub const METADATA_TOTAL_BUDGET_SECONDS: u64 = 300;

/// Total payload transaction budget in seconds (60 minutes).
pub const PAYLOAD_TOTAL_BUDGET_SECONDS: u64 = 3600;

/// Result outcome for acquisition and transport operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquisitionError {
    /// Operation failed with an authoritative fatal error code.
    Fatal(FatalErrorCode),
    /// Operation was cancelled via cancellation token.
    Cancelled,
}

impl fmt::Display for AcquisitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AcquisitionError::Fatal(code) => {
                write!(f, "Acquisition failed: [{}] {}", code.id(), code.name())
            }
            AcquisitionError::Cancelled => write!(f, "Acquisition was cancelled"),
        }
    }
}

impl std::error::Error for AcquisitionError {}

impl From<FatalErrorCode> for AcquisitionError {
    fn from(code: FatalErrorCode) -> Self {
        AcquisitionError::Fatal(code)
    }
}

/// HTTP request method (restricted strictly to GET and HEAD).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    /// HTTP GET request.
    Get,
    /// HTTP HEAD request.
    Head,
}

/// Request classification governing timeouts and size boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestClass {
    /// Feed manifest JSON request (timeout 30s, max 64 KiB).
    FeedManifest,
    /// Detached signature envelope request (timeout 30s, max 8 KiB).
    FeedSignature,
    /// Installer executable payload request (idle timeout 60s, stream to sink).
    Payload {
        /// Expected size in bytes, if known from signed manifest.
        expected_size: Option<u64>,
    },
}

impl RequestClass {
    /// Returns the maximum allowed byte length for this request class.
    pub fn max_bytes(&self, policy_cap: u64) -> u64 {
        match self {
            RequestClass::FeedManifest => MAX_MANIFEST_BYTES as u64,
            RequestClass::FeedSignature => MAX_SIGNATURE_ENVELOPE_BYTES as u64,
            RequestClass::Payload { expected_size } => expected_size.unwrap_or(policy_cap),
        }
    }
}

/// Selected HTTP response headers required for policy, redirect, and caching decisions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResponseHeaders {
    /// HTTP status code (e.g. 200, 429, 503).
    pub status_code: u16,
    /// Parsed Content-Length header value, if present.
    pub content_length: Option<u64>,
    /// Content-Encoding header value, if present.
    pub content_encoding: Option<String>,
    /// Location header value for redirects, if present.
    pub location: Option<String>,
    /// Parsed Retry-After delay in seconds, if present.
    pub retry_after: Option<u64>,
    /// X-PatchTray-Feed-Id header value, if present.
    pub feed_id: Option<String>,
}

/// A streaming byte sink for receiving chunked HTTP response bodies.
pub trait ResponseSink {
    /// Writes a chunk of received response bytes to the sink.
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), FatalErrorCode>;
    /// Resets the sink to byte offset zero upon request retry.
    fn reset(&mut self) -> Result<(), FatalErrorCode>;
    /// Returns the total count of bytes written to the sink since last reset.
    fn bytes_written(&self) -> u64;
}

/// An in-memory bounded byte sink for manifest and signature response bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InMemorySink {
    buf: Vec<u8>,
    max_bytes: usize,
    error_code: FatalErrorCode,
}

impl InMemorySink {
    /// Creates a new InMemorySink capped at `max_bytes` with an error code on overflow.
    pub fn new(max_bytes: usize, error_code: FatalErrorCode) -> Self {
        Self {
            buf: Vec::with_capacity(max_bytes.min(8192)),
            max_bytes,
            error_code,
        }
    }

    /// Consumes the sink and returns the accumulated byte buffer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Returns a slice of accumulated bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }
}

impl ResponseSink for InMemorySink {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), FatalErrorCode> {
        let new_len = self
            .buf
            .len()
            .checked_add(chunk.len())
            .ok_or(self.error_code)?;
        if new_len > self.max_bytes {
            return Err(self.error_code);
        }
        self.buf.extend_from_slice(chunk);
        Ok(())
    }

    fn reset(&mut self) -> Result<(), FatalErrorCode> {
        self.buf.clear();
        Ok(())
    }

    fn bytes_written(&self) -> u64 {
        self.buf.len() as u64
    }
}

/// Specific, bounded classification for transient transport errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransientReason {
    /// Request or connection timed out.
    Timeout,
    /// Underlying TCP connection was reset or closed by peer.
    ConnectionReset,
    /// DNS name resolution failed.
    NameNotResolved,
    /// Socket connect failed.
    CannotConnect,
    /// Request requires resending.
    ResendRequest,
}

/// Transport-level execution errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    /// Transient network error eligible for bounded retry.
    Transient(TransientReason),
    /// Unrecoverable transport failure.
    Fatal(FatalErrorCode),
    /// Operation was cancelled via token.
    Cancelled,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Transient(reason) => write!(f, "Transient network error: {reason:?}"),
            TransportError::Fatal(code) => {
                write!(f, "Fatal transport error: [{}] {}", code.id(), code.name())
            }
            TransportError::Cancelled => write!(f, "Transport operation cancelled"),
        }
    }
}

impl std::error::Error for TransportError {}

/// Abstract single-hop transport interface for executing low-level HTTP requests.
pub trait Transport: Send + Sync {
    /// Executes a single HTTP request without following redirects, bounded by the remaining transaction budget.
    fn execute_request(
        &self,
        method: HttpMethod,
        url: &ApprovedUrl,
        class: RequestClass,
        cancel: &CancellationToken,
        sink: &mut dyn ResponseSink,
        remaining_budget: Duration,
    ) -> Result<ResponseHeaders, TransportError>;
}

/// Abstract collaborator for sleeping and measuring elapsed monotonic time.
pub trait SleepCollaborator: Send + Sync {
    /// Sleeps for `duration` while polling `cancel` at <= 100ms intervals.
    fn sleep_with_cancellation(
        &self,
        duration: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), AcquisitionError>;

    /// Returns the current monotonic instant.
    fn now_monotonic(&self) -> Instant;

    /// Generates random jitter duration between 0 and `max_jitter`.
    fn random_jitter(&self, max_jitter: Duration) -> Duration;
}

/// Default production sleep collaborator using standard thread sleep and monotonic clock.
#[derive(Debug, Default)]
pub struct DefaultSleepCollaborator;

impl SleepCollaborator for DefaultSleepCollaborator {
    fn sleep_with_cancellation(
        &self,
        duration: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), AcquisitionError> {
        let step = Duration::from_millis(50);
        let mut remaining = duration;
        while remaining > Duration::ZERO {
            if cancel.is_cancelled() {
                return Err(AcquisitionError::Cancelled);
            }
            let sleep_step = remaining.min(step);
            std::thread::sleep(sleep_step);
            remaining = remaining.saturating_sub(sleep_step);
        }
        if cancel.is_cancelled() {
            return Err(AcquisitionError::Cancelled);
        }
        Ok(())
    }

    fn now_monotonic(&self) -> Instant {
        Instant::now()
    }

    fn random_jitter(&self, max_jitter: Duration) -> Duration {
        if max_jitter.is_zero() {
            return Duration::ZERO;
        }
        let millis = max_jitter.as_millis() as u64;
        let mut random_bytes = [0u8; 8];
        if fill_system_random(&mut random_bytes).is_err() {
            return Duration::ZERO;
        }
        let rand_val = u64::from_le_bytes(random_bytes) % (millis + 1);
        Duration::from_millis(rand_val)
    }
}

fn fill_system_random(dest: &mut [u8; 8]) -> Result<(), ()> {
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut core::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x00000002;
        let status = unsafe {
            BCryptGenRandom(
                core::ptr::null_mut(),
                dest.as_mut_ptr(),
                dest.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            return Ok(());
        }
        Err(())
    }
    #[cfg(not(windows))]
    {
        let _ = dest;
        Err(())
    }
}

fn parse_canonical_content_length(val: &str) -> Result<u64, ()> {
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.starts_with('+') || trimmed.starts_with('-') {
        return Err(());
    }
    if !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    trimmed.parse::<u64>().map_err(|_| ())
}

fn parse_imf_fixdate(s: &str) -> Option<OffsetDateTime> {
    if s.len() != 29 || !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    // IMF-fixdate format: "Sun, 06 Nov 1994 08:49:37 GMT"
    if b[3] != b','
        || b[4] != b' '
        || b[7] != b' '
        || b[11] != b' '
        || b[16] != b' '
        || b[19] != b':'
        || b[22] != b':'
        || &s[25..29] != " GMT"
    {
        return None;
    }

    let expected_weekday = match &s[0..3] {
        "Mon" => Weekday::Monday,
        "Tue" => Weekday::Tuesday,
        "Wed" => Weekday::Wednesday,
        "Thu" => Weekday::Thursday,
        "Fri" => Weekday::Friday,
        "Sat" => Weekday::Saturday,
        "Sun" => Weekday::Sunday,
        _ => return None,
    };

    if !b[5].is_ascii_digit() || !b[6].is_ascii_digit() {
        return None;
    }
    let day = (b[5] - b'0') * 10 + (b[6] - b'0');

    let month = match &s[8..11] {
        "Jan" => Month::January,
        "Feb" => Month::February,
        "Mar" => Month::March,
        "Apr" => Month::April,
        "May" => Month::May,
        "Jun" => Month::June,
        "Jul" => Month::July,
        "Aug" => Month::August,
        "Sep" => Month::September,
        "Oct" => Month::October,
        "Nov" => Month::November,
        "Dec" => Month::December,
        _ => return None,
    };

    if !b[12].is_ascii_digit()
        || !b[13].is_ascii_digit()
        || !b[14].is_ascii_digit()
        || !b[15].is_ascii_digit()
    {
        return None;
    }
    let year: i32 = s[12..16].parse().ok()?;

    if !b[17].is_ascii_digit()
        || !b[18].is_ascii_digit()
        || !b[20].is_ascii_digit()
        || !b[21].is_ascii_digit()
        || !b[23].is_ascii_digit()
        || !b[24].is_ascii_digit()
    {
        return None;
    }
    let hour = (b[17] - b'0') * 10 + (b[18] - b'0');
    let min = (b[20] - b'0') * 10 + (b[21] - b'0');
    let sec = (b[23] - b'0') * 10 + (b[24] - b'0');

    let date = Date::from_calendar_date(year, month, day).ok()?;
    if date.weekday() != expected_weekday {
        return None;
    }

    let time = Time::from_hms(hour, min, sec).ok()?;
    Some(PrimitiveDateTime::new(date, time).assume_utc())
}

/// Parses a Retry-After header string at a specific point in time, returning capped seconds (<= 30s).
pub fn parse_retry_after_at(header_val: &str, now: OffsetDateTime) -> Option<u64> {
    let trimmed = header_val.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 1. Try delta-seconds
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(secs) = trimmed.parse::<u64>() {
            return Some(secs.min(MAX_RETRY_AFTER_CAP_SECONDS));
        }
    }
    // 2. Try exact IMF-fixdate (RFC 7231 / RFC 9110)
    if let Some(date_time) = parse_imf_fixdate(trimmed) {
        let diff = date_time - now;
        if diff.is_negative() {
            return Some(0);
        }
        let secs = diff.whole_seconds() as u64;
        return Some(secs.min(MAX_RETRY_AFTER_CAP_SECONDS));
    }
    None
}

/// Executes an HTTP request with manual redirect following, retry backoff, and deadline enforcement.
pub fn execute_with_redirects_and_retries_deadline(
    transport: &dyn Transport,
    initial_url: &ApprovedUrl,
    method: HttpMethod,
    class: RequestClass,
    policy: &RuntimePolicy,
    cancel: &CancellationToken,
    sink: &mut dyn ResponseSink,
    sleep_collab: &dyn SleepCollaborator,
    deadline: Instant,
) -> Result<ResponseHeaders, AcquisitionError> {
    let is_feed = matches!(
        class,
        RequestClass::FeedManifest | RequestClass::FeedSignature
    );
    let connect_err = if is_feed {
        FatalErrorCode::FeedNetworkConnectFailed
    } else {
        FatalErrorCode::PayloadNetworkDownloadFailed
    };
    let status_err = if is_feed {
        FatalErrorCode::FeedHttpStatusUnsuccessful
    } else {
        FatalErrorCode::PayloadNetworkDownloadFailed
    };
    let redirect_err = if is_feed {
        FatalErrorCode::FeedRedirectPolicyViolation
    } else {
        FatalErrorCode::PayloadNetworkDownloadFailed
    };
    let encoding_err = if is_feed {
        FatalErrorCode::FeedContentEncodingUnsupported
    } else {
        FatalErrorCode::PayloadSizeMismatch
    };
    let size_err = if is_feed {
        FatalErrorCode::FeedManifestSchemaInvalid
    } else {
        FatalErrorCode::PayloadSizeMismatch
    };

    let mut current_url = initial_url.clone();
    let mut visited_urls = Vec::with_capacity(MAX_REDIRECT_HOPS + 1);
    visited_urls.push(current_url.as_str().to_string());

    let mut redirect_count = 0;
    let mut retries_remaining = MAX_RETRY_ATTEMPTS;

    loop {
        if cancel.is_cancelled() {
            return Err(AcquisitionError::Cancelled);
        }

        let now = sleep_collab.now_monotonic();
        if now >= deadline {
            return Err(connect_err.into());
        }
        let remaining_budget = deadline.duration_since(now);

        // Reset sink for fresh attempt
        sink.reset()?;

        let exec_result =
            transport.execute_request(method, &current_url, class, cancel, sink, remaining_budget);

        // Cancellation intent strictly wins over eventual transport failure
        if cancel.is_cancelled() {
            return Err(AcquisitionError::Cancelled);
        }

        // Check if deadline expired during transport call
        if sleep_collab.now_monotonic() >= deadline {
            return Err(connect_err.into());
        }

        match exec_result {
            Ok(headers) => {
                let status = headers.status_code;

                // 1. Success 200
                if status == 200 {
                    // Validate Content-Encoding before accepting
                    if let Some(ref enc) = headers.content_encoding {
                        let enc_trimmed = enc.trim();
                        if !enc_trimmed.eq_ignore_ascii_case("identity") {
                            return Err(encoding_err.into());
                        }
                    }

                    // Validate Content-Length if present
                    if let Some(cl) = headers.content_length {
                        let max_b = class.max_bytes(policy.payload_cap_bytes());
                        if cl > max_b {
                            return Err(size_err.into());
                        }
                        if let RequestClass::Payload {
                            expected_size: Some(expected),
                        } = class
                        {
                            if cl != expected {
                                return Err(FatalErrorCode::PayloadSizeMismatch.into());
                            }
                        }
                    }

                    return Ok(headers);
                }

                // 2. Redirect 301, 302, 303, 307, 308
                if matches!(status, 301 | 302 | 303 | 307 | 308) {
                    redirect_count += 1;
                    if redirect_count > MAX_REDIRECT_HOPS {
                        return Err(redirect_err.into());
                    }

                    let location_str = headers.location.as_deref().ok_or(redirect_err)?;
                    let next_url = current_url
                        .resolve_relative(location_str, policy)
                        .map_err(|_| redirect_err)?;

                    // Redirect loop detection
                    if visited_urls.iter().any(|u| u == next_url.as_str()) {
                        return Err(redirect_err.into());
                    }

                    visited_urls.push(next_url.as_str().to_string());
                    current_url = next_url;
                    // Crucial: retries_remaining is NOT reset on redirect!
                    continue;
                }

                // 3. Retryable HTTP status (429, 500, 502, 503, 504)
                if status == 429 || matches!(status, 500 | 502 | 503 | 504) {
                    if retries_remaining == 0 {
                        return Err(status_err.into());
                    }
                    retries_remaining -= 1;

                    let base_delay = if status == 429 {
                        headers
                            .retry_after
                            .unwrap_or(1)
                            .min(MAX_RETRY_AFTER_CAP_SECONDS)
                    } else {
                        1 << (MAX_RETRY_ATTEMPTS - retries_remaining - 1)
                    };

                    let jitter = sleep_collab.random_jitter(Duration::from_millis(500));
                    let sleep_dur = Duration::from_secs(base_delay) + jitter;

                    let now = sleep_collab.now_monotonic();
                    if now >= deadline {
                        return Err(connect_err.into());
                    }
                    let remaining = deadline.duration_since(now);
                    let clamped_sleep = sleep_dur.min(remaining);

                    if clamped_sleep.is_zero() {
                        return Err(connect_err.into());
                    }

                    sleep_collab.sleep_with_cancellation(clamped_sleep, cancel)?;
                    continue;
                }

                // Non-retryable HTTP failure (e.g. 404, 403, 400)
                return Err(status_err.into());
            }
            Err(TransportError::Cancelled) => {
                return Err(AcquisitionError::Cancelled);
            }
            Err(TransportError::Fatal(code)) => {
                return Err(code.into());
            }
            Err(TransportError::Transient(_)) => {
                if retries_remaining == 0 {
                    return Err(connect_err.into());
                }
                retries_remaining -= 1;

                let base_delay = 1 << (MAX_RETRY_ATTEMPTS - retries_remaining - 1);
                let jitter = sleep_collab.random_jitter(Duration::from_millis(500));
                let sleep_dur = Duration::from_secs(base_delay) + jitter;

                let now = sleep_collab.now_monotonic();
                if now >= deadline {
                    return Err(connect_err.into());
                }
                let remaining = deadline.duration_since(now);
                let clamped_sleep = sleep_dur.min(remaining);

                if clamped_sleep.is_zero() {
                    return Err(connect_err.into());
                }

                sleep_collab.sleep_with_cancellation(clamped_sleep, cancel)?;
                continue;
            }
        }
    }
}

/// Executes an HTTP request with manual redirect following, retry backoff, and total transaction budget enforcement.
pub fn execute_with_redirects_and_retries(
    transport: &dyn Transport,
    initial_url: &ApprovedUrl,
    method: HttpMethod,
    class: RequestClass,
    policy: &RuntimePolicy,
    cancel: &CancellationToken,
    sink: &mut dyn ResponseSink,
    sleep_collab: &dyn SleepCollaborator,
    total_budget_seconds: u64,
) -> Result<ResponseHeaders, AcquisitionError> {
    let deadline = sleep_collab.now_monotonic() + Duration::from_secs(total_budget_seconds);
    execute_with_redirects_and_retries_deadline(
        transport,
        initial_url,
        method,
        class,
        policy,
        cancel,
        sink,
        sleep_collab,
        deadline,
    )
}

/// Fetches the feed manifest and detached signature pair over HTTP transport under a single shared 300-second deadline.
pub fn fetch_feed_pair(
    transport: &dyn Transport,
    endpoints: &FeedEndpoints,
    policy: &RuntimePolicy,
    cancel: &CancellationToken,
    sleep_collab: &dyn SleepCollaborator,
) -> Result<RawFeedResponse, AcquisitionError> {
    let start_time = sleep_collab.now_monotonic();
    let deadline = start_time + Duration::from_secs(METADATA_TOTAL_BUDGET_SECONDS);

    // 1. Fetch manifest.json
    let mut manifest_sink = InMemorySink::new(
        MAX_MANIFEST_BYTES,
        FatalErrorCode::FeedManifestSchemaInvalid,
    );
    let manifest_headers = execute_with_redirects_and_retries_deadline(
        transport,
        endpoints.manifest_url(),
        HttpMethod::Get,
        RequestClass::FeedManifest,
        policy,
        cancel,
        &mut manifest_sink,
        sleep_collab,
        deadline,
    )?;

    let feed_id = manifest_headers
        .feed_id
        .ok_or(FatalErrorCode::FeedIdHeaderInvalid)?;

    // Validate feed ID header syntax immediately before constructing or contacting signature endpoint
    if feed_id.len() != 64
        || !feed_id
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
    {
        return Err(FatalErrorCode::FeedIdHeaderInvalid.into());
    }

    // 2. Fetch manifest.json.sig bound with ?feed=<feed-id> using the same shared deadline
    let bound_sig_url = endpoints
        .signature_url()
        .with_feed_query(&feed_id, policy)?;
    let mut sig_sink = InMemorySink::new(
        MAX_SIGNATURE_ENVELOPE_BYTES,
        FatalErrorCode::FeedSignatureEnvelopeInvalid,
    );

    execute_with_redirects_and_retries_deadline(
        transport,
        &bound_sig_url,
        HttpMethod::Get,
        RequestClass::FeedSignature,
        policy,
        cancel,
        &mut sig_sink,
        sleep_collab,
        deadline,
    )?;

    Ok(RawFeedResponse {
        manifest_bytes: manifest_sink.into_bytes(),
        signature_bytes: sig_sink.into_bytes(),
        feed_id_header: feed_id,
    })
}

/// Fetches the approved installer executable payload and streams chunks into the provided sink under a 3600-second deadline.
pub fn fetch_payload(
    transport: &dyn Transport,
    payload: &ApprovedPayload,
    policy: &RuntimePolicy,
    sink: &mut dyn ResponseSink,
    cancel: &CancellationToken,
    sleep_collab: &dyn SleepCollaborator,
) -> Result<(), AcquisitionError> {
    execute_with_redirects_and_retries(
        transport,
        payload.url(),
        HttpMethod::Get,
        RequestClass::Payload {
            expected_size: Some(payload.size()),
        },
        policy,
        cancel,
        sink,
        sleep_collab,
        PAYLOAD_TOTAL_BUDGET_SECONDS,
    )?;

    if sink.bytes_written() != payload.size() {
        return Err(FatalErrorCode::PayloadSizeMismatch.into());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Concrete WinHTTP Transport Implementation (Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod winhttp {
    use super::*;
    use core::ffi::c_void;
    use core::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{GetLastError, FALSE};
    use windows_sys::Win32::Networking::WinHttp::*;

    struct HInternet(*mut c_void);

    impl Drop for HInternet {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    fn query_header_string(
        h_request: *mut c_void,
        query_flag: u32,
        custom_name: Option<&str>,
        config_err: FatalErrorCode,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, TransportError> {
        let custom_wide = custom_name.map(to_wide);
        let name_ptr = custom_wide.as_ref().map(|w| w.as_ptr()).unwrap_or(null());

        let mut size: u32 = 0;
        let first_ok = unsafe {
            WinHttpQueryHeaders(
                h_request,
                query_flag,
                name_ptr,
                null_mut(),
                &mut size,
                null_mut(),
            )
        };
        let first_err = if first_ok == FALSE {
            unsafe { GetLastError() }
        } else {
            0
        };

        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }

        const ERROR_WINHTTP_HEADER_NOT_FOUND: u32 = 12150;
        const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

        if first_ok == FALSE {
            if first_err == ERROR_WINHTTP_HEADER_NOT_FOUND {
                return Ok(None);
            }
            if first_err != ERROR_INSUFFICIENT_BUFFER {
                return Err(TransportError::Fatal(config_err));
            }
        }

        // First sizing failure must be ERROR_INSUFFICIENT_BUFFER with a sane even nonzero bounded byte size;
        // every other error is config fatal.
        if size == 0 || !size.is_multiple_of(2) || size > 8192 {
            return Err(TransportError::Fatal(config_err));
        }

        let mut buf = vec![0u16; (size as usize) / 2];
        let mut actual_size = size;
        let second_ok = unsafe {
            WinHttpQueryHeaders(
                h_request,
                query_flag,
                name_ptr,
                buf.as_mut_ptr() as *mut _,
                &mut actual_size,
                null_mut(),
            )
        };
        let second_err = if second_ok == FALSE {
            unsafe { GetLastError() }
        } else {
            0
        };
        let _ = second_err;

        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }

        // Second-call not-found/other error is fatal because the header changed after sizing (fail closed).
        if second_ok == FALSE {
            return Err(TransportError::Fatal(config_err));
        }

        if !actual_size.is_multiple_of(2) || actual_size > 8192 {
            return Err(TransportError::Fatal(config_err));
        }

        let len = (actual_size as usize) / 2;
        if len > buf.len() {
            return Err(TransportError::Fatal(config_err));
        }

        let slice = if len > 0 && buf[len - 1] == 0 {
            &buf[..len - 1]
        } else {
            &buf[..len]
        };

        String::from_utf16(slice)
            .map(Some)
            .map_err(|_| TransportError::Fatal(config_err))
    }

    /// Concrete Windows WinHTTP transport adapter.
    pub struct WinHttpTransport {
        user_agent_wide: Vec<u16>,
    }

    impl WinHttpTransport {
        /// Creates a new WinHttpTransport using the specified launcher version.
        pub fn new(launcher_version: &semver::Version) -> Self {
            let ua = format!("PatchTray-Installer/{launcher_version}");
            Self {
                user_agent_wide: to_wide(&ua),
            }
        }
    }

    impl Transport for WinHttpTransport {
        fn execute_request(
            &self,
            method: HttpMethod,
            url: &ApprovedUrl,
            class: RequestClass,
            cancel: &CancellationToken,
            sink: &mut dyn ResponseSink,
            remaining_budget: Duration,
        ) -> Result<ResponseHeaders, TransportError> {
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }

            let request_deadline = Instant::now() + remaining_budget;
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(
                    if matches!(
                        class,
                        RequestClass::FeedManifest | RequestClass::FeedSignature
                    ) {
                        FatalErrorCode::FeedNetworkConnectFailed
                    } else {
                        FatalErrorCode::PayloadNetworkDownloadFailed
                    },
                ));
            }

            let max_bytes = class.max_bytes(500_000_000);
            let is_feed = matches!(
                class,
                RequestClass::FeedManifest | RequestClass::FeedSignature
            );
            let is_payload = matches!(class, RequestClass::Payload { .. });
            let max_recv_ms = if is_payload { 60_000 } else { 30_000 };

            let connect_err = if is_feed {
                FatalErrorCode::FeedNetworkConnectFailed
            } else {
                FatalErrorCode::PayloadNetworkDownloadFailed
            };
            let config_err = if is_feed {
                FatalErrorCode::FeedTransportConfigFailed
            } else {
                FatalErrorCode::PayloadTransportConfigFailed
            };
            let size_err = if is_feed {
                FatalErrorCode::FeedManifestSchemaInvalid
            } else {
                FatalErrorCode::PayloadSizeMismatch
            };

            let apply_request_timeouts = |h_req: *mut c_void| -> Result<(), TransportError> {
                if cancel.is_cancelled() {
                    return Err(TransportError::Cancelled);
                }
                let now = Instant::now();
                if now >= request_deadline {
                    return Err(TransportError::Fatal(connect_err));
                }
                let remaining = request_deadline.duration_since(now);
                let rem_ms = remaining.as_millis() as u64;
                let connect_timeout_ms = 1.max(rem_ms.min(10_000)) as i32;
                let send_timeout_ms = 1.max(rem_ms.min(10_000)) as i32;
                let recv_timeout_ms = 1.max(rem_ms.min(max_recv_ms)) as i32;

                let time_ok = unsafe {
                    WinHttpSetTimeouts(
                        h_req,
                        connect_timeout_ms,
                        connect_timeout_ms,
                        send_timeout_ms,
                        recv_timeout_ms,
                    )
                };
                if cancel.is_cancelled() {
                    return Err(TransportError::Cancelled);
                }
                if Instant::now() >= request_deadline {
                    return Err(TransportError::Fatal(connect_err));
                }
                if time_ok == FALSE {
                    return Err(TransportError::Fatal(config_err));
                }
                Ok(())
            };

            // 1. Open WinHTTP Session
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }

            let h_session_raw = unsafe {
                WinHttpOpen(
                    self.user_agent_wide.as_ptr(),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    null(),
                    null(),
                    0,
                )
            };
            let open_err = if h_session_raw.is_null() {
                unsafe { GetLastError() }
            } else {
                0
            };
            if cancel.is_cancelled() {
                if !h_session_raw.is_null() {
                    unsafe { WinHttpCloseHandle(h_session_raw) };
                }
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                if !h_session_raw.is_null() {
                    unsafe { WinHttpCloseHandle(h_session_raw) };
                }
                return Err(TransportError::Fatal(connect_err));
            }
            if h_session_raw.is_null() {
                return Err(match open_err {
                    12002 => TransportError::Transient(TransientReason::Timeout),
                    12007 => TransportError::Transient(TransientReason::NameNotResolved),
                    12029 | 12030 | 12032 => {
                        TransportError::Transient(TransientReason::CannotConnect)
                    }
                    12017 => TransportError::Cancelled,
                    _ => TransportError::Fatal(connect_err),
                });
            }
            let h_session = HInternet(h_session_raw);

            // Configure initial session timeouts
            let now = Instant::now();
            if now >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            let remaining = request_deadline.duration_since(now);
            let rem_ms = remaining.as_millis() as u64;
            let connect_timeout_ms = 1.max(rem_ms.min(10_000)) as i32;
            let recv_timeout_ms = 1.max(rem_ms.min(max_recv_ms)) as i32;

            let time_ok = unsafe {
                WinHttpSetTimeouts(
                    h_session.0,
                    connect_timeout_ms,
                    connect_timeout_ms,
                    connect_timeout_ms,
                    recv_timeout_ms,
                )
            };
            let time_err = if time_ok == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            let _ = time_err;
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if time_ok == FALSE {
                return Err(TransportError::Fatal(config_err));
            }

            // 2. Connect to Host
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }

            let host_wide = to_wide(url.host_str());
            let port = url.as_url().port().unwrap_or(443);
            let h_connect_raw = unsafe { WinHttpConnect(h_session.0, host_wide.as_ptr(), port, 0) };
            let connect_err_code = if h_connect_raw.is_null() {
                unsafe { GetLastError() }
            } else {
                0
            };
            if cancel.is_cancelled() {
                if !h_connect_raw.is_null() {
                    unsafe { WinHttpCloseHandle(h_connect_raw) };
                }
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                if !h_connect_raw.is_null() {
                    unsafe { WinHttpCloseHandle(h_connect_raw) };
                }
                return Err(TransportError::Fatal(connect_err));
            }
            if h_connect_raw.is_null() {
                return Err(match connect_err_code {
                    12002 => TransportError::Transient(TransientReason::Timeout),
                    12007 => TransportError::Transient(TransientReason::NameNotResolved),
                    12029 | 12030 | 12032 => {
                        TransportError::Transient(TransientReason::CannotConnect)
                    }
                    12017 => TransportError::Cancelled,
                    _ => TransportError::Fatal(connect_err),
                });
            }
            let h_connect = HInternet(h_connect_raw);

            // 3. Open Request with WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }

            let verb_wide = match method {
                HttpMethod::Get => to_wide("GET"),
                HttpMethod::Head => to_wide("HEAD"),
            };
            let path_and_query = match url.query() {
                Some(q) => format!("{}?{}", url.path(), q),
                None => url.path().to_string(),
            };
            let path_wide = to_wide(&path_and_query);

            let h_request_raw = unsafe {
                WinHttpOpenRequest(
                    h_connect.0,
                    verb_wide.as_ptr(),
                    path_wide.as_ptr(),
                    null(),
                    null(),
                    null(),
                    WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
                )
            };
            let open_req_err = if h_request_raw.is_null() {
                unsafe { GetLastError() }
            } else {
                0
            };
            if cancel.is_cancelled() {
                if !h_request_raw.is_null() {
                    unsafe { WinHttpCloseHandle(h_request_raw) };
                }
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                if !h_request_raw.is_null() {
                    unsafe { WinHttpCloseHandle(h_request_raw) };
                }
                return Err(TransportError::Fatal(connect_err));
            }
            if h_request_raw.is_null() {
                return Err(match open_req_err {
                    12002 | 12007 | 12029 | 12030 | 12032 => {
                        TransportError::Transient(TransientReason::CannotConnect)
                    }
                    12017 => TransportError::Cancelled,
                    _ => TransportError::Fatal(connect_err),
                });
            }
            let h_request = HInternet(h_request_raw);

            // 4. Configure options
            // Disable automatic redirects
            let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            let red_res = unsafe {
                WinHttpSetOption(
                    h_request.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    &redirect_policy as *const _ as *const _,
                    core::mem::size_of::<u32>() as u32,
                )
            };
            let red_err = if red_res == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            let _ = red_err;
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if red_res == FALSE {
                return Err(TransportError::Fatal(config_err));
            }

            // Disable cookies using WINHTTP_OPTION_DISABLE_FEATURE
            let disable_cookies = WINHTTP_DISABLE_COOKIES;
            let opt_res = unsafe {
                WinHttpSetOption(
                    h_request.0,
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    &disable_cookies as *const _ as *const _,
                    core::mem::size_of::<u32>() as u32,
                )
            };
            let opt_err = if opt_res == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            let _ = opt_err;
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if opt_res == FALSE {
                return Err(TransportError::Fatal(config_err));
            }

            // Configure autologon policy (medium security level for default integrated proxy credentials)
            let autologon = WINHTTP_AUTOLOGON_SECURITY_LEVEL_MEDIUM;
            let auto_res = unsafe {
                WinHttpSetOption(
                    h_request.0,
                    WINHTTP_OPTION_AUTOLOGON_POLICY,
                    &autologon as *const _ as *const _,
                    core::mem::size_of::<u32>() as u32,
                )
            };
            let auto_err = if auto_res == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            let _ = auto_err;
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if auto_res == FALSE {
                return Err(TransportError::Fatal(config_err));
            }

            // Send Accept-Encoding: identity, Cache-Control: no-cache, Pragma: no-cache
            let headers_wide = to_wide(
                "Accept-Encoding: identity\r\nCache-Control: no-cache\r\nPragma: no-cache\r\n",
            );

            // 5. Send Request
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            apply_request_timeouts(h_request.0)?;

            let send_ok = unsafe {
                WinHttpSendRequest(
                    h_request.0,
                    headers_wide.as_ptr(),
                    (headers_wide.len() - 1) as u32,
                    null_mut(),
                    0,
                    0,
                    0,
                )
            };
            let send_err = if send_ok == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if send_ok == FALSE {
                return Err(match send_err {
                    12002 => TransportError::Transient(TransientReason::Timeout),
                    12007 => TransportError::Transient(TransientReason::NameNotResolved),
                    12029 => TransportError::Transient(TransientReason::CannotConnect),
                    12030 => TransportError::Transient(TransientReason::ConnectionReset),
                    12032 => TransportError::Transient(TransientReason::ResendRequest),
                    12017 => TransportError::Cancelled,
                    _ => TransportError::Fatal(connect_err),
                });
            }

            // 6. Receive Response
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            apply_request_timeouts(h_request.0)?;

            let recv_ok = unsafe { WinHttpReceiveResponse(h_request.0, null_mut()) };
            let recv_err = if recv_ok == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if recv_ok == FALSE {
                return Err(match recv_err {
                    12002 => TransportError::Transient(TransientReason::Timeout),
                    12007 => TransportError::Transient(TransientReason::NameNotResolved),
                    12029 => TransportError::Transient(TransientReason::CannotConnect),
                    12030 => TransportError::Transient(TransientReason::ConnectionReset),
                    12032 => TransportError::Transient(TransientReason::ResendRequest),
                    12017 => TransportError::Cancelled,
                    _ => TransportError::Fatal(connect_err),
                });
            }

            // Query response status code
            let mut status_code: u32 = 0;
            let mut status_size = core::mem::size_of::<u32>() as u32;
            let status_ok = unsafe {
                WinHttpQueryHeaders(
                    h_request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    null(),
                    &mut status_code as *mut _ as *mut _,
                    &mut status_size,
                    null_mut(),
                )
            };
            let status_err = if status_ok == FALSE {
                unsafe { GetLastError() }
            } else {
                0
            };
            let _ = status_err;
            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }
            if status_ok == FALSE {
                return Err(TransportError::Fatal(config_err));
            }

            let cl_str = query_header_string(
                h_request.0,
                WINHTTP_QUERY_CONTENT_LENGTH,
                None,
                config_err,
                cancel,
            )?;
            let content_length = if let Some(ref s) = cl_str {
                match parse_canonical_content_length(s) {
                    Ok(cl) => Some(cl),
                    Err(_) => {
                        return Err(TransportError::Fatal(if is_feed {
                            FatalErrorCode::FeedManifestSchemaInvalid
                        } else {
                            FatalErrorCode::PayloadSizeMismatch
                        }));
                    }
                }
            } else {
                None
            };

            let content_encoding = query_header_string(
                h_request.0,
                WINHTTP_QUERY_CONTENT_ENCODING,
                None,
                config_err,
                cancel,
            )?;
            let location = query_header_string(
                h_request.0,
                WINHTTP_QUERY_LOCATION,
                None,
                config_err,
                cancel,
            )?;
            let retry_after_str = query_header_string(
                h_request.0,
                WINHTTP_QUERY_CUSTOM,
                Some("Retry-After"),
                config_err,
                cancel,
            )?;
            let retry_after = retry_after_str
                .as_deref()
                .and_then(|s| parse_retry_after_at(s, OffsetDateTime::now_utc()));
            let feed_id = query_header_string(
                h_request.0,
                WINHTTP_QUERY_CUSTOM,
                Some("X-PatchTray-Feed-Id"),
                config_err,
                cancel,
            )?;

            let headers = ResponseHeaders {
                status_code: status_code as u16,
                content_length,
                content_encoding,
                location,
                retry_after,
                feed_id,
            };

            if cancel.is_cancelled() {
                return Err(TransportError::Cancelled);
            }
            if Instant::now() >= request_deadline {
                return Err(TransportError::Fatal(connect_err));
            }

            // If non-200 (including 3xx redirect, 429, 5xx, 4xx) or HEAD request, do NOT stream response body!
            if method == HttpMethod::Head || headers.status_code != 200 {
                return Ok(headers);
            }

            // 7. Stream Response Body (strictly on 200)
            let mut read_buffer = vec![0u8; 16384]; // 16 KiB chunks
            loop {
                if cancel.is_cancelled() {
                    return Err(TransportError::Cancelled);
                }
                if Instant::now() >= request_deadline {
                    return Err(TransportError::Fatal(connect_err));
                }
                apply_request_timeouts(h_request.0)?;

                let mut bytes_available: u32 = 0;
                let avail_ok =
                    unsafe { WinHttpQueryDataAvailable(h_request.0, &mut bytes_available) };
                let avail_err = if avail_ok == FALSE {
                    unsafe { GetLastError() }
                } else {
                    0
                };
                if cancel.is_cancelled() {
                    return Err(TransportError::Cancelled);
                }
                if Instant::now() >= request_deadline {
                    return Err(TransportError::Fatal(connect_err));
                }
                if avail_ok == FALSE {
                    return Err(match avail_err {
                        12002 => TransportError::Transient(TransientReason::Timeout),
                        12007 => TransportError::Transient(TransientReason::NameNotResolved),
                        12029 => TransportError::Transient(TransientReason::CannotConnect),
                        12030 => TransportError::Transient(TransientReason::ConnectionReset),
                        12032 => TransportError::Transient(TransientReason::ResendRequest),
                        12017 => TransportError::Cancelled,
                        _ => TransportError::Fatal(connect_err),
                    });
                }

                if bytes_available == 0 {
                    break;
                }

                let current_written = sink.bytes_written();
                if current_written > max_bytes {
                    return Err(TransportError::Fatal(size_err));
                }
                let remaining_allowed_plus_one = (max_bytes - current_written).saturating_add(1);
                let to_read = (bytes_available as u64)
                    .min(read_buffer.len() as u64)
                    .min(remaining_allowed_plus_one) as u32;

                if cancel.is_cancelled() {
                    return Err(TransportError::Cancelled);
                }
                if Instant::now() >= request_deadline {
                    return Err(TransportError::Fatal(connect_err));
                }
                apply_request_timeouts(h_request.0)?;

                let mut bytes_read: u32 = 0;
                let read_ok = unsafe {
                    WinHttpReadData(
                        h_request.0,
                        read_buffer.as_mut_ptr() as *mut _,
                        to_read,
                        &mut bytes_read,
                    )
                };
                let read_err = if read_ok == FALSE {
                    unsafe { GetLastError() }
                } else {
                    0
                };
                if cancel.is_cancelled() {
                    return Err(TransportError::Cancelled);
                }
                if Instant::now() >= request_deadline {
                    return Err(TransportError::Fatal(connect_err));
                }
                if read_ok == FALSE {
                    return Err(match read_err {
                        12002 => TransportError::Transient(TransientReason::Timeout),
                        12007 => TransportError::Transient(TransientReason::NameNotResolved),
                        12029 => TransportError::Transient(TransientReason::CannotConnect),
                        12030 => TransportError::Transient(TransientReason::ConnectionReset),
                        12032 => TransportError::Transient(TransientReason::ResendRequest),
                        12017 => TransportError::Cancelled,
                        _ => TransportError::Fatal(connect_err),
                    });
                }

                if bytes_read == 0 {
                    break;
                }

                let chunk = &read_buffer[..bytes_read as usize];
                let new_written = current_written
                    .checked_add(chunk.len() as u64)
                    .ok_or(TransportError::Fatal(size_err))?;

                if new_written > max_bytes {
                    return Err(TransportError::Fatal(size_err));
                }

                sink.write_chunk(chunk).map_err(TransportError::Fatal)?;
            }

            Ok(headers)
        }
    }
}

#[cfg(windows)]
pub use winhttp::WinHttpTransport;
