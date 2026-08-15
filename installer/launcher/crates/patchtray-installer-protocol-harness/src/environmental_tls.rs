#![deny(unsafe_op_in_unsafe_fn)]

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub struct EphemeralCertificates {
    pub ca_der: Vec<u8>,
    pub server_cert_der: Vec<u8>,
    pub server_key_der: Vec<u8>,
}

impl EphemeralCertificates {
    pub fn generate() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        // 1. Ephemeral Root CA (ECDSA P-256)
        let ca_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut ca_params = rcgen::CertificateParams::default();
        ca_params.distinguished_name.push(
            rcgen::DnType::CommonName,
            "PatchTray Ephemeral Test Root CA",
        );
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ];
        let ca_cert = ca_params.self_signed(&ca_key)?;
        let ca_der = ca_cert.der().to_vec();

        // 2. Localhost Leaf Certificate (SAN: localhost, 127.0.0.1; ServerAuth)
        let server_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut server_params =
            rcgen::CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()])?;
        server_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "localhost");
        server_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];

        let server_cert = server_params.signed_by(&server_key, &ca_cert, &ca_key)?;
        let server_cert_der = server_cert.der().to_vec();
        let server_key_der = server_key.serialize_der();

        Ok(Self {
            ca_der,
            server_cert_der,
            server_key_der,
        })
    }
}

pub struct ServerCounters {
    pub retry_429_count: AtomicUsize,
    pub retry_503_count: AtomicUsize,
}

pub struct ScriptedTlsServer {
    shutdown: Arc<AtomicBool>,
    counters: Arc<ServerCounters>,
    handle: Option<JoinHandle<()>>,
}

impl ScriptedTlsServer {
    pub fn start(
        certs: &EphemeralCertificates,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(ServerCounters {
            retry_429_count: AtomicUsize::new(0),
            retry_503_count: AtomicUsize::new(0),
        });

        let cert_der = CertificateDer::from(certs.server_cert_der.clone());
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certs.server_key_der.clone()));

        let server_config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![cert_der], key_der)?;

        let server_config = Arc::new(server_config);

        let listener = TcpListener::bind("127.0.0.1:443")?;
        listener.set_nonblocking(true)?;

        let shutdown_clone = Arc::clone(&shutdown);
        let counters_clone = Arc::clone(&counters);

        eprintln!("PATCHTRAY_ENV_TLS server start");
        let handle = thread::spawn(move || {
            while !shutdown_clone.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((tcp_stream, _addr)) => {
                        eprintln!("PATCHTRAY_ENV_TLS accepted connection");
                        let _ = tcp_stream.set_nonblocking(false);
                        let _ = tcp_stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = tcp_stream.set_write_timeout(Some(Duration::from_secs(10)));

                        let config = Arc::clone(&server_config);
                        let counters = Arc::clone(&counters_clone);
                        let shutdown_in_conn = Arc::clone(&shutdown_clone);

                        let _ =
                            handle_tls_connection(tcp_stream, config, counters, shutdown_in_conn);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => {
                        break;
                    }
                }
            }
        });

        Ok(Self {
            shutdown,
            counters,
            handle: Some(handle),
        })
    }

    pub fn counters(&self) -> Arc<ServerCounters> {
        Arc::clone(&self.counters)
    }
}

impl Drop for ScriptedTlsServer {
    fn drop(&mut self) {
        eprintln!("PATCHTRAY_ENV_TLS server drop start");
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect("127.0.0.1:443");
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        eprintln!("PATCHTRAY_ENV_TLS server drop complete");
    }
}

fn handle_tls_connection(
    mut tcp_stream: TcpStream,
    config: Arc<ServerConfig>,
    counters: Arc<ServerCounters>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut conn = rustls::ServerConnection::new(config)?;
    let mut stream = rustls::Stream::new(&mut conn, &mut tcp_stream);

    let mut buf = [0u8; 4096];
    let mut request_data = Vec::new();
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                request_data.extend_from_slice(&buf[..n]);
                if request_data.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                return Err(e.into());
            }
        }
    }

    let request_str = String::from_utf8_lossy(&request_data);
    let mut lines = request_str.lines();
    let req_line = lines.next().unwrap_or_default();
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let raw_path = parts[1];
    let path = raw_path.split('?').next().unwrap_or(raw_path);
    eprintln!("PATCHTRAY_ENV_TLS parsed request: method={method:.16} path={path:.128}");

    let (status_line, headers, body) = match (method, path) {
        ("GET", "/test/get-success") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Type: application/json".to_string(),
                "Content-Length: 15".to_string(),
                "Connection: close".to_string(),
            ],
            b"{\"status\":\"ok\"}".to_vec(),
        ),
        ("HEAD", "/test/head-check") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Type: text/plain".to_string(),
                "Content-Length: 42".to_string(),
                "Connection: close".to_string(),
            ],
            Vec::new(),
        ),
        ("GET", "/test/redirect-start") => (
            "HTTP/1.1 302 Found",
            vec![
                "Location: /test/redirect-target".to_string(),
                "Content-Length: 0".to_string(),
                "Connection: close".to_string(),
            ],
            Vec::new(),
        ),
        ("GET", "/test/redirect-target") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Type: text/plain".to_string(),
                "Content-Length: 15".to_string(),
                "Connection: close".to_string(),
            ],
            b"redirected_body".to_vec(),
        ),
        ("GET", "/test/gzip-encoding") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Encoding: gzip".to_string(),
                "Content-Length: 12".to_string(),
                "Connection: close".to_string(),
            ],
            b"gzip_payload".to_vec(),
        ),
        ("GET", "/test/empty-content-encoding") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Encoding: ".to_string(),
                "Content-Length: 4".to_string(),
                "Connection: close".to_string(),
            ],
            b"data".to_vec(),
        ),
        ("GET", "/test/whitespace-content-encoding") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Encoding:    ".to_string(),
                "Content-Length: 4".to_string(),
                "Connection: close".to_string(),
            ],
            b"data".to_vec(),
        ),
        ("GET", "/test/identity-content-encoding") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Encoding: identity".to_string(),
                "Content-Length: 15".to_string(),
                "Connection: close".to_string(),
            ],
            b"identity_passed".to_vec(),
        ),
        ("GET", "/test/payload-chunked-excess-one-byte") => (
            "HTTP/1.1 200 OK",
            vec![
                "Transfer-Encoding: chunked".to_string(),
                "Content-Type: application/octet-stream".to_string(),
                "Connection: close".to_string(),
            ],
            b"a\r\n0123456789\r\n1\r\n!\r\n0\r\n\r\n".to_vec(),
        ),
        ("GET", "/test/trickle-body") => {
            let status_bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(status_bytes);
            let _ = stream.flush();
            for _ in 0..100 {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if stream.write_all(b"1\r\nX\r\n").is_err() || stream.flush().is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            return Ok(());
        }
        ("GET", "/test/non-200-endless-body") => {
            let status_bytes = b"HTTP/1.1 500 Internal Server Error\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(status_bytes);
            let _ = stream.flush();
            for _ in 0..100 {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if stream.write_all(b"20\r\n0123456789abcdef0123456789abcdef\r\n").is_err()
                    || stream.flush().is_err()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            return Ok(());
        }
        ("GET", "/test/exact-length") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Type: text/plain".to_string(),
                "Content-Length: 10".to_string(),
                "Connection: close".to_string(),
            ],
            b"0123456789".to_vec(),
        ),
        ("GET", "/test/oversized-content-length") => (
            "HTTP/1.1 200 OK",
            vec![
                "Content-Type: text/plain".to_string(),
                "Content-Length: 70000".to_string(),
                "Connection: close".to_string(),
            ],
            vec![b'A'; 70000],
        ),
        ("GET", "/test/chunked-overflow") => (
            "HTTP/1.1 200 OK",
            vec![
                "Transfer-Encoding: chunked".to_string(),
                "Content-Type: text/plain".to_string(),
                "Connection: close".to_string(),
            ],
            b"20\r\n0123456789abcdef0123456789abcdef\r\n20\r\n0123456789abcdef0123456789abcdef\r\n0\r\n\r\n".to_vec(),
        ),
        ("GET", "/test/retry-429") => {
            let count = counters.retry_429_count.fetch_add(1, Ordering::SeqCst);
            if count == 0 {
                (
                    "HTTP/1.1 429 Too Many Requests",
                    vec![
                        "Retry-After: 1".to_string(),
                        "Content-Length: 0".to_string(),
                        "Connection: close".to_string(),
                    ],
                    Vec::new(),
                )
            } else {
                (
                    "HTTP/1.1 200 OK",
                    vec![
                        "Content-Type: text/plain".to_string(),
                        "Content-Length: 12".to_string(),
                        "Connection: close".to_string(),
                    ],
                    b"retry_worked".to_vec(),
                )
            }
        }
        ("GET", "/test/retry-503") => {
            let count = counters.retry_503_count.fetch_add(1, Ordering::SeqCst);
            if count == 0 {
                (
                    "HTTP/1.1 503 Service Unavailable",
                    vec![
                        "Content-Length: 0".to_string(),
                        "Connection: close".to_string(),
                    ],
                    Vec::new(),
                )
            } else {
                (
                    "HTTP/1.1 200 OK",
                    vec![
                        "Content-Type: text/plain".to_string(),
                        "Content-Length: 11".to_string(),
                        "Connection: close".to_string(),
                    ],
                    b"503_success".to_vec(),
                )
            }
        }
        ("GET", "/test/loop-a") => (
            "HTTP/1.1 302 Found",
            vec![
                "Location: /test/loop-b".to_string(),
                "Content-Length: 0".to_string(),
                "Connection: close".to_string(),
            ],
            Vec::new(),
        ),
        ("GET", "/test/loop-b") => (
            "HTTP/1.1 302 Found",
            vec![
                "Location: /test/loop-a".to_string(),
                "Content-Length: 0".to_string(),
                "Connection: close".to_string(),
            ],
            Vec::new(),
        ),
        ("GET", "/test/redirect-downgrade") => (
            "HTTP/1.1 302 Found",
            vec![
                "Location: http://localhost/test/get-success".to_string(),
                "Content-Length: 0".to_string(),
                "Connection: close".to_string(),
            ],
            Vec::new(),
        ),
        ("GET", "/test/slow-response") => {
            for _ in 0..50 {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            (
                "HTTP/1.1 200 OK",
                vec![
                    "Content-Type: text/plain".to_string(),
                    "Content-Length: 7".to_string(),
                    "Connection: close".to_string(),
                ],
                b"delayed".to_vec(),
            )
        }
        _ => (
            "HTTP/1.1 404 Not Found",
            vec![
                "Content-Length: 0".to_string(),
                "Connection: close".to_string(),
            ],
            Vec::new(),
        ),
    };

    let mut response_bytes = Vec::new();
    response_bytes.extend_from_slice(status_line.as_bytes());
    response_bytes.extend_from_slice(b"\r\n");
    for header in headers {
        response_bytes.extend_from_slice(header.as_bytes());
        response_bytes.extend_from_slice(b"\r\n");
    }
    response_bytes.extend_from_slice(b"\r\n");
    response_bytes.extend_from_slice(&body);

    let _ = stream.write_all(&response_bytes);
    let _ = stream.flush();

    Ok(())
}

#[cfg(windows)]
pub mod windows_ca {
    use std::fs::OpenOptions;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Cryptography::*;

    /// RAII Guard that installs an ephemeral CA certificate DER into CurrentUser\Root
    /// and guarantees its deletion when dropped, even on panic unwind.
    pub struct WindowsRootCaGuard {
        h_store: HCERTSTORE,
        cert_context: *mut CERT_CONTEXT,
        physical_name_w: Vec<u16>,
        store_path: PathBuf,
        registered: bool,
    }

    impl WindowsRootCaGuard {
        /// Installs the given CA DER into CurrentUser\Root if explicitly opted in via
        /// `PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA=1`.
        pub fn install_ephemeral_ca(ca_der: &[u8]) -> Self {
            struct PhysicalStoreDiagnostic {
                expected_name: *const u16,
                expected_name_len: usize,
                expected_path: *const u8,
                expected_path_len: usize,
                found: bool,
                matches: bool,
            }

            unsafe extern "system" fn inspect_physical_store(
                _system_store: *const std::ffi::c_void,
                flags: u32,
                store_name: *const u16,
                store_info: *const CERT_PHYSICAL_STORE_INFO,
                _reserved: *const std::ffi::c_void,
                context: *mut std::ffi::c_void,
            ) -> i32 {
                if store_name.is_null() || store_info.is_null() || context.is_null() {
                    return 1;
                }

                let context = unsafe { &mut *context.cast::<PhysicalStoreDiagnostic>() };
                let name_len = (0..128)
                    .find(|index| unsafe { *store_name.add(*index) == 0 })
                    .unwrap_or(128);
                let name = unsafe { std::slice::from_raw_parts(store_name, name_len) };
                eprintln!(
                    "PATCHTRAY_ENV_TLS enumerated physical store name={:?} flags=0x{flags:08x}",
                    String::from_utf16_lossy(name)
                );
                let expected_name_len = context.expected_name_len.saturating_sub(1);
                let name_matches = name_len == expected_name_len
                    && (0..expected_name_len).all(|index| unsafe {
                        *store_name.add(index) == *context.expected_name.add(index)
                    });
                if !name_matches {
                    return 1;
                }

                context.found = true;
                let store_info = unsafe { &*store_info };
                if store_info.cbSize as usize != std::mem::size_of::<CERT_PHYSICAL_STORE_INFO>() {
                    return 1;
                }
                let path_matches = store_info.OpenParameters.cbData as usize
                    == context.expected_path_len
                    && !store_info.OpenParameters.pbData.is_null()
                    && unsafe {
                        std::slice::from_raw_parts(
                            store_info.OpenParameters.pbData,
                            context.expected_path_len,
                        ) == std::slice::from_raw_parts(
                            context.expected_path,
                            context.expected_path_len,
                        )
                    };
                context.matches = store_info.pszOpenStoreProvider
                    == CERT_STORE_PROV_FILENAME_W as *mut u8
                    && store_info.dwOpenEncodingType == X509_ASN_ENCODING | PKCS_7_ASN_ENCODING
                    && store_info.dwOpenFlags == CERT_FILE_STORE_COMMIT_ENABLE_FLAG
                    && store_info.dwFlags == CERT_PHYSICAL_STORE_ADD_ENABLE_FLAG
                    && store_info.dwPriority == 1
                    && path_matches;
                1
            }

            let opt_in = std::env::var("PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA").unwrap_or_default();
            if opt_in != "1" {
                panic!(
                    "Environmental test gated: PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA=1 is required \
                    to install ephemeral test root CA in CurrentUser\\Root. To run this ignored \
                    test safely in a disposable environment, set PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA=1."
                );
            }

            let (store_path, physical_name) = loop {
                let suffix = rand::random::<u64>();
                let physical_name =
                    format!("PatchTrayEphemeral-{}-{suffix:016x}", std::process::id());
                let store_path = std::env::temp_dir().join(format!("{physical_name}.sto"));
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&store_path)
                {
                    Ok(file) => {
                        drop(file);
                        break (store_path, physical_name);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("Failed to create ephemeral certificate store: {error}"),
                }
            };

            let root_w: Vec<u16> = "Root\0".encode_utf16().collect();
            let physical_name_w: Vec<u16> = format!("{physical_name}\0").encode_utf16().collect();
            let mut store_path_w: Vec<u16> = store_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let store_info = CERT_PHYSICAL_STORE_INFO {
                cbSize: std::mem::size_of::<CERT_PHYSICAL_STORE_INFO>() as u32,
                // Use the SDK's predefined Unicode filename provider selector.
                pszOpenStoreProvider: CERT_STORE_PROV_FILENAME_W as *mut u8,
                dwOpenEncodingType: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                dwOpenFlags: CERT_FILE_STORE_COMMIT_ENABLE_FLAG,
                OpenParameters: CRYPT_INTEGER_BLOB {
                    cbData: (store_path_w.len() * std::mem::size_of::<u16>()) as u32,
                    pbData: store_path_w.as_mut_ptr().cast(),
                },
                dwFlags: CERT_PHYSICAL_STORE_ADD_ENABLE_FLAG,
                dwPriority: 1,
            };
            let registered = unsafe {
                CertRegisterPhysicalStore(
                    root_w.as_ptr().cast(),
                    CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_CREATE_NEW_FLAG,
                    physical_name_w.as_ptr(),
                    &store_info,
                    null(),
                )
            };
            if registered == 0 {
                let err = unsafe { GetLastError() };
                let remove_error = std::fs::remove_file(&store_path).err();
                panic!(
                    "Failed to register ephemeral certificate store (error: {err}){}",
                    remove_error
                        .map(|error| format!("; failed to remove store file: {error}"))
                        .unwrap_or_default()
                );
            }

            let mut guard = Self {
                h_store: null_mut(),
                cert_context: null_mut(),
                physical_name_w,
                store_path,
                registered: true,
            };

            let mut diagnostic = PhysicalStoreDiagnostic {
                expected_name: guard.physical_name_w.as_ptr(),
                expected_name_len: guard.physical_name_w.len(),
                expected_path: store_path_w.as_ptr().cast(),
                expected_path_len: store_path_w.len() * std::mem::size_of::<u16>(),
                found: false,
                matches: false,
            };
            let enumerated = unsafe {
                CertEnumPhysicalStore(
                    root_w.as_ptr().cast(),
                    CERT_SYSTEM_STORE_CURRENT_USER,
                    (&mut diagnostic as *mut PhysicalStoreDiagnostic).cast(),
                    Some(inspect_physical_store),
                )
            };
            if enumerated == 0 {
                let err = unsafe { GetLastError() };
                panic!("Failed to enumerate physical Root stores (error: {err})");
            }
            let registry_key = format!(
                r"HKCU\Software\Microsoft\SystemCertificates\Root\Physical Stores\{physical_name}"
            );
            let registry_query = std::process::Command::new("reg.exe")
                .args(["query", &registry_key])
                .output()
                .unwrap_or_else(|error| {
                    panic!("Failed to query physical store registry key: {error}")
                });
            eprintln!(
                "PATCHTRAY_ENV_TLS physical registry query exit={:?}\n{}{}",
                registry_query.status.code(),
                String::from_utf8_lossy(&registry_query.stdout),
                String::from_utf8_lossy(&registry_query.stderr)
            );
            if !diagnostic.found || !diagnostic.matches {
                let reason = if diagnostic.found {
                    "metadata mismatch"
                } else {
                    "store absent"
                };
                panic!("Physical store registration diagnostic failed: {reason}");
            }
            eprintln!("PATCHTRAY_ENV_TLS physical registration verified");

            let direct_store = unsafe {
                CertOpenStore(
                    CERT_STORE_PROV_FILENAME_W,
                    0,
                    0,
                    CERT_FILE_STORE_COMMIT_ENABLE_FLAG,
                    store_path_w.as_ptr().cast(),
                )
            };
            if direct_store.is_null() {
                let err = unsafe { GetLastError() };
                panic!("Direct backing store open failed (error: {err})");
            }
            if unsafe { CertCloseStore(direct_store, 0) } == 0 {
                let err = unsafe { GetLastError() };
                panic!("Direct backing store close failed (error: {err})");
            }
            eprintln!("PATCHTRAY_ENV_TLS backing store direct-open success");

            let physical_store_w: Vec<u16> =
                format!("Root\\{physical_name}\0").encode_utf16().collect();
            let h_store = unsafe {
                CertOpenStore(
                    CERT_STORE_PROV_PHYSICAL_W,
                    0,
                    0,
                    CERT_SYSTEM_STORE_CURRENT_USER,
                    physical_store_w.as_ptr().cast(),
                )
            };
            if h_store.is_null() {
                let err = unsafe { GetLastError() };
                panic!("Failed to open ephemeral physical cert store (error: {err})");
            }
            guard.h_store = h_store;

            let mut cert_context: *mut CERT_CONTEXT = null_mut();
            let added = unsafe {
                CertAddEncodedCertificateToStore(
                    h_store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    ca_der.as_ptr(),
                    ca_der.len() as u32,
                    CERT_STORE_ADD_REPLACE_EXISTING,
                    &mut cert_context,
                )
            };
            if !cert_context.is_null() {
                guard.cert_context = cert_context;
            }
            if added == 0 || cert_context.is_null() {
                let err = unsafe { GetLastError() };
                panic!("Failed to add ephemeral test CA to physical Root store (error: {err})");
            }

            if unsafe { CertResyncCertificateChainEngine(0) } == 0 {
                let err = unsafe { GetLastError() };
                panic!("Failed to resync certificate chain engine (error: {err})");
            }

            eprintln!("PATCHTRAY_ENV_TLS CA install success");
            guard
        }
    }

    impl Drop for WindowsRootCaGuard {
        fn drop(&mut self) {
            eprintln!("PATCHTRAY_ENV_TLS CA drop start");
            let already_panicking = std::thread::panicking();
            let mut errors = Vec::new();

            if !self.cert_context.is_null() {
                let deleted = unsafe { CertDeleteCertificateFromStore(self.cert_context) };
                self.cert_context = null_mut();
                if deleted == 0 {
                    errors.push(format!("delete certificate failed: {}", unsafe {
                        GetLastError()
                    }));
                }
            }

            if !self.h_store.is_null() {
                let closed = unsafe { CertCloseStore(self.h_store, 0) };
                self.h_store = null_mut();
                if closed == 0 {
                    errors.push(format!("close store failed: {}", unsafe { GetLastError() }));
                }
            }

            if unsafe { CertResyncCertificateChainEngine(0) } == 0 {
                errors.push(format!("pre-unregister chain resync failed: {}", unsafe {
                    GetLastError()
                }));
            }

            let mut unregistered = !self.registered;
            if self.registered {
                let root_w: Vec<u16> = "Root\0".encode_utf16().collect();
                let result = unsafe {
                    CertUnregisterPhysicalStore(
                        root_w.as_ptr().cast(),
                        CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_DELETE_FLAG,
                        self.physical_name_w.as_ptr(),
                    )
                };
                if result == 0 {
                    errors.push(format!("unregister physical store failed: {}", unsafe {
                        GetLastError()
                    }));
                } else {
                    self.registered = false;
                    unregistered = true;
                }
            }

            if unregistered {
                match std::fs::remove_file(&self.store_path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => errors.push(format!("remove store file failed: {error}")),
                }
            }

            if unsafe { CertResyncCertificateChainEngine(0) } == 0 {
                errors.push(format!("post-unregister chain resync failed: {}", unsafe {
                    GetLastError()
                }));
            }

            if !errors.is_empty() {
                let errors = errors.join("; ");
                if already_panicking {
                    eprintln!("Failed to clean up ephemeral test CA Root store: {errors}");
                } else {
                    panic!("Failed to clean up ephemeral test CA Root store: {errors}");
                }
            } else {
                eprintln!("PATCHTRAY_ENV_TLS CA drop complete");
            }
        }
    }
}
